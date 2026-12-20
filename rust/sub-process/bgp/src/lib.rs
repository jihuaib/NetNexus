//! BGP simulator service. One runtime owns the listeners and neighbor tasks,
//! independently of the number of attached clients and monitor windows.
mod config;
mod database;
mod link_state;
mod mrt;
mod outbound;
mod rib;
mod route;
mod rules;
mod session;
mod settings;
mod special;

use anyhow::{ensure, Context as _, Result};
use config::{
    config_key, family, family_id, num_or, number, route_family, string, Config, PeerConfig,
};
pub use database::database_files;
use netnexus_bgp_codec::{encode_message, Context, Message};
use rib::Rib;
use serde_json::{json, Value};
use session::{Inbound, Peer};
pub use settings::BgpSettings;
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::{
    net::TcpListener,
    sync::{watch, Mutex},
    task::JoinHandle,
};

type Emit = Arc<dyn Fn(&str, Value) + Send + Sync>;

// Error chains may include raw user fields, SQL, or an imported file. Log only
// fixed diagnostics and typed error codes. The caller still gets the original error.
fn failure(error: &anyhow::Error) -> String {
    if let Some(e) = error.downcast_ref::<rusqlite::Error>() {
        return format!("SQLite {:?}", e.sqlite_error_code());
    }
    if let Some(e) = error.downcast_ref::<std::io::Error>() {
        return format!("I/O {:?}", e.kind());
    }
    if error.is::<tokio::time::error::Elapsed>() {
        return "timeout".into();
    }
    error
        .downcast_ref::<&'static str>()
        .copied()
        .unwrap_or("BGP 操作失败")
        .into()
}

#[derive(Clone)]
pub struct Bgp(Arc<Mutex<Service>>);

/// A slow upload must not apply to a different listener after a restart.
pub struct MrtImport {
    family: u8,
    limit: u32,
    changes: watch::Receiver<()>,
}

struct Service {
    settings: BgpSettings,
    file: PathBuf,
    runtime: Option<Runtime>,
    emit: Emit,
}

struct Runtime {
    config: Config,
    listeners: Vec<JoinHandle<()>>,
    inbound: Inbound,
    peers: BTreeMap<IpAddr, Peer>,
    db: Rib,
    changes: watch::Sender<()>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        for task in &self.listeners {
            task.abort();
        }
    }
}

// Use an independent file so opening the new RIB never overwrites a pre-partition database.
const LISTEN_BACKLOG: i32 = 128;
const LINUX_EAFNOSUPPORT: i32 = 97;
const BSD_EAFNOSUPPORT: i32 = 47;
const WSAEAFNOSUPPORT: i32 = 10047;
const RIB_FILE: &str = "routes-v2.sqlite";

pub fn default_mrt_files() -> Result<Value> {
    Ok(mrt::samples())
}

impl Bgp {
    pub fn new(directory: &Path, emit: Emit) -> Result<Self> {
        let settings = BgpSettings::new(directory)?;
        Ok(Self(Arc::new(Mutex::new(Service {
            file: settings.directory().join(RIB_FILE),
            settings,
            runtime: None,
            emit,
        }))))
    }
    pub async fn running(&self) -> bool {
        self.0.lock().await.runtime.is_some()
    }
    pub async fn shutdown(&self) {
        self.0.lock().await.stop().await;
    }
    pub async fn prepare_mrt(&self, family: u8, limit: Option<u32>) -> Result<MrtImport> {
        let service = self.0.lock().await;
        let rt = service.runtime.as_ref().context("BGP 协议没有运行")?;
        let family = rt.enabled(&json!(family))?;
        let limit = limit.unwrap_or(mrt::DEFAULT_IMPORT_ROUTES);
        mrt::validate_import(family, limit)?;
        Ok(MrtImport {
            family,
            limit,
            changes: rt.changes.subscribe(),
        })
    }
    pub async fn import_mrt(&self, job: MrtImport, file: std::fs::File) -> Result<Value> {
        let service = self.0.lock().await;
        let rt = service.runtime.as_ref().context("BGP 协议没有运行")?;
        ensure!(
            job.changes.same_channel(&rt.changes.subscribe()),
            "BGP 已重启，请重新导入 MRT"
        );
        rt.mutate(move |db| mrt::import_file(db, file, job.limit, job.family))
            .await
    }
    pub async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value> {
        let mut service = self.0.lock().await;
        service.call(method, args).await.inspect_err(|e| {
            tracing::error!(operation = method, reason = %failure(e), "BGP 操作失败");
        })
    }
}

fn bind(addr: SocketAddr) -> std::io::Result<TcpListener> {
    use socket2::{Domain, Socket, Type};
    let sock = Socket::new(Domain::for_address(addr), Type::STREAM, None)?;
    if addr.is_ipv6() {
        sock.set_only_v6(true)?;
    }
    #[cfg(unix)]
    sock.set_reuse_address(true)?;
    sock.set_nonblocking(true)?;
    sock.bind(&addr.into())?;
    sock.listen(LISTEN_BACKLOG)?;
    TcpListener::from_std(sock.into())
}

impl Service {
    fn status(&self) -> Value {
        if let Some(rt) = &self.runtime {
            json!({
                "running": true,
                "addressFamilies": rt.config.families,
                "port": rt.config.port
            })
        } else {
            json!({"running": false, "addressFamilies": []})
        }
    }

    fn start(&mut self, value: &Value) -> Result<()> {
        ensure!(self.runtime.is_none(), "BGP 已启动");
        let config = Config::parse(value)?;
        let mut bound = vec![];
        let required = |addr| {
            bind(addr).inspect_err(|e| {
                tracing::error!(local = %addr, reason = ?e.kind(), "BGP TCP 监听失败");
            })
        };
        if let Some(ip) = value["listenIp"].as_str() {
            bound.push(required(SocketAddr::new(ip.parse()?, config.port))?);
        } else {
            bound.push(
                required((Ipv4Addr::UNSPECIFIED, config.port).into())
                    .context("BGP IPv4 监听失败")?,
            );
            let addr = (Ipv6Addr::UNSPECIFIED, config.port).into();
            match bind(addr) {
                Ok(sock) => bound.push(sock),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::Unsupported | std::io::ErrorKind::AddrNotAvailable
                    ) || matches!(
                        e.raw_os_error(),
                        Some(LINUX_EAFNOSUPPORT | BSD_EAFNOSUPPORT | WSAEAFNOSUPPORT)
                    ) =>
                {
                    tracing::debug!(local = %addr, reason = ?e.kind(), "BGP 未启用 IPv6")
                }
                Err(e) => {
                    tracing::error!(local = %addr, reason = ?e.kind(), "BGP TCP 监听失败");
                    return Err(e).context("BGP IPv6 监听失败");
                }
            }
        }
        let db = Rib::open(&self.file)?;
        let inbound = Inbound::default();
        let listeners = bound
            .into_iter()
            .map(|s| session::listen(s, inbound.clone()))
            .collect();
        tracing::info!(
            port = config.port,
            local_as = config.local_as,
            router_id = %config.router_id,
            families = ?config.families,
            "BGP 服务启动成功"
        );
        self.runtime = Some(Runtime {
            config,
            listeners,
            inbound,
            peers: BTreeMap::new(),
            db,
            changes: watch::channel(()).0,
        });
        (self.emit)("bgp:runtimeChanged", self.status());
        Ok(())
    }

    async fn stop(&mut self) {
        if let Some(mut rt) = self.runtime.take() {
            for task in rt.listeners.drain(..) {
                task.abort();
                let _ = task.await;
            }
            let mut tasks = tokio::task::JoinSet::new();
            for (_, peer) in std::mem::take(&mut rt.peers) {
                tasks.spawn(peer.close());
            }
            while tasks.join_next().await.is_some() {}
            tracing::info!(port = rt.config.port, "BGP 服务已停止");
            (self.emit)("bgp:runtimeChanged", self.status());
        }
    }

    async fn call(&mut self, method: &str, args: Vec<Value>) -> Result<Value> {
        let arg = args.first().unwrap_or(&Value::Null);
        if let Some(key) = method.strip_prefix("save").filter(|k| config_key(k)) {
            return self.settings.save(key, arg);
        }
        if let Some(key) = method.strip_prefix("load").filter(|k| config_key(k)) {
            return Ok(self.settings.get(key));
        }
        match method {
            "startBgp" => {
                self.start(arg)?;
                return Ok(Value::Null);
            }
            "stopBgp" => {
                self.stop().await;
                return Ok(Value::Null);
            }
            "getRuntime" => return Ok(self.status()),
            "getRoutes" | "getRouteDetail" | "getRouteGroupStates" => {
                let db = match &self.runtime {
                    Some(rt) => rt.db.clone(),
                    None if self.file.exists() => Rib::open(&self.file)?,
                    None if method == "getRouteGroupStates" => return Ok(json!({"groups": []})),
                    None if method == "getRoutes" => return Ok(json!({"list": [], "total": 0})),
                    None => anyhow::bail!("路由不存在"),
                };
                if method == "getRouteGroupStates" {
                    return db.run(|conn| rib::groups(conn)).await;
                }
                let f = number(arg)?.try_into()?;
                family(f)?;
                let read = method == "getRoutes";
                return db
                    .run(move |conn| {
                        if read {
                            rib::page(conn, f, &args)
                        } else {
                            let [_, route, ..] = args.as_slice() else {
                                anyhow::bail!("缺少查询路由")
                            };
                            rib::detail_with_attributes(conn, f, route)
                        }
                    })
                    .await;
            }
            "getPeerInfo" => {
                return Ok(self.runtime.as_ref().map_or(json!({}), Runtime::peer_info))
            }
            "getRouteDatabaseInfo" | "deleteRouteDatabase" => {
                return database::for_service(
                    &self.settings,
                    self.runtime.is_some(),
                    method.starts_with("delete"),
                )
            }
            "getDefaultMrtFiles" => return default_mrt_files(),
            "exportMrt" => {
                let f = number(&arg["addressFamily"])?.try_into()?;
                let c = arg.clone();
                let (db, cfg) = if let Some(rt) = &self.runtime {
                    (rt.db.clone(), rt.config.clone())
                } else {
                    (Rib::open(&self.file)?, self.settings.speaker_config()?)
                };
                return db.run(move |conn| mrt::export(conn, &cfg, f, &c)).await;
            }
            _ => {}
        }
        let rt = self.runtime.as_mut().context("BGP 协议没有运行")?;
        match method {
            "configIpv4Peer" | "configIpv6Peer" => {
                let peer = PeerConfig::parse(&rt.config, arg, method == "configIpv6Peer")?;
                rt.configure(peer, self.emit.clone()).await?;
            }
            "deletePeer" => {
                let ip = string(&arg["peerIp"]).parse()?;
                let mut c = rt.peers.get(&ip).context("邻居不存在")?.config.clone();
                if let Some(id) = arg.get("addressFamily") {
                    let f = family(number(id)?.try_into()?)?;
                    ensure!(c.open.families.contains(&f), "该地址族没有对应邻居");
                    c.open.families.retain(|v| *v != f);
                    c.open.add_path.retain(|(v, _)| *v != f);
                    c.open.extended_next_hop.retain(|(v, _)| *v != f);
                } else {
                    c.open.families.clear();
                }
                rt.configure(c, self.emit.clone()).await?;
            }
            "sendRawPacket" => {
                ensure!(
                    num_or(&arg["vrfIndex"], config::DEFAULT_VRF_INDEX)?
                        == config::DEFAULT_VRF_INDEX,
                    "不支持的 VRF"
                );
                let ip: IpAddr = string(&arg["peerIp"]).parse()?;
                return rt
                    .peers
                    .get(&ip)
                    .context("邻居不存在")?
                    .send_raw(string(&arg["packetHex"]))
                    .await;
            }
            "getInstanceInfo" => {
                let families = rt.config.families.clone();
                let peers = rt.peer_info();
                return rt
                    .db
                    .run(move |conn| {
                        let mut info = Vec::with_capacity(families.len());
                        for id in families {
                            let peer_count = peers[id.to_string()].as_array().map_or(0, Vec::len);
                            info.push(json!({
                                "addressFamily": id,
                                "peerCount": peer_count,
                                "routeCount": rib::count(conn, id)?
                            }));
                        }
                        Ok(Value::Array(info))
                    })
                    .await;
            }
            "deleteAllRoutesByFamily" => {
                let f = rt.enabled(arg)?;
                let mut args_iter = args.into_iter();
                let [_, options] = std::array::from_fn(|_| args_iter.next().unwrap_or_default());
                return rt.mutate(move |db| rib::clear(db, f, &options)).await;
            }
            "withdrawRouteGroup" => {
                return rt
                    .mutate(move |db| rib::withdraw(db, args.first().context("缺少路由组")?))
                    .await
            }
            "importRouteViewsData" => {
                let mut args = args.into_iter();
                let [Some(input), Some(limit), Some(family)] = std::array::from_fn(|_| args.next())
                else {
                    anyhow::bail!("缺少导入地址族")
                };
                let f = rt.enabled(&family)?;
                // Public RouteViews limits are counts. The storage importer
                // separately uses zero as its full-batch sentinel for restores.
                let limit = num_or(&limit, mrt::DEFAULT_IMPORT_ROUTES)?;
                mrt::validate_import(f, limit)?;
                return rt
                    .mutate(move |db| mrt::import(db, &input, &json!(limit), f))
                    .await;
            }
            _ => {
                let delete = method.starts_with("delete");
                let stem = method
                    .strip_prefix(if delete { "delete" } else { "generate" })
                    .and_then(|s| s.strip_suffix("Routes"))
                    .context("不支持的 BGP 操作")?;
                let default = route_family(stem)?;
                let f = rt.enabled(arg.get("addressFamily").unwrap_or(&json!(default)))?;
                ensure!(
                    f == default
                        || (default == family_id::IPV4_UNICAST && f == family_id::IPV4_LABEL),
                    "路由地址族与操作不匹配"
                );
                ensure!(arg.is_object(), "路由配置必须为对象");
                if delete {
                    ensure!(
                        family(f)?.safi != netnexus_bgp_codec::safi::QP
                            || arg["ipGenerationMode"] != "rangeIncrement"
                            || arg["routes"].is_array()
                            || arg["routeKey"].is_string(),
                        "指定范围递增 QP 路由请使用快照或路由组撤销"
                    );
                    ensure!(
                        string(&arg["peerIp"]).is_empty() && arg["source"] != "received",
                        "不能从本地路由组删除邻居通告的路由"
                    );
                }
                let mut config = arg.clone();
                if family(f)?.safi == netnexus_bgp_codec::safi::UNREACHABILITY {
                    for reporter in config["reporters"].as_array_mut().into_iter().flatten() {
                        ensure!(reporter.is_object(), "无效的 Reporter");
                        if reporter["routerId"].is_null() || reporter["routerId"] == "" {
                            reporter["routerId"] = json!(rt.config.router_id);
                        }
                        if reporter["asn"].is_null() || reporter["asn"] == "" {
                            reporter["asn"] = json!(rt.config.local_as);
                        }
                    }
                }
                let speaker = (f == family_id::IPV6_UNICAST).then(|| rt.config.clone());
                let stats = rt
                    .mutate(move |db| {
                        if delete && config["routes"].is_null() && num_or(&config["count"], 1)? == 1
                        {
                            return rib::delete_one(db, f, &config);
                        }
                        if let Some(speaker) = speaker.as_ref() {
                            let routes = route::generate_for(f, &config, Some(speaker))?;
                            rib::mutate(db, f, &config, routes, delete)
                        } else {
                            let routes = route::generate(f, &config)?;
                            rib::mutate(db, f, &config, routes, delete)
                        }
                    })
                    .await?;
                if !delete {
                    let name = match f {
                        family_id::IPV4_UNICAST => "Ipv4UNC",
                        family_id::IPV6_UNICAST => "Ipv6UNC",
                        family_id::IPV4_LABEL => "Ipv4Label",
                        _ => stem,
                    };
                    self.settings.save(&format!("{name}RouteConfig"), arg)?;
                }
                return Ok(stats);
            }
        }
        Ok(Value::Null)
    }
}

impl Runtime {
    fn enabled(&self, v: &Value) -> Result<u8> {
        let id = number(v)?.try_into()?;
        ensure!(
            self.config.families.contains(&id),
            "地址族未启动，请先在 BGP 配置中使能该地址族"
        );
        Ok(id)
    }
    async fn mutate(
        &self,
        f: impl FnOnce(&mut rusqlite::Connection) -> Result<Value> + Send + 'static,
    ) -> Result<Value> {
        let result = self.db.run(f).await?;
        self.changes.send_replace(());
        Ok(result)
    }
    async fn configure(&mut self, c: PeerConfig, emit: Emit) -> Result<()> {
        encode_message(&Message::Open(c.open.clone()), &Context::default())?;
        if let Some(old) = self.peers.remove(&c.ip) {
            self.inbound.write().unwrap().remove(&c.ip);
            old.close().await;
            self.db.reset_peer(c.ip).await?;
        }
        if !c.open.families.is_empty() {
            let ip = c.ip;
            tracing::info!(
                peer = %ip,
                peer_as = c.peer_as,
                local_as = c.local_as,
                advertised_as = c.open.asn,
                active = c.port.is_some(),
                retry_seconds = c.retry,
                "BGP 邻居配置生效"
            );
            let peer = Peer::spawn(
                c,
                &self.inbound,
                self.db.clone(),
                self.changes.subscribe(),
                emit,
            );
            self.peers.insert(ip, peer);
        } else {
            tracing::info!(peer = %c.ip, "BGP 邻居已删除");
        }
        Ok(())
    }
    fn peer_info(&self) -> Value {
        let mut result = json!({});
        for id in &self.config.families {
            result[id.to_string()] = json!([]);
        }
        for peer in self.peers.values() {
            for row in peer.info.borrow().iter() {
                let key = row["addressFamily"].to_string();
                if let Some(items) = result[key].as_array_mut() {
                    items.push(row.clone());
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod ci_bgp;
