use super::App;
use crate::clients::sockets;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::Response,
};
use netnexus_core::{snmp_event, Event, NetworkProtocol, Subscription};
use netnexus_protocol_http::error::{self, Error};
use netnexus_security::Role;
use netnexus_syslog::event::{MESSAGE_RECEIVED, STATS_UPDATED};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{sync::broadcast::error::RecvError, time};

const EVENT_PROTOCOL: &str = "netnexus.v2";
const BMP_SCOPE: &str = "bmp:";
const CONTROL_FRAME_BYTES: usize = 1024;
const GRPC_STATS_INTERVAL: Duration = Duration::from_millis(250);
const SESSION_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const SEND_TIMEOUT: Duration = Duration::from_secs(2);
// Resync before a slow subscriber fills its entire event queue.
const MAX_EVENT_BACKLOG: usize = netnexus_contracts::process::EVENT_CAPACITY / 2;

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
        || !ws.requested_protocols().any(|p| p == EVENT_PROTOCOL)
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
        (Role::Operator, Some("netconf-notifications")) => Role::YangNotifications,
        (Role::Operator, Some(route)) if crate::yang_edit_context(route).is_some() => {
            Role::YangEdit(route.into())
        }
        (Role::Operator, Some("grpc-message-log")) => Role::GrpcMonitor,
        (Role::Operator, Some("snmp-trap")) => Role::SnmpMonitor,
        (Role::Operator, Some("monitor")) => Role::Monitor,
        (Role::Operator, Some(scope)) if scope.starts_with(BMP_SCOPE) => {
            Role::BmpMonitor(scope[BMP_SCOPE.len()..].to_owned())
        }
        (role, _) => role,
    };
    // Subscribe before the 101 response, so the client's post-open snapshot covers any earlier changes.
    let rx = app.runtime.subscribe();
    let sockets = (role == Role::Operator).then(|| app.runtime.sockets.subscribe(id.as_u128()));
    Ok(ws
        .protocols([EVENT_PROTOCOL])
        .max_frame_size(CONTROL_FRAME_BYTES)
        .max_message_size(CONTROL_FRAME_BYTES)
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
    let mut tick = time::interval(SESSION_CHECK_INTERVAL);
    tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut grpc_tick = time::interval(GRPC_STATS_INTERVAL);
    grpc_tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut grpc_stats = None;
    let mut pending = None;
    // A watch channel coalesces download progress and replays the current
    // state after a reconnect without queuing chunks for a slow renderer.
    let mut updates = if role == Role::Operator {
        app.endpoint
            .updater
            .get()
            .and_then(|native| native.subscribe())
    } else {
        None
    };
    if let Some(rx) = &mut updates {
        rx.mark_changed();
    }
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
            frame = async {
                let Some(rx) = &mut updates else { return std::future::pending().await };
                rx.changed().await.ok()?;
                let progress = rx.borrow_and_update();
                Some(json!({"type":"desktop:update","data": &*progress}))
            } => match frame {
                Some(value) => value,
                None => break,
            },
            input = socket.recv() => match input {
                Some(Ok(Message::Pong(_) | Message::Ping(_))) => continue,
                _ => break,
            },
            _ = grpc_tick.tick(), if grpc_stats.is_some() => {
                let Some(frame)=grpc_stats.take() else {continue};
                frame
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
                Ok(event) if rx.len() <= MAX_EVENT_BACKLOG => match event {
                    Event::Service { name, seq, data } if name == NetworkProtocol::Snmp.event() => {
                        let Some(frame) = snmp_frame(&role, seq, &data) else { continue };
                        frame
                    }
                    Event::Transfer { name, seq, data } | Event::Service { name, seq, data } => {
                        if role != Role::Operator { continue; }
                        envelope(name, seq, &data)
                    }
                    Event::Grpc {name,data}=>{
                        use netnexus_contracts::grpc::*;
                        match (&role,data["type"].as_u64()) {
                            (Role::Operator,Some(EVENT_MESSAGE))=>{
                                grpc_stats=Some(json!({"type":EVENT,"data":{"type":EVENT_STATS,"stats":data["stats"]}}));
                                continue
                            }
                            (Role::Operator,_)=>grpc_stats=None,
                            (Role::GrpcMonitor,Some(EVENT_MESSAGE|EVENT_SERVER|EVENT_CLEARED|EVENT_STATS))=>{},
                            (Role::GrpcMonitor,_) if name==RUNTIME=>{},
                            _=>continue,
                        }
                        json!({"type":name,"data":data.as_ref()})
                    }
                    Event::Yang {name,data}=>{
                        let allow=match &role {
                            Role::Operator=>name.as_ref()!="netconf:notification",
                            Role::YangNotifications=>matches!(name.as_ref(),"netconf:notification"|"netconf:subscriptionEvent"|"netconf:notificationSummary"),
                            Role::YangEdit(route)=>matches!(name.as_ref(),"netconf:sessionEvent"|"yang:taskProgress"|"yang:runtimeChanged") &&
                                crate::yang_edit_context(route).is_some_and(|c|data["profileId"]==c.profile||name.as_ref()=="yang:runtimeChanged"),
                            _=>false,
                        };
                        if !allow {continue;}
                        let mut frame = json!({"type":name.as_ref(),"data":data.as_ref()});
                        if let Role::YangEdit(route) = &role {
                            if name.as_ref()=="yang:runtimeChanged" && crate::yang_edit_context(route)
                                .is_none_or(|ctx| data["activeProfileId"]!=ctx.profile) {
                                frame["data"]["activeProfileId"]=json!("");
                            }
                        }
                        frame
                    }
                    Event::Routing { name, data } => {
                        let allow = match &role {
                            Role::Operator => true,
                            Role::Monitor | Role::GrpcMonitor | Role::SnmpMonitor | Role::ProcessMonitor | Role::YangNotifications | Role::YangEdit(_) => false,
                            Role::BmpMonitor(key) => name.starts_with("bmp:") && data["clientKey"].as_str() == Some(key),
                        };
                        if !allow {continue;}
                        json!({"type":name.as_ref(),"data":data.as_ref()})
                    }
                    Event::Syslog { .. } if matches!(role, Role::BmpMonitor(_) | Role::ProcessMonitor | Role::GrpcMonitor|Role::SnmpMonitor|Role::YangEdit(_)|Role::YangNotifications) => continue,
                    Event::Syslog { seq, data } if role != Role::Monitor && data["type"] == MESSAGE_RECEIVED => {
                        pending = Some(envelope("syslog:event", seq, &json!({"type": STATS_UPDATED, "stats": data["stats"]})));
                        continue;
                    }
                    Event::Syslog { seq, data } => {
                        pending = None;
                        envelope("syslog:event", seq, &data)
                    }
                    Event::Resync => {
                        grpc_stats=None;
                        pending = None;
                        json!({"type": "resync"})
                    }
                },
                Err(RecvError::Lagged(_)) | Ok(_) => {
                    // A slow WebView must not retain a backlog or block protocol tasks.
                    rx = rx.resubscribe();
                    grpc_stats=None;
                    pending = None;
                    json!({"type": "resync"})
                },
            }
        };
        let send = socket.send(Message::Text(frame.to_string().into()));
        if !matches!(time::timeout(SEND_TIMEOUT, send).await, Ok(Ok(()))) {
            break;
        }
    }
}

// The primary window needs aggregate counts. Only the Trap monitor needs
// individual agent and error events, and only operators see MIB progress.
fn snmp_frame(role: &Role, seq: u64, event: &Value) -> Option<Value> {
    let name = NetworkProtocol::Snmp.event();
    let trap = event["type"] == snmp_event::TRAP_EVT;
    let subtype = &event["subType"];
    match role {
        Role::SnmpMonitor if trap || event["type"] == snmp_event::RUNTIME_EVT => {
            Some(envelope(name, seq, event))
        }
        Role::Operator
            if !trap
                || *subtype == snmp_event::SERVER_STATUS
                || *subtype == snmp_event::HISTORY_CLEARED =>
        {
            Some(envelope(name, seq, event))
        }
        Role::Operator if *subtype == snmp_event::TRAP_BATCH_RECEIVED => Some(envelope(
            name,
            seq,
            &json!({"type":snmp_event::TRAP_EVT, "subType":snmp_event::STATS_UPDATED, "data":event["data"]}),
        )),
        _ => None,
    }
}

fn envelope(name: &str, seq: u64, event: &Value) -> Value {
    json!({"seq":seq,"type":name,"data":{"status":"success","msg":"","data":event}})
}
