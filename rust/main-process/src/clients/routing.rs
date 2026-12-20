//! Per-protocol ownership. Reads share a lease, while start/stop drains all
//! in-flight requests before handing the settings files to their next owner.
use super::{Worker, Workers, TRANSITION_LIMIT};
use axum::http::Method;
use netnexus_contracts::{process::ROUTING_RUNTIME, Kind};
use netnexus_core::{Protocol, Routing, RoutingRevisions};
use netnexus_protocol_http::{
    error::{bad, failure, Error},
    ok,
    routing::{Transition, WorkerTransition},
    Reply,
};
use serde_json::json;
use std::sync::Arc;
use tokio::{
    sync::{OwnedRwLockReadGuard, RwLock, RwLockWriteGuard},
    time::timeout,
};

// True only after the listener has successfully bound and until it is reaped.
pub(super) type Owner = Arc<RwLock<bool>>;

impl Worker {
    async fn change_routing(
        &self,
        change: Transition,
        revisions: RoutingRevisions,
    ) -> anyhow::Result<Option<RoutingRevisions>> {
        let request = WorkerTransition {
            change,
            revisions: change.running.then_some(revisions),
        };
        let send = async {
            let client = if change.running {
                self.ensure_started().await?
            } else {
                self.client().await?
            };
            client
                .json(Method::PUT, ROUTING_RUNTIME, serde_json::to_value(request)?)
                .await
        };
        let response = timeout(TRANSITION_LIMIT, send)
            .await
            .map_err(|_| anyhow::anyhow!("{} 子进程响应超时", self.kind.label()))??;
        if change.running {
            return Ok(None);
        }
        let revisions = serde_json::from_value(response)?;
        self.finish_stop().await;
        Ok(Some(revisions))
    }

    async fn invalidate(&self, local: &Routing, protocol: Protocol) -> Result<(), Error> {
        let revisions = RoutingRevisions::new(self.generation()).map_err(failure)?;
        local.restore_revisions(protocol, revisions).await?;
        Ok(())
    }
}

impl Workers {
    fn routing(&self, protocol: Protocol) -> (&Worker, &Owner) {
        match protocol {
            Protocol::Bgp => (self.get(Kind::Bgp), &self.bgp),
            Protocol::Bmp => (self.get(Kind::Bmp), &self.bmp),
        }
    }

    async fn exclusive(
        &self,
        protocol: Protocol,
        local: &Routing,
    ) -> Result<RwLockWriteGuard<'_, bool>, Error> {
        let (worker, owner) = self.routing(protocol);
        let mut live = timeout(TRANSITION_LIMIT, owner.write())
            .await
            .map_err(|_| bad(format!("{} 仍在处理请求，请稍后重试", worker.kind.label())))?;
        if *live && worker.pid().is_none() {
            // An authenticated collector reports a terminal error only after
            // draining. Its configuration was immutable, and profiles stayed
            // on the host, so current editors can safely fix and restart it.
            if protocol == Protocol::Bmp && local.bmp_stopped_with_error() {
                *live = false;
                return Ok(live);
            }
            // A crashed child cannot return its latest document versions.
            // Fence stale editors without starting a replacement.
            tracing::warn!(
                protocol = worker.kind.name(),
                "协议进程已丢失，正在重置配置版本"
            );
            worker.invalidate(local, protocol).await?;
            *live = false;
        }
        Ok(live)
    }

    pub(crate) async fn routing_owner(
        &self,
        protocol: Protocol,
        local: &Routing,
    ) -> Result<OwnedRwLockReadGuard<bool>, Error> {
        let (worker, owner) = self.routing(protocol);
        loop {
            let live = owner.clone().read_owned().await;
            match (*live, worker.pid()) {
                (false, None) | (true, Some(_)) => return Ok(live),
                (false, Some(_)) => return Err(bad("协议子进程尚未退出".into())),
                (true, None) => drop(live),
            }
            drop(self.exclusive(protocol, local).await?);
        }
    }

    pub(crate) async fn set_routing(
        self: Arc<Self>,
        protocol: Protocol,
        local: Arc<Routing>,
        change: Transition,
    ) -> Reply {
        // An HTTP disconnect cannot cancel a bind or a shutdown halfway through.
        tokio::spawn(async move {
            let mut live = self.exclusive(protocol, &local).await?;
            let revisions = local.revisions(protocol, change.revision).await?;
            if *live != change.running {
                let (worker, _) = self.routing(protocol);
                match worker.change_routing(change, revisions).await {
                    Ok(None) => (),
                    Ok(Some(updated)) => local.restore_revisions(protocol, updated).await?,
                    Err(error) => {
                        tracing::error!(
                            protocol = worker.kind.name(),
                            running = change.running,
                            revision = change.revision,
                            "路由协议启停失败，正在回收子进程"
                        );
                        worker.close().await;
                        if *live {
                            worker.invalidate(&local, protocol).await?;
                            *live = false;
                        }
                        self.registry.resync();
                        return Err(bad(error.to_string()));
                    }
                }
                *live = change.running;
                tracing::info!(
                    protocol = worker.kind.name(),
                    running = *live,
                    revision = change.revision,
                    "路由协议运行状态已变更"
                );
            }
            ok(json!({"running":*live,"revision":change.revision}))
        })
        .await
        .map_err(failure)?
    }
}
