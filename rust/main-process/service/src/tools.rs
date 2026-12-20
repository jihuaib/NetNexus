//! Per-instance tools. Histories and settings share an atomic document so changing
//! a retention limit also discards excess entries, even across a restart.
use crate::Error;
use netnexus_storage::{Secrets, Store, ToolFile};
use netnexus_tools::{generate, http, tcp_ao};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::VecDeque, sync::Arc};
use tokio::sync::{watch, Mutex, Semaphore};

const DEFAULT_HISTORY_LIMIT: u64 = 10;
const HISTORY_BYTES: usize = 8 * 1024 * 1024;
const MAX_CONCURRENT_TOOLS: usize = 8;

const HISTORY_LIMITS: std::ops::RangeInclusive<u64> = 10..=1000;

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy)]
pub enum HistoryKind {
    Strings,
    Packets,
}

#[derive(Clone, Copy)]
pub enum ToolConfig {
    Settings,
    Connections,
    Calculator,
}

#[derive(Default, Deserialize, Serialize)]
struct Document {
    revision: u64,
    config: Value,
}

impl Document {
    fn change(&mut self, revision: u64, config: Value) -> Result<()> {
        if self.revision != revision {
            return Err(Error::StaleRevision);
        }
        self.config = config;
        self.revision += 1;
        Ok(())
    }
}

#[derive(Default, Deserialize, Serialize)]
struct History {
    settings: Document,
    strings: VecDeque<Value>,
    packets: VecDeque<Value>,
}

impl History {
    fn rows(&mut self, kind: HistoryKind) -> &mut VecDeque<Value> {
        match kind {
            HistoryKind::Strings => &mut self.strings,
            HistoryKind::Packets => &mut self.packets,
        }
    }

    fn limit(&self, kind: HistoryKind) -> usize {
        let config = &self.settings.config;
        match kind {
            HistoryKind::Strings => &config["stringGenerator"]["maxStringHistory"],
            HistoryKind::Packets => &config["packetParser"]["maxMessageHistory"],
        }
        .as_u64()
        .unwrap_or(DEFAULT_HISTORY_LIMIT) as usize
    }

    fn trim(&mut self, kind: HistoryKind) {
        let limit = self.limit(kind);
        let rows = self.rows(kind);
        rows.drain(..rows.len().saturating_sub(limit));
        // Large captures must not turn a high record count into unbounded storage.
        let mut remaining = HISTORY_BYTES;
        let keep = rows
            .iter()
            .rev()
            .take_while(|row| {
                let bytes = serde_json::to_vec(row).expect("JSON value").len();
                if bytes > remaining {
                    return false;
                }
                remaining -= bytes;
                true
            })
            .count();
        rows.drain(..rows.len() - keep);
    }

    fn settings(&mut self, update: Option<(u64, Value)>) -> Result<()> {
        if let Some((revision, input)) = update {
            let limit = |v: &Value| {
                v.as_u64()
                    .filter(|n| HISTORY_LIMITS.contains(n))
                    .ok_or_else(|| Error::Invalid("历史条数应为 10 至 1000".into()))
            };
            self.settings.change(revision, json!({
                "stringGenerator":{"maxStringHistory":limit(&input["stringGenerator"]["maxStringHistory"])?},
                "packetParser":{"maxMessageHistory":limit(&input["packetParser"]["maxMessageHistory"])?}
            }))?;
            self.trim(HistoryKind::Strings);
            self.trim(HistoryKind::Packets);
        } else if self.settings.config.is_null() {
            self.settings.config = json!({
                "stringGenerator":{"maxStringHistory":DEFAULT_HISTORY_LIMIT},
                "packetParser":{"maxMessageHistory":DEFAULT_HISTORY_LIMIT}
            });
        }
        Ok(())
    }
}

fn calculator(input: Value) -> Result<Value> {
    let form = &input["formState"];
    if !form.is_object() || !input["algorithm"].is_string() {
        return Err(Error::Invalid("计算器状态无效".into()));
    }
    // Only save non-secret fields, never the supplied key or computed traffic key.
    Ok(json!({
        "formState": {"key":"","sne":form["sne"], "ipPacket":form["ipPacket"],
            "isnA":form["isnA"],"isnB":form["isnB"]},
        "algorithm":input["algorithm"], "skipKdf":input["skipKdf"],
        "includeOtherOptions":input["includeOtherOptions"], "includePseudoHeader":input["includePseudoHeader"]
    }))
}

pub struct Tools {
    store: Arc<Mutex<Arc<Store>>>,
    stopping: watch::Receiver<bool>,
    slots: Arc<Semaphore>,
}

fn invalid(error: anyhow::Error) -> Error {
    Error::Invalid(error.to_string())
}

impl Tools {
    pub(super) fn new(store: Arc<Store>, stopping: watch::Receiver<bool>) -> Self {
        Self {
            store: Arc::new(Mutex::new(store)),
            stopping,
            slots: Arc::new(Semaphore::new(MAX_CONCURRENT_TOOLS)),
        }
    }

    fn permit(&self) -> Result<tokio::sync::OwnedSemaphorePermit> {
        if *self.stopping.borrow() {
            return Err(Error::Stopping);
        }
        self.slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Invalid("工具繁忙，请稍后重试".into()))
    }

    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let permit = self.permit()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work()
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    async fn stored(
        &self,
        work: impl FnOnce(&Secrets) -> Result<Value> + Send + 'static,
    ) -> Result<Value> {
        // Admit work before waiting for the document lock, bounding queued request bodies.
        let permit = self.permit()?;
        let store = self.store.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work(&Secrets::new(store.directory()))
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub async fn config(&self, kind: ToolConfig, update: Option<(u64, Value)>) -> Result<Value> {
        self.stored(move |storage| {
            let file = match kind {
                ToolConfig::Settings => {
                    let mut history: History = storage.load_tool(ToolFile::History)?;
                    let changed = update.is_some();
                    history.settings(update)?;
                    if changed {
                        storage.save_tool(ToolFile::History, &history)?;
                    }
                    return Ok(json!(history.settings));
                }
                ToolConfig::Calculator => ToolFile::Calculator,
                ToolConfig::Connections => ToolFile::Connections,
            };
            let mut saved: Document = storage.load_tool(file)?;
            if let Some((revision, value)) = update {
                let config = if matches!(kind, ToolConfig::Calculator) {
                    calculator(value)?
                } else if value.is_null() {
                    http::defaults()
                } else {
                    http::normalize(value).map_err(invalid)?
                };
                saved.change(revision, config)?;
                storage.save_tool(file, &saved)?;
            } else if matches!(kind, ToolConfig::Connections) && saved.config.is_null() {
                saved.config = http::defaults();
            }
            Ok(json!(saved))
        })
        .await
    }

    pub async fn history(&self, kind: HistoryKind, clear: bool) -> Result<Value> {
        self.stored(move |storage| {
            let mut history: History = storage.load_tool(ToolFile::History)?;
            if clear {
                history.rows(kind).clear();
                storage.save_tool(ToolFile::History, &history)?;
                return Ok(Value::Null);
            }
            Ok(json!(history.rows(kind)))
        })
        .await
    }

    async fn remember(&self, kind: HistoryKind, input: Value) -> Result<()> {
        self.stored(move |storage| {
            let mut history: History = storage.load_tool(ToolFile::History)?;
            let rows = history.rows(kind);
            if !rows.contains(&input) {
                rows.push_back(input);
                history.trim(kind);
                storage.save_tool(ToolFile::History, &history)?;
            }
            Ok(Value::Null)
        })
        .await?;
        Ok(())
    }

    pub async fn strings(&self, input: Value) -> Result<Value> {
        let template = json!({
            "template": input["template"], "placeholder": input["placeholder"],
            "start": input["start"], "end": input["end"]
        });
        let result = self
            .blocking(move || Ok(Value::from(generate(&input).map_err(invalid)?)))
            .await?;
        self.remember(HistoryKind::Strings, template).await?;
        Ok(result)
    }

    pub async fn packet(&self, input: Value, history: bool) -> Result<Value> {
        if history && input["packetData"].is_string() {
            self.remember(HistoryKind::Packets, json!({
                "packetData":input["packetData"], "protocolPort":input["protocolPort"],
                "protocolType":input["protocolType"], "transportProtocol":input["transportProtocol"],
                "startLayer":input["startLayer"]
            })).await?;
        }
        self.blocking(move || netnexus_codec_packet::parse(&input).map_err(Error::Invalid))
            .await
    }

    pub async fn mac(&self, input: Value) -> Result<Value> {
        self.blocking(move || tcp_ao::calculate(input).map_err(invalid))
            .await
    }

    pub async fn http_request(&self, input: Value) -> Result<Value> {
        let _slot = self.permit()?;
        let mut stop = self.stopping.clone();
        tokio::select! {
            _ = stop.wait_for(|stopping| *stopping) => Err(Error::Stopping),
            result = http::send(input) => result.map_err(invalid),
        }
    }
}
