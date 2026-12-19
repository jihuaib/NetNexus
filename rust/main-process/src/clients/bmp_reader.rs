//! External transports get a typed read-only capability, never an App or session token.
use super::Workers;
use axum::http::Method;
use netnexus_contracts::{process::ROUTING_RUNTIME, Kind};
use netnexus_core::{BmpQuery, BmpReader, BmpSource, Error, Protocol, Routing};
use netnexus_protocol_http::routing::bmp::{read_external, EXTERNAL_QUERY};
use serde_json::{json, Value};
use std::sync::Arc;

struct Source {
    local: Arc<Routing>,
    workers: Option<Arc<Workers>>,
}

pub(crate) fn reader(local: Arc<Routing>, workers: Option<Arc<Workers>>) -> BmpReader {
    BmpReader::new(Arc::new(Source { local, workers }))
}

#[async_trait::async_trait]
impl BmpSource for Source {
    async fn running(&self) -> bool {
        if let Some(workers) = &self.workers {
            let worker = workers.get(Kind::Bmp);
            return worker.pid().is_some()
                && worker
                    .json(Method::GET, ROUTING_RUNTIME, Value::Null)
                    .await
                    .is_ok_and(|state| state["running"] == true);
        }
        self.local
            .request(Protocol::Bmp, "getRuntimeState", vec![])
            .await
            .is_ok_and(|state| state["running"] == true)
    }

    async fn query(&self, query: BmpQuery, input: Value) -> Result<Value, Error> {
        let Some(workers) = &self.workers else {
            return read_external(&self.local, query, input).await;
        };
        let worker = workers.get(Kind::Bmp);
        let live = workers.bmp.read().await;
        if !*live || worker.pid().is_none() {
            return Err(Error::Invalid("BMP未启动".into()));
        }
        worker
            .json(Method::POST, EXTERNAL_QUERY, json!([query, input]))
            .await
            .map_err(|error| Error::Invalid(error.to_string()))
    }
}
