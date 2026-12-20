//! Password-only SSH subsystem. Each connection can carry several channels.
use super::{framing::Framer, log, Device, Options};
use anyhow::{Context, Result};
use russh::{
    keys::{decode_secret_key, HashAlg},
    server::{self, Auth, ChannelOpenHandle, Msg, Server, Session},
    Channel, ChannelId, MethodKind, MethodSet,
};
use serde_json::json;
use std::{
    collections::HashMap,
    io::{self, BufRead, IsTerminal},
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, sync::mpsc, time};

const OUTBOUND_CAPACITY: usize = 128;
const TICK: Duration = Duration::from_millis(10);
// Public test fixture. Never used for an application SSH identity.
const FIXTURE: &str = include_str!("../../../../../scripts/fixtures/netconfMockHostKey.pem");

#[derive(Clone)]
struct Host {
    opt: Arc<Options>,
    state: Arc<Mutex<Device>>,
}
struct Client {
    host: Host,
    channels: HashMap<ChannelId, (u32, Framer)>,
}
impl Server for Host {
    type Handler = Client;
    fn new_client(&mut self, addr: Option<SocketAddr>) -> Client {
        if let Some(addr) = addr {
            log(
                self.opt.quiet,
                "ssh-connection",
                json!({"remoteAddress":addr.ip(),"remotePort":addr.port()}),
            );
        }
        Client {
            host: self.clone(),
            channels: HashMap::new(),
        }
    }
    fn handle_session_error(&mut self, err: russh::Error) {
        log(
            self.opt.quiet,
            "ssh-error",
            json!({"message":err.to_string()}),
        );
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if let Ok(mut state) = self.host.state.lock() {
            for (id, _) in self.channels.values() {
                state.close(*id);
            }
        }
    }
}
impl server::Handler for Client {
    type Error = russh::Error;
    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let opt = &self.host.opt;
        let accepted =
            opt.username == user && bool::from(opt.password.as_bytes().ct_eq(password.as_bytes()));
        log(
            opt.quiet,
            if accepted {
                "auth-success"
            } else {
                "auth-reject"
            },
            json!({"username":user,"method":"password"}),
        );
        Ok(if accepted {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }
    async fn channel_open_session(
        &mut self,
        _: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }
    async fn shell_request(
        &mut self,
        id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(id)
    }
    async fn exec_request(
        &mut self,
        id: ChannelId,
        _: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(id)
    }
    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name != "netconf" || self.channels.contains_key(&id) {
            return session.channel_failure(id);
        }
        session.channel_success(id)?;
        let handle = session.handle();
        let (sender, mut rx) = mpsc::channel(OUTBOUND_CAPACITY);
        let sid = self.host.state.lock().unwrap().connect(sender);
        self.channels.insert(id, (sid, Framer::default()));
        tokio::spawn(async move {
            while let Some(packet) = rx.recv().await {
                if handle.data(id, packet).await.is_err() {
                    break;
                }
            }
            let _ = handle.eof(id).await;
            let _ = handle.close(id).await;
        });
        Ok(())
    }
    async fn data(
        &mut self,
        id: ChannelId,
        bytes: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some((sid, framer)) = self.channels.get_mut(&id) else {
            return session.close(id);
        };
        let sid = *sid;
        framer.push(bytes);
        let mut state = self.host.state.lock().unwrap();
        let result = (|| -> Result<()> {
            while let Some(peer) = state.peers.get(&sid) {
                let Some(message) = framer.next()? else { break };
                if peer.version.is_none() {
                    state.hello(sid, framer.negotiate(&message)?);
                } else {
                    state.rpc(sid, &message);
                }
            }
            Ok(())
        })();
        if let Err(err) = result {
            log(
                self.host.opt.quiet,
                "protocol-error",
                json!({"sessionId":sid.to_string(),"message":err.to_string()}),
            );
            state.close(sid);
        }
        Ok(())
    }
    async fn channel_close(&mut self, id: ChannelId, _: &mut Session) -> Result<(), Self::Error> {
        if let Some((sid, _)) = self.channels.remove(&id) {
            self.host.state.lock().unwrap().close(sid);
        }
        Ok(())
    }
    async fn channel_eof(
        &mut self,
        id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channel_close(id, session).await
    }
}

fn console() -> mpsc::Receiver<String> {
    let (sender, rx) = mpsc::channel(16);
    if io::stdin().is_terminal() {
        std::thread::spawn(move || {
            for line in io::stdin().lock().lines().map_while(Result::ok) {
                if sender.blocking_send(line).is_err() {
                    break;
                }
            }
        });
    }
    rx
}

async fn stop() -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result=tokio::signal::ctrl_c()=>result,
            _=term.recv()=>Ok(())
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

pub(super) async fn serve(mut opt: Options) -> Result<()> {
    let secret = if opt.host_key.is_empty() {
        FIXTURE.to_string()
    } else {
        std::fs::read_to_string(&opt.host_key)
            .with_context(|| format!("Cannot open {}", opt.host_key))?
    };
    let key = decode_secret_key(&secret, None)?;
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
    let config = server::Config {
        methods: MethodSet::from(&[MethodKind::Password][..]),
        keys: vec![key],
        inactivity_timeout: None,
        auth_rejection_time_initial: Some(Duration::ZERO),
        ..Default::default()
    };
    let socket = TcpListener::bind((opt.host.as_str(), opt.port)).await?;
    opt.port = socket.local_addr()?.port();
    let state = Arc::new(Mutex::new(Device::new(&opt, &fingerprint)));
    println!("\nCreate a normal NETCONF Profile in NetNexus with:\n  Name:     Local NETCONF Mock\n  Host:     {}\n  Port:     {}\n  Username: {}\n  Password: {}\n  Host Key: {} (or leave empty on first connection)\n\nThen use: Test connection -> Save -> Connect -> Read device list.",opt.host,opt.port,opt.username,opt.password,fingerprint);
    let mut host = Host {
        state: state.clone(),
        opt: Arc::new(opt),
    };
    let server = host.run_on_socket(Arc::new(config), &socket);
    let shutdown = server.handle();
    let mut timer = time::interval(TICK);
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut lines = console();
    let signal = stop();
    tokio::pin!(server, signal);
    loop {
        tokio::select! {
            result=&mut server=>return Ok(result?),
            result=&mut signal=>{result?;break;},
            Some(line)=lines.recv()=>{
                match state.lock().unwrap().command(&line) {
                    Ok(true)=>{},
                    Ok(false)=>break,
                    Err(err)=>eprintln!("{err}"),
                }
            },
            _=timer.tick()=>state.lock().unwrap().tick()
        }
    }
    shutdown.shutdown("NETCONF mock stopped".into());
    let _ = time::timeout(Duration::from_secs(2), server).await;
    Ok(())
}
