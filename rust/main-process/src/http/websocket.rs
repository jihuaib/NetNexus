use super::App;
use crate::main_process::clients::sockets;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::Response,
};
use netnexus_core::{Event, Subscription};
use netnexus_protocol_http::error::{self, Error};
use netnexus_security::Role;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{sync::broadcast::error::RecvError, time};

#[derive(Deserialize)]
pub(super) struct Options {
    scope: Option<String>,
}

pub(super) async fn upgrade(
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
    let (role, id) = app
        .endpoint
        .access
        .lock()
        .unwrap()
        .authorize_session(&token)
        .ok_or_else(error::unauthorized)?;
    // A browser popup shares its operator session with the opener. Narrow its
    // event stream without allowing a window grant to change its own scope.
    let role = match (role, query.scope.as_deref()) {
        (Role::ProcessMonitor, _) => return Err(error::forbidden()),
        (Role::Operator, Some("monitor")) => Role::Monitor,
        (Role::Operator, Some(scope)) if scope.starts_with("bmp:") => {
            Role::BmpMonitor(scope[4..].to_owned())
        }
        (role, _) => role,
    };
    // Subscribe before the 101 response, so the client's post-open snapshot covers any earlier changes.
    let rx = app.runtime.subscribe();
    let sockets = (role == Role::Operator).then(|| app.runtime.sockets.subscribe(id.as_u128()));
    Ok(ws
        .protocols(["netnexus.v2"])
        .max_frame_size(1024)
        .max_message_size(1024)
        .on_upgrade(move |socket| stream(socket, app, token, role, rx, sockets, id.as_u128())))
}

async fn stream(
    mut socket: WebSocket,
    app: App,
    token: String,
    role: Role,
    mut rx: Subscription,
    mut sockets: Option<tokio::sync::broadcast::Receiver<Value>>,
    owner: u128,
) {
    let mut stop = app.runtime.stopping();
    let mut tick = time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut pending = None;
    // The lease ends with this operator subscription, including token expiry.
    let lease = async {
        if role == Role::Operator {
            if let Some(workers) = &app.endpoint.workers {
                sockets::keep_alive(workers, owner).await;
            }
        }
        std::future::pending::<()>().await
    };
    tokio::pin!(lease);
    while !*stop.borrow() {
        let frame = tokio::select! {
            _ = &mut lease => break,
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
            event = async {
                match &mut sockets {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => match event {
                Ok(frame) => frame,
                Err(RecvError::Lagged(_)) => {
                    if let Some(rx) = sockets.as_mut() { *rx = rx.resubscribe(); }
                    json!({"type":"resync"})
                }
                Err(RecvError::Closed) => break,
            },
            event = rx.recv() => match event {
                Err(RecvError::Closed) => break,
                Ok(event) if rx.len() <= 128 => match event {
                    Event::Transfer { name, seq, data } => {
                        if role != Role::Operator { continue; }
                        envelope(name, seq, &data)
                    }
                    Event::Routing { name, data } => {
                        let allow = match &role {
                            Role::Operator => true,
                            Role::Monitor | Role::ProcessMonitor => false,
                            Role::BmpMonitor(key) => name.starts_with("bmp:") && data["clientKey"].as_str() == Some(key),
                        };
                        if !allow {continue;}
                        json!({"type":name.as_ref(),"data":data.as_ref()})
                    }
                    Event::Syslog { .. } if matches!(role, Role::BmpMonitor(_) | Role::ProcessMonitor) => continue,
                    Event::Syslog { seq, data } if role != Role::Monitor && data["type"] == 1 => {
                        pending = Some(envelope("syslog:event", seq, &json!({"type": 4, "stats": data["stats"]})));
                        continue;
                    }
                    Event::Syslog { seq, data } => {
                        pending = None;
                        envelope("syslog:event", seq, &data)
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

fn envelope(name: &str, seq: u64, event: &Value) -> Value {
    json!({"seq":seq,"type":name,"data":{"status":"success","msg":"","data":event}})
}
