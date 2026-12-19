//! BGP simulator service. One runtime owns the listeners and neighbor tasks,
//! independently of the number of attached clients and monitor windows.
mod config;
mod link_state;
mod mrt;
mod outbound;
mod rib;
mod route;
mod rules;
mod session;
mod special;

use anyhow::{ensure, Context as _, Result};
use config::{config_key, family, num_or, number, route_family, string, Config, PeerConfig};
use netnexus_bgp_codec::{encode_message, Context, Message};
use netnexus_storage::Store;
use rib::Rib;
use serde_json::{json, Map, Value};
use session::{Inbound, Peer};
use std::{
    collections::BTreeMap,
    fs,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::{
    net::TcpListener,
    sync::{watch, Mutex},
    task::JoinHandle,
};

type Emit = Arc<dyn Fn(&str, Value) + Send + Sync>;

#[derive(Clone)]
pub struct Bgp(Arc<Mutex<Service>>);

struct Service {
    store: Store,
    settings: Map<String, Value>,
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

impl Bgp {
    pub fn new(directory: &Path, emit: Emit) -> Result<Self> {
        let directory = directory.join("bgp");
        let store = Store::open(directory.clone())?;
        let settings = store.load()?;
        Ok(Self(Arc::new(Mutex::new(Service {
            store,
            settings,
            file: directory.join("routes.sqlite"),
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
    pub async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value> {
        let mut service = self.0.lock().await;
        service.call(method, args).await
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
    sock.listen(128)?;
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
        if let Some(ip) = value["listenIp"].as_str() {
            bound.push(bind(SocketAddr::new(ip.parse()?, config.port))?);
        } else {
            bound.push(bind(([0, 0, 0, 0], config.port).into()).context("BGP IPv4 监听失败")?);
            match bind(([0u16; 8], config.port).into()) {
                Ok(sock) => bound.push(sock),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::Unsupported | std::io::ErrorKind::AddrNotAvailable
                    ) || matches!(e.raw_os_error(), Some(97 | 47 | 10047)) =>
                {
                    tracing::debug!("未启用 IPv6: {e}")
                }
                Err(e) => return Err(e).context("BGP IPv6 监听失败"),
            }
        }
        let db = Rib::open(&self.file)?;
        let inbound = Inbound::default();
        let listeners = bound
            .into_iter()
            .map(|s| session::listen(s, inbound.clone()))
            .collect();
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
            (self.emit)("bgp:runtimeChanged", self.status());
        }
    }

    fn save(&mut self, key: &str, value: &Value) -> Result<Value> {
        ensure!(value.is_object(), "配置必须为对象");
        if key == "BgpConfig" {
            Config::parse(value)?;
        }
        let mut next = self.settings.clone();
        let mut config = value.clone();
        if config.get("routeWorkspace").is_none() {
            if let Some(workspace) = next.get(key).and_then(|v| v.get("routeWorkspace")) {
                config["routeWorkspace"] = workspace.clone();
            }
        }
        next.insert(key.to_string(), config);
        self.store.save(&next)?;
        self.settings = next;
        Ok(Value::Null)
    }

    fn database(&self, delete: bool) -> Result<Value> {
        let running = self.runtime.is_some();
        let mut total = 0;
        let mut artifacts = vec![];
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let path = self.file.with_file_name(format!("routes.sqlite{suffix}"));
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            ensure!(meta.is_file(), "拒绝访问非普通 BGP 数据库文件");
            total += meta.len();
            artifacts.push(path);
        }
        let mut result = json!({
            "dbPath": "bgp/routes.sqlite",
            "exists": !artifacts.is_empty(),
            "running": running,
            "starting": false,
            "stopping": false,
            "deleting": false,
            "exporting": false,
            "busy": running,
            "totalSize": total,
            "fileCount": artifacts.len(),
            "canDelete": !running && !artifacts.is_empty()
        });
        if delete {
            ensure!(!running, "删除数据库前请先停止 BGP");
            for p in &artifacts {
                fs::remove_file(p)?;
            }
            result = self.database(false)?;
            result["deleted"] = json!(!artifacts.is_empty());
            result["deletedFileCount"] = json!(artifacts.len());
            result["reclaimedBytes"] = json!(total);
        }
        Ok(result)
    }

    async fn call(&mut self, method: &str, args: Vec<Value>) -> Result<Value> {
        let arg = args.first().unwrap_or(&Value::Null);
        if let Some(key) = method.strip_prefix("save").filter(|k| config_key(k)) {
            return self.save(key, arg);
        }
        if let Some(key) = method.strip_prefix("load").filter(|k| config_key(k)) {
            return Ok(self.settings.get(key).cloned().unwrap_or_default());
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
                            rib::detail(conn, f, args.get(1).context("缺少查询路由")?)
                        }
                    })
                    .await;
            }
            "getPeerInfo" => {
                return Ok(self.runtime.as_ref().map_or(json!({}), Runtime::peer_info))
            }
            "getRouteDatabaseInfo" | "deleteRouteDatabase" => {
                return self.database(method.starts_with("delete"))
            }
            "getDefaultMrtFiles" => return Ok(mrt::samples()),
            "exportMrt" => {
                let f = number(&arg["addressFamily"])?.try_into()?;
                let c = arg.clone();
                let (db, cfg) = if let Some(rt) = &self.runtime {
                    (rt.db.clone(), rt.config.clone())
                } else {
                    (
                        Rib::open(&self.file)?,
                        Config::parse(self.settings.get("BgpConfig").context("请先配置 BGP")?)?,
                    )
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
                ensure!(num_or(&arg["vrfIndex"], 0)? == 0, "不支持的 VRF");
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
                return rt
                    .mutate(move |db| rib::clear(db, f, args.get(1).unwrap_or(&Value::Null)))
                    .await;
            }
            "withdrawRouteGroup" => {
                return rt
                    .mutate(move |db| rib::withdraw(db, args.first().context("缺少路由组")?))
                    .await
            }
            "importRouteViewsData" => {
                let f = rt.enabled(args.get(2).context("缺少导入地址族")?)?;
                return rt
                    .mutate(move |db| mrt::import(db, &args[0], &args[1], f))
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
                    f == default || (default == 1 && f == 12),
                    "路由地址族与操作不匹配"
                );
                ensure!(arg.is_object(), "路由配置必须为对象");
                if delete {
                    ensure!(
                        string(&arg["peerIp"]).is_empty() && arg["source"] != "received",
                        "不能从本地路由组删除邻居通告的路由"
                    );
                }
                let mut config = arg.clone();
                if matches!(f, 21 | 22) {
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
                let stats = rt
                    .mutate(move |db| {
                        if delete && config["routes"].is_null() && num_or(&config["count"], 1)? == 1
                        {
                            return rib::delete_one(db, f, &config);
                        }
                        let routes = route::generate(f, &config)?;
                        rib::mutate(db, f, &config, routes, delete)
                    })
                    .await?;
                if !delete {
                    let name = match f {
                        1 => "Ipv4UNC",
                        2 => "Ipv6UNC",
                        12 => "Ipv4Label",
                        _ => stem,
                    };
                    self.save(&format!("{name}RouteConfig"), arg)?;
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
            let peer = Peer::spawn(
                c,
                &self.inbound,
                self.db.clone(),
                self.changes.subscribe(),
                emit,
            );
            self.peers.insert(ip, peer);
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
