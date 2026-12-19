use crate::{error::Error, App};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::Response,
};
use netnexus_core::{Event, Subscription};
use netnexus_security::Role;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{sync::broadcast::error::RecvError, time};

#[derive(Deserialize)]
pub(crate) struct Options {
    scope: Option<String>,
}

pub(crate) async fn upgrade(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<Options>,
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
        .ok_or_else(|| Error(StatusCode::UNAUTHORIZED, "订阅授权无效".into()))?
        .to_owned();
    let role = app
        .endpoint
        .access
        .lock()
        .unwrap()
        .authorize(&token)
        .ok_or_else(crate::error::unauthorized)?;
    // A browser popup shares its operator session with the opener. Narrow its
    // event stream without allowing a window grant to change its own scope.
    let role = match (role, query.scope.as_deref()) {
        (Role::Operator, Some("monitor")) => Role::Monitor,
        (Role::Operator, Some(scope)) if scope.starts_with("bmp:") => {
            Role::BmpMonitor(scope[4..].to_owned())
        }
        (role, _) => role,
    };
    // Subscribe before the 101 response, so the client's post-open snapshot covers any earlier changes.
    let rx = app.runtime.subscribe();
    Ok(ws
        .protocols(["netnexus.v2"])
        .max_frame_size(1024)
        .max_message_size(1024)
        .on_upgrade(move |socket| stream(socket, app, token, role, rx)))
}

async fn stream(mut socket: WebSocket, app: App, token: String, role: Role, mut rx: Subscription) {
    let mut stop = app.runtime.stopping();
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
                if app.endpoint.access.lock().unwrap().authorize(&token).is_none() {
                    break;
                }
                let Some(frame) = pending.take() else { continue };
                frame
            },
            event = rx.recv() => match event {
                Err(RecvError::Closed) => break,
                Ok(event) if rx.len() <= 128 => match event {
                    Event::Routing { name, data } => {
                        let allow = match &role {
                            Role::Operator => true,
                            Role::Monitor => false,
                            Role::BmpMonitor(key) => name.starts_with("bmp:") && data["clientKey"].as_str() == Some(key),
                        };
                        if !allow {continue;}
                        json!({"type":name.as_ref(),"data":data.as_ref()})
                    }
                    Event::Syslog { .. } if matches!(role,Role::BmpMonitor(_)) => continue,
                    Event::Syslog { seq, data } if role != Role::Monitor && data["type"] == 1 => {
                        pending = Some(envelope(seq, &json!({"type": 4, "stats": data["stats"]})));
                        continue;
                    }
                    Event::Syslog { seq, data } => {
                        pending = None;
                        envelope(seq, &data)
                    }
                    Event::Resync => {
                        pending = None;
                        json!({"type": "resync"})
                    }
                },
                Err(RecvError::Lagged(_)) | Ok(_) => {
                    // A slow WebView must not retain a backlog or block protocol tasks.
                    rx = rx.resubscribe();
                    pending = None;
                    json!({"type": "resync"})
                },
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
