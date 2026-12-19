use crate::{http::Error, App};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::Response,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use tokio::{
    sync::broadcast::{self, error::RecvError},
    time,
};

pub async fn publish(app: Arc<App>, mut rx: broadcast::Receiver<Value>) {
    let mut stop = app.stopping.subscribe();
    while !*stop.borrow() {
        let event = tokio::select! {
            _ = stop.changed() => break,
            v = rx.recv() => match v {
                Ok(event) => event,
                Err(RecvError::Closed) => break,
                Err(RecvError::Lagged(_)) => {
                    rx = rx.resubscribe();
                    Value::Null
                },
            }
        };
        let seq = app.seq.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = app.events.send((seq, Arc::new(event)));
    }
}

#[derive(Deserialize)]
pub struct Subscription {
    scope: Option<String>,
}

pub async fn upgrade(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(query): Query<Subscription>,
    ws: WebSocketUpgrade,
) -> Result<Response, Error> {
    if !headers.contains_key(header::ORIGIN)
        || !ws.requested_protocols().any(|p| p == "netnexus.v2")
    {
        return Err(Error(StatusCode::FORBIDDEN, "需要同源的事件订阅".into()));
    }
    let token = ws
        .requested_protocols()
        .find_map(|p| p.to_str().ok()?.strip_prefix("auth."))
        .filter(|t| app.access.lock().unwrap().authorize(t).is_some())
        .ok_or_else(|| Error(StatusCode::UNAUTHORIZED, "订阅授权无效".into()))?
        .to_owned();
    let monitor = query.scope.as_deref() == Some("monitor");
    // Subscribe before the 101 response, so the client's post-open snapshot covers any earlier changes.
    let rx = app.events.subscribe();
    Ok(ws
        .protocols(["netnexus.v2"])
        .max_frame_size(1024)
        .max_message_size(1024)
        .on_upgrade(move |socket| stream(socket, app, token, monitor, rx)))
}

async fn stream(
    mut socket: WebSocket,
    app: Arc<App>,
    token: String,
    monitor: bool,
    mut rx: broadcast::Receiver<(u64, Arc<Value>)>,
) {
    let mut stop = app.stopping.subscribe();
    let mut tick = time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut pending = None;
    while !*stop.borrow() {
        let frame = tokio::select! {
            _ = stop.changed() => break,
            input = socket.recv() => match input {
                Some(Ok(Message::Pong(_) | Message::Ping(_))) => continue,
                _ => break,
            },
            _ = tick.tick() => {
                if app.access.lock().unwrap().authorize(&token).is_none() {
                    break;
                }
                let Some(frame) = pending.take() else { continue };
                frame
            },
            event = rx.recv() => match event {
                Err(RecvError::Closed) => break,
                Err(RecvError::Lagged(_)) | Ok((_, _)) if rx.len() > 128 => {
                    // A slow WebView must not retain a backlog or block protocol tasks.
                    rx = rx.resubscribe();
                    pending = None;
                    json!({"type": "resync"})
                },
                Err(RecvError::Lagged(_)) => {
                    pending = None;
                    rx = rx.resubscribe();
                    json!({"type": "resync"})
                },
                Ok((_, event)) if event.is_null() => {
                    pending = None;
                    json!({"type": "resync"})
                },
                Ok((seq, event)) => {
                    if !monitor && event["type"] == 1 {
                        pending = Some(envelope(seq, &json!({"type": 4, "stats": event["stats"]})));
                        continue;
                    }
                    pending = None;
                    envelope(seq, &event)
                }
            }
        };
        let send = socket.send(Message::Text(frame.to_string().into()));
        if !matches!(
            time::timeout(Duration::from_secs(2), send).await,
            Ok(Ok(()))
        ) {
            break;
        }
    }
}

fn envelope(seq: u64, event: &Value) -> Value {
    json!({"seq":seq,"type":"syslog:event","data":{"status":"success","msg":"","data":event}})
}
