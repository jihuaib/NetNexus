//! External callers receive only the BMP query capability. The source routes
//! reads to the same protocol owner as the management runtime.
use crate::Error;
use async_trait::async_trait;
pub use netnexus_bmp::BmpQuery;
use serde_json::Value;
use std::sync::Arc;

#[async_trait]
pub trait BmpSource: Send + Sync {
    async fn running(&self) -> bool;
    async fn query(&self, query: BmpQuery, input: Value) -> Result<Value, Error>;
}

#[derive(Clone)]
pub struct BmpReader(Arc<dyn BmpSource>);

impl BmpReader {
    pub fn new(source: Arc<dyn BmpSource>) -> Self {
        Self(source)
    }

    pub async fn running(&self) -> bool {
        self.0.running().await
    }

    pub async fn query(&self, query: BmpQuery, input: Value) -> Result<Value, Error> {
        self.0.query(query, input).await
    }
}
