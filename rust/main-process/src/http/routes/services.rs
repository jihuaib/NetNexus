use super::{ok, revision, Reply};
use crate::App;
use axum::{
    extract::{DefaultBodyLimit, State},
    http::HeaderMap,
    routing::{delete, get, post, put},
    Extension, Json, Router,
};
use netnexus_core::{
    Lease, NetworkProtocol as Protocol, ServiceOperation as Operation, SnmpAction,
};
use netnexus_security::Role;
use serde::Deserialize;
use serde_json::Value;

const ACCOUNT_DOCUMENT_BYTES: usize = 512 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transition {
    running: bool,
    revision: u64,
}

async fn perform(app: App, protocol: Protocol, op: Operation) -> Reply {
    ok(app.runtime.services.perform(protocol, op).await?)
}

pub(super) fn resources() -> Router<App> {
    let mut router = Router::new();
    for protocol in Protocol::ALL {
        let name = protocol.kind().name();
        let mut config = get(move |State(app): State<App>| async move {
            ok(app.runtime.service_config(protocol).await?)
        })
        .put(
            move |State(app): State<App>, headers: HeaderMap, Json(input): Json<Value>| async move {
                ok(app
                    .runtime
                    .save_service_config(protocol, revision(&headers)?, input)
                    .await?)
            },
        );
        if matches!(protocol, Protocol::Radius | Protocol::Hwtacacs) {
            config = config.layer(DefaultBodyLimit::max(ACCOUNT_DOCUMENT_BYTES));
            router = router.route(
                &format!("/{name}/sessions"),
                get(move |State(app): State<App>| perform(app, protocol, Operation::Sessions)),
            );
        }
        router = router.route(&format!("/{name}/config"), config).route(
            &format!("/{name}/runtime"),
            get(move |State(app): State<App>| async move {
                ok(app.runtime.service_runtime(protocol).await)
            })
            .put(
                move |State(app): State<App>, Json(change): Json<Transition>| async move {
                    ok(app
                        .runtime
                        .set_service_running(protocol, change.revision, change.running)
                        .await?)
                },
            ),
        );
        if protocol == Protocol::Snmp {
            router = router.merge(snmp());
        } else if protocol == Protocol::Dhcp {
            router = router.route(
                "/dhcp/leases",
                get(move |State(app): State<App>| perform(app, protocol, Operation::Leases))
                    .delete(move |State(app): State<App>, Json(lease): Json<Lease>| {
                        perform(app, protocol, Operation::Release(lease))
                    }),
            );
        } else {
            router = router.route(
                &format!("/{name}/requests"),
                get(move |State(app): State<App>| perform(app, protocol, Operation::Requests))
                    .delete(move |State(app): State<App>| perform(app, protocol, Operation::Clear)),
            );
        }
    }
    router
}

fn snmp() -> Router<App> {
    let protocol = Protocol::Snmp;
    let mut router = Router::new().route(
        "/snmp/trap/runtime",
        put(
            |State(app): State<App>, Json(change): Json<Transition>| async move {
                ok(app
                    .runtime
                    .set_snmp_trap_running(change.revision, change.running)
                    .await?)
            },
        ),
    );
    for &action in SnmpAction::READ {
        router = router.route(
            &format!("/snmp/{}", action.resource()),
            get(move |State(app): State<App>| {
                perform(
                    app,
                    protocol,
                    Operation::Snmp(action, serde_json::json!({})),
                )
            }),
        );
    }
    for &action in SnmpAction::CLEAR {
        router = router.route(
            &format!("/snmp/{}", action.resource()),
            delete(move |State(app): State<App>| {
                perform(
                    app,
                    protocol,
                    Operation::Snmp(action, serde_json::json!({})),
                )
            }),
        );
    }
    for &action in SnmpAction::SUBMIT {
        router = router.route(
            &format!("/snmp/{}", action.resource()),
            post(
                move |State(app): State<App>,
                      Extension(role): Extension<Role>,
                      Json(mut input): Json<Value>| async move {
                    let monitor_search =
                        role == Role::SnmpMonitor && action.resource() == "traps/search";
                    if monitor_search {
                        // This grant covers translated Trap rows only. Prevent
                        // the worker from building the workspace report at all.
                        if !input.is_object() {
                            input = serde_json::json!({});
                        }
                        input["includeMib"] = Value::Bool(false);
                    }
                    let mut data = app
                        .runtime
                        .services
                        .perform(protocol, Operation::Snmp(action, input))
                        .await?;
                    // Also enforce the grant at the public response boundary.
                    if monitor_search {
                        if let Some(page) = data.as_object_mut() {
                            page.remove("mib");
                        }
                    }
                    ok(data)
                },
            )
            .layer(DefaultBodyLimit::max(action.body_limit())),
        );
    }
    router
}
