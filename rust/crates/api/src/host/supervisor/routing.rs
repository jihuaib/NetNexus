//! Per-protocol ownership. Reads share a lease, while start/stop drains all
//! in-flight requests before handing the settings files to their next owner.
use super::{Worker, Workers};
use crate::shared::{
    error::{bad, failure, Error},
    ok,
    process::ROUTING_RUNTIME,
    routing::{Transition, WorkerTransition},
    Kind, Reply,
};
use axum::http::Method;
use netnexus_core::{Protocol, Routing, RoutingRevisions};
use serde_json::json;
use std::{
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    sync::{OwnedRwLockReadGuard, RwLock, RwLockWriteGuard},
    time::timeout,
};

const TRANSITION_LIMIT: Duration = Duration::from_secs(30);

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
            if change.running {
                self.client(true).await?;
            }
            self.json(Method::PUT, ROUTING_RUNTIME, serde_json::to_value(request)?)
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
            // A crashed child cannot return its latest document versions.
            // Fence stale editors without starting a replacement.
            worker.invalidate(local, protocol).await?;
            *live = false;
        }
        Ok(live)
    }

    pub(in crate::host) async fn routing_owner(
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

    pub(in crate::host) async fn set_routing(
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
                        worker.close().await;
                        if *live {
                            worker.invalidate(&local, protocol).await?;
                            *live = false;
                        }
                        if let Some(runtime) = self.instance.runtime.get().and_then(Weak::upgrade) {
                            runtime.resync();
                        }
                        return Err(bad(error.to_string()));
                    }
                }
                *live = change.running;
            }
            ok(json!({"running":*live,"revision":change.revision}))
        })
        .await
        .map_err(failure)?
    }
}
