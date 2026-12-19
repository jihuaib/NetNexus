use crate::{
    command::{Options, Write},
    Events,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{lookup_host, TcpStream, UdpSocket},
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
pub enum Protocol {
    Tcp,
    Udp,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    id: String,
    host: String,
    port: u16,
    timeout: u64,
    requested_local_port: u16,
    local_address: Option<String>,
    local_port: Option<u16>,
    remote_address: Option<String>,
    remote_port: Option<u16>,
    state: &'static str,
    message: String,
    last_error: Option<String>,
    bytes_sent: u64,
    bytes_received: u64,
    seq: u64,
}

struct Socket {
    protocol: Protocol,
    events: Events,
    cursor: Arc<AtomicU64>,
    status: Mutex<Status>,
}

impl Socket {
    fn change(&self, state: &'static str, message: &str, address: Option<SocketAddr>) {
        let mut status = self.status.lock().unwrap();
        status.state = state;
        status.message = message.into();
        if state == "error" {
            // A reconnect may only see the final closed snapshot.
            status.last_error = Some(message.into());
        }
        status.seq = self.cursor.fetch_add(1, Ordering::Relaxed) + 1;
        let event = match self.protocol {
            Protocol::Tcp => {
                if let Some(addr) = address {
                    status.remote_address = Some(addr.ip().to_string());
                    status.remote_port = Some(addr.port());
                }
                "tools:tcpStateChange"
            }
            Protocol::Udp => {
                if let Some(addr) = address {
                    status.local_address = Some(addr.ip().to_string());
                    status.local_port = Some(addr.port());
                }
                "tools:udpStateChange"
            }
        };
        self.events
            .send(json!({"type":event,"seq":status.seq,"data":*status}));
    }

    fn received(&self, bytes: &[u8], source: Option<SocketAddr>) {
        let mut status = self.status.lock().unwrap();
        status.bytes_received += bytes.len() as u64;
        status.seq = self.cursor.fetch_add(1, Ordering::Relaxed) + 1;
        if !self.events.subscribed() {
            return;
        }
        let mut data = json!({
            "id": status.id,
            "dataHex": hex::encode(bytes),
            "dataText": String::from_utf8_lossy(bytes),
            "length": bytes.len(),
            "totalReceived": status.bytes_received,
        });
        let event = if let Some(addr) = source {
            data["sourceAddress"] = json!(addr.ip().to_string());
            data["sourcePort"] = json!(addr.port());
            "tools:udpData"
        } else {
            "tools:tcpData"
        };
        self.events
            .send(json!({"type":event,"seq":status.seq,"data":data}));
    }

    fn sent(&self, length: usize) -> Value {
        let mut status = self.status.lock().unwrap();
        status.bytes_sent += length as u64;
        status.seq = self.cursor.fetch_add(1, Ordering::Relaxed) + 1;
        json!({"id":status.id,"length":length,"bytesSent":status.bytes_sent})
    }

    async fn tcp(&self, options: Options, rx: &mut mpsc::Receiver<Write>) -> io::Result<()> {
        let deadline = Duration::from_millis(self.status.lock().unwrap().timeout);
        let mut stream = timeout(
            deadline,
            TcpStream::connect((options.host.as_str(), options.port)),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "连接超时"))??;
        stream.set_nodelay(true)?;
        self.change("connected", "已连接", Some(stream.peer_addr()?));
        let (mut reader, mut writer) = stream.split();
        let receive = async {
            let mut buf = vec![0; 16384];
            loop {
                let len = reader.read(&mut buf).await?;
                if len == 0 {
                    return Ok(());
                }
                self.received(&buf[..len], None);
            }
        };
        let send = async {
            while let Some(write) = rx.recv().await {
                let result = timeout(WRITE_TIMEOUT, writer.write_all(&write.bytes))
                    .await
                    .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "发送超时")));
                if let Err(error) = result {
                    let _ = write.reply.send(Err(error.to_string()));
                    return Err(error);
                }
                let _ = write.reply.send(Ok(self.sent(write.bytes.len())));
            }
            Ok(())
        };
        tokio::select! {
            result = receive => result,
            result = send => result,
        }
    }

    async fn udp(&self, options: Options, rx: &mut mpsc::Receiver<Write>) -> io::Result<()> {
        let v6 = options.host.contains(':');
        let bind = if v6 { "::" } else { "0.0.0.0" };
        let socket = UdpSocket::bind((bind, options.local_port.unwrap_or(0))).await?;
        self.change("listening", "已就绪", Some(socket.local_addr()?));
        let receive = async {
            let mut buf = vec![0; 65536];
            loop {
                let (len, source) = socket.recv_from(&mut buf).await?;
                self.received(&buf[..len], Some(source));
            }
        };
        let send = async {
            while let Some(write) = rx.recv().await {
                let destination = (
                    write.host.as_deref().unwrap_or(&options.host),
                    write.port.unwrap_or(options.port),
                );
                let datagram = async {
                    let addr = lookup_host(destination)
                        .await?
                        .find(|addr| addr.is_ipv6() == v6)
                        .ok_or_else(|| {
                            io::Error::new(io::ErrorKind::InvalidInput, "目标地址族不匹配")
                        })?;
                    socket.send_to(&write.bytes, addr).await
                };
                let result = match timeout(WRITE_TIMEOUT, datagram).await {
                    Ok(Ok(length)) => Ok(self.sent(length)),
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(_) => Err("发送超时".into()),
                };
                let _ = write.reply.send(result);
            }
            Ok(())
        };
        tokio::select! {
            result = receive => result,
            result = send => result,
        }
    }
}

pub struct Connection {
    socket: Arc<Socket>,
    pub writer: mpsc::Sender<Write>,
    pub task: JoinHandle<()>,
    stop: Option<oneshot::Sender<()>>,
}

impl Connection {
    pub fn open(
        protocol: Protocol,
        options: Options,
        events: Events,
        cursor: Arc<AtomicU64>,
    ) -> (Self, Value) {
        let (name, state, message) = match protocol {
            Protocol::Tcp => ("tcp", "connecting", "正在连接"),
            Protocol::Udp => ("udp", "opening", "正在打开"),
        };
        let seq = cursor.fetch_add(1, Ordering::Relaxed) + 1;
        let socket = Arc::new(Socket {
            protocol,
            events,
            cursor,
            status: Mutex::new(Status {
                id: format!("{name}-{seq}"),
                host: options.host.clone(),
                port: options.port,
                timeout: options.timeout.filter(|t| *t > 0).unwrap_or(10000),
                requested_local_port: options.local_port.unwrap_or(0),
                local_address: None,
                local_port: None,
                remote_address: None,
                remote_port: None,
                state,
                message: String::new(),
                last_error: None,
                bytes_sent: 0,
                bytes_received: 0,
                seq,
            }),
        });
        socket.change(state, message, None);
        // A local peer may already have failed before the request returns. Always
        // acknowledge the opening state, so later events (including errors) take precedence.
        let initial = json!(*socket.status.lock().unwrap());
        let (writer, mut rx) = mpsc::channel(1);
        let (stop, cancel) = oneshot::channel();
        let worker = socket.clone();
        let task = tokio::spawn(async move {
            let run = async {
                match protocol {
                    Protocol::Tcp => worker.tcp(options, &mut rx).await,
                    Protocol::Udp => worker.udp(options, &mut rx).await,
                }
            };
            let result = tokio::select! {
                _ = cancel => Ok(()),
                result = run => result,
            };
            if let Err(error) = result {
                worker.change("error", &error.to_string(), None);
            }
            worker.change("closed", "连接已关闭", None);
            drop(rx);
        });
        (
            Self {
                socket,
                writer,
                task,
                stop: Some(stop),
            },
            initial,
        )
    }

    pub fn running(&self) -> bool {
        !self.writer.is_closed()
    }

    pub fn matches(&self, id: &str) -> bool {
        self.running() && self.socket.status.lock().unwrap().id == id
    }

    pub fn ready(&self) -> bool {
        self.stop.is_some()
            && matches!(
                self.socket.status.lock().unwrap().state,
                "connected" | "listening"
            )
    }

    pub fn snapshot(&self) -> Value {
        json!(*self.socket.status.lock().unwrap())
    }

    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}
