//! The CLI assigns compact, connection-local numbers. Re-query the collector for
//! every lookup, so a stale number cannot select a different peer after a reorder.
mod format;
mod routes;

pub(super) use format::table;
use format::{cell, family, family_name, number, remote, report_rib};
use netnexus_core::{BmpQuery, BmpReader};
use serde_json::{json, Value};
use std::{
    collections::{hash_map::Entry, HashMap, HashSet},
    time::Duration,
};

const COMPLETION_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct BmpSession {
    // The client list has parent 0. Each client's four child lists start from 1.
    ids: HashMap<(Group, u16), HashMap<String, u16>>,
    pager: Option<routes::Pager>,
}

pub(super) struct Output {
    pub text: String,
    pub more: Option<(usize, usize)>,
}

impl Output {
    fn done(text: String) -> Self {
        Self { text, more: None }
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Group {
    Client,
    Session,
    Instance,
    SessionReport,
    InstanceReport,
}

impl Group {
    fn query(self) -> BmpQuery {
        match self {
            Self::Client => BmpQuery::Clients,
            Self::Session => BmpQuery::Sessions,
            Self::Instance => BmpQuery::Instances,
            Self::SessionReport => BmpQuery::SessionStatistics,
            Self::InstanceReport => BmpQuery::InstanceStatistics,
        }
    }

    fn id_key(self) -> &'static str {
        match self {
            Self::Client => "clientId",
            Self::Session => "sessionId",
            Self::Instance => "instanceId",
            Self::SessionReport | Self::InstanceReport => "reportId",
        }
    }

    fn missing(self, client: u16, id: u16) -> String {
        let (label, command) = match self {
            Self::Client => return format!("client-id {id}不存在，请先执行 show bmp client"),
            Self::Session => ("session-id", "session"),
            Self::Instance => ("instance-id", "instance"),
            Self::SessionReport => ("report-id", "statistic session"),
            Self::InstanceReport => ("report-id", "statistic instance"),
        };
        format!("{label} {id}不存在，请先执行 show bmp {command} client-id {client}")
    }

    fn identity(self, row: &Value) -> String {
        let rd = |v: &Value| {
            let (raw, display) = if matches!(self, Self::Instance | Self::InstanceReport) {
                ("instanceRdRaw", "instanceRd")
            } else {
                ("sessionRdRaw", "sessionRd")
            };
            if v[raw].is_null() || v[raw] == "" {
                cell(&v[display])
            } else {
                cell(&v[raw])
            }
        };
        match self {
            Self::Client => format!(
                "{}|{}|{}|{}",
                cell(&row["localIp"]),
                cell(&row["localPort"]),
                cell(&row["remoteIp"]),
                cell(&row["remotePort"])
            ),
            Self::Session => format!(
                "{}|{}|{}|{}",
                cell(&row["sessionType"]),
                rd(row),
                cell(&row["sessionIp"]),
                cell(&row["sessionAs"])
            ),
            Self::Instance => {
                let af = family(row)
                    .map(|f| format!("{}|{}", f.afi, f.safi))
                    .unwrap_or_default();
                format!("{}|{}|{af}", cell(&row["instanceType"]), rd(row))
            }
            Self::SessionReport if row["session"].is_object() => {
                format!(
                    "{}|{}",
                    Self::Session.identity(&row["session"]),
                    report_rib(row)
                )
            }
            Self::InstanceReport if row["instance"].is_object() => {
                let instance = &row["instance"];
                format!("{}|{}", cell(&instance["instanceType"]), rd(instance))
            }
            Self::SessionReport | Self::InstanceReport => cell(&row["updatedAt"]),
        }
    }

    fn description(self, row: &Value) -> String {
        let field = |name: &str| cell(&row[name]);
        match self {
            Self::Client => format!("SysName: {} Remote: {}", field("sysName"), remote(row)),
            Self::Session => format!(
                "PeerIP: {} AS: {} RD: {} State: {}",
                field("sessionIp"),
                field("sessionAs"),
                field("sessionRd"),
                field("sessionState")
            ),
            Self::Instance => format!(
                "RD: {} AF: {} State: {}",
                field("instanceRd"),
                family_name(row),
                field("instanceState")
            ),
            _ => String::new(),
        }
    }
}

fn arg_id(args: &Value, group: Group) -> Result<u16, String> {
    number(&args[group.id_key()])
        .and_then(|n| u16::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| "Invalid command.".into())
}

fn select(group: Group, rows: Vec<Value>, client: u16, args: &Value) -> Result<Value, String> {
    let id = arg_id(args, group)?;
    let mut row = rows
        .into_iter()
        .find(|row| row["__cliId"] == id)
        .ok_or_else(|| group.missing(client, id))?;
    if group == Group::Instance {
        if let Some(af) = family(&row) {
            row["afi"] = af.afi.into();
            row["safi"] = af.safi.into();
        }
    }
    Ok(row)
}

impl BmpSession {
    pub(super) fn cancel_pager(&mut self) {
        self.pager = None;
    }

    async fn rows(
        &mut self,
        reader: &BmpReader,
        group: Group,
        client: Option<&Value>,
    ) -> Result<Vec<Value>, String> {
        let parent = client.and_then(|row| number(&row["__cliId"])).unwrap_or(0) as u16;
        let input = client.map_or_else(|| json!({}), |client| json!({"client":client}));
        let result = reader
            .query(group.query(), input)
            .await
            .map_err(|e| e.to_string())?;
        let Value::Array(mut rows) = result else {
            return Err("BMP查询失败".into());
        };
        let ids = self.ids.entry((group, parent)).or_default();
        for row in &mut rows {
            let next = ids.len() + 1;
            let key = group.identity(row);
            let id = match ids.entry(key) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => *entry
                    .insert(u16::try_from(next).map_err(|_| "临时 ID 已用尽，请重新连接 CLI")?),
            };
            row["__cliId"] = id.into();
        }
        Ok(rows)
    }

    async fn client(&mut self, reader: &BmpReader, args: &Value) -> Result<Value, String> {
        let clients = self.rows(reader, Group::Client, None).await?;
        select(Group::Client, clients, 0, args)
    }

    async fn list(
        &mut self,
        reader: &BmpReader,
        group: Group,
        args: &Value,
    ) -> Result<Vec<Value>, String> {
        if group == Group::Client {
            return self.rows(reader, group, None).await;
        }
        let client = self.client(reader, args).await?;
        self.rows(reader, group, Some(&client)).await
    }

    pub(super) async fn candidates(
        &mut self,
        reader: &BmpReader,
        name: &str,
        args: &Value,
    ) -> Result<Vec<(String, String)>, String> {
        let group = match name {
            "bmp.clients" => Group::Client,
            "bmp.sessions" => Group::Session,
            "bmp.instances" => Group::Instance,
            _ => return Ok(Vec::new()),
        };
        if group != Group::Client && args["clientId"].is_null() {
            return Ok(Vec::new());
        }
        let rows = tokio::time::timeout(COMPLETION_TIMEOUT, self.list(reader, group, args))
            .await
            .map_err(|_| {
                format!(
                    "Dynamic parameter provider timed out after {} ms",
                    COMPLETION_TIMEOUT.as_millis()
                )
            })??;
        let mut seen = HashSet::new();
        Ok(rows
            .iter()
            .filter_map(|row| {
                let token = cell(&row["__cliId"]);
                seen.insert(token.clone())
                    .then(|| (token, format::clean(&group.description(row))))
            })
            .collect())
    }

    pub(super) async fn execute(
        &mut self,
        reader: &BmpReader,
        command: &str,
        args: &Value,
        page: usize,
    ) -> Result<Output, String> {
        if page > 1 {
            let pager = self.pager.take().ok_or("No active route query.")?;
            return self.route_page(reader, pager, page).await;
        }
        self.cancel_pager();
        let group = match command {
            "show-bmp-status" => {
                return Ok(Output::done(format!(
                    "BMP running: {}\r\n",
                    reader.running().await
                )))
            }
            "show-bmp-client" => Group::Client,
            "show-bmp-session" => Group::Session,
            "show-bmp-instance" => Group::Instance,
            "show-bmp-statistic-session" => Group::SessionReport,
            "show-bmp-statistic-instance" => Group::InstanceReport,
            "show-bmp-route-session" => return self.routes(reader, Group::Session, args).await,
            "show-bmp-route-instance" => return self.routes(reader, Group::Instance, args).await,
            _ => return Err(format!("No command group registered: {command}")),
        };
        let rows = self.list(reader, group, args).await?;
        if args[group.id_key()].is_null() {
            return Ok(Output::done(format::list(group, &rows)));
        }
        let client = arg_id(args, Group::Client)?;
        let row = select(group, rows, client, args)?;
        Ok(Output::done(if args["verbose"] == true {
            format::json(&row)
        } else {
            format::list(group, &[row])
        }))
    }
}
