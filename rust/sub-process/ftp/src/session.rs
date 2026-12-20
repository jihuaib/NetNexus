use crate::{
    data::{Endpoint, Transfer, IDLE_TIMEOUT},
    replies::{self, FILE_STATUS, PATHNAME},
    Server,
};
use chrono::Local;
use serde_json::json;
use std::{io, net::SocketAddr, sync::Arc};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};
use zeroize::Zeroizing;

const MAX_LINE: u64 = 8192;
const MAX_PATH_BYTES: usize = 4096;

#[derive(PartialEq)]
enum Login {
    Anonymous,
    AwaitPassword,
    Authenticated,
}

struct Session {
    server: Arc<Server>,
    local: SocketAddr,
    peer: SocketAddr,
    connected: String,
    login: Login,
    cwd: String,
    endpoint: Option<Endpoint>,
    queued: Zeroizing<Vec<u8>>,
}

pub(super) async fn serve(stream: TcpStream, peer: SocketAddr, server: Arc<Server>) {
    let Ok(local) = stream.local_addr() else {
        return;
    };
    let mut session = Session {
        server,
        local,
        peer,
        connected: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        login: Login::Anonymous,
        cwd: "/".into(),
        endpoint: None,
        queued: Zeroizing::new(Vec::new()),
    };
    session.notify("add");
    let _ = session.control(BufReader::new(stream)).await;
}

impl Drop for Session {
    fn drop(&mut self) {
        self.notify("remove");
    }
}

impl Session {
    fn set_login(&mut self, login: Login) {
        self.endpoint = None;
        if self.login != login {
            self.login = login;
            self.notify("update");
        }
    }

    fn notify(&self, operation: &str) {
        let authenticated = self.login == Login::Authenticated;
        let data = json!({
            "localIp": self.local.ip(), "localPort": self.local.port(),
            "remoteIp": self.peer.ip(), "remotePort": self.peer.port(),
            "username": if self.login == Login::Anonymous { "匿名" } else { self.server.username.as_str() },
            "authenticated": authenticated,
            "status": if authenticated { "已登录" } else { "已连接" },
            "connectedTime": self.connected
        });
        let mut clients = self.server.clients.lock().unwrap();
        let key = (self.local, self.peer);
        if operation == "remove" {
            clients.remove(&key);
        } else {
            clients.insert(key, data.clone());
        }
        let _ = self.server.events.send(json!({
            "type":crate::event::CLIENT_EVENT, "opType":operation, "data":data
        }));
    }

    async fn control(&mut self, mut reader: BufReader<TcpStream>) -> io::Result<()> {
        reply(reader.get_mut(), replies::WELCOME).await?;
        loop {
            // Frame before UTF-8 decoding; commands can be split across TCP reads.
            let mut bytes = Zeroizing::new(Vec::new());
            let mut queued = self.queued.as_slice();
            let mut limited = (&mut queued).chain(&mut reader).take(MAX_LINE);
            let count = timeout(IDLE_TIMEOUT, limited.read_until(b'\n', &mut bytes)).await??;
            let consumed = self.queued.len() - queued.len();
            self.queued.drain(..consumed);
            if count == 0 {
                return Ok(());
            }
            let control = reader.get_mut();
            if bytes.pop() != Some(b'\n') {
                return reply(control, replies::LINE_TOO_LONG).await;
            }
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
            let Ok(line) = std::str::from_utf8(&bytes) else {
                reply(control, replies::EXPECTED_UTF8).await?;
                continue;
            };
            if line.contains(['\r', '\0']) {
                reply(control, replies::INVALID_COMMAND).await?;
                continue;
            }
            let (command, arg) = line.split_once(' ').unwrap_or((line, ""));
            let command = command.to_ascii_uppercase();
            if command == "QUIT" {
                return reply(control, replies::GOODBYE).await;
            }
            let response = self.handle(&mut reader, &command, arg).await?;
            reply(reader.get_mut(), &response).await?;
        }
    }

    async fn handle(
        &mut self,
        control: &mut BufReader<TcpStream>,
        cmd: &str,
        arg: &str,
    ) -> io::Result<String> {
        let response = match cmd {
            "USER" => {
                if self.server.username == arg {
                    self.set_login(Login::AwaitPassword);
                    replies::PASSWORD_REQUIRED
                } else {
                    self.set_login(Login::Anonymous);
                    replies::AUTH_FAILED
                }
            }
            "PASS" => {
                if self.login == Login::Anonymous {
                    replies::AUTH_FAILED
                } else if bool::from(self.server.password.as_bytes().ct_eq(arg.as_bytes())) {
                    self.cwd = "/".into();
                    self.set_login(Login::Authenticated);
                    replies::LOGGED_IN
                } else {
                    self.set_login(Login::AwaitPassword);
                    replies::AUTH_FAILED
                }
            }
            "SYST" => replies::SYSTEM_TYPE,
            "NOOP" => replies::NOOP,
            "FEAT" => replies::FEATURES,
            "OPTS"
                if arg
                    .split_whitespace()
                    .next()
                    .is_some_and(|opt| opt.eq_ignore_ascii_case("UTF8")) =>
            {
                replies::UTF8_ENABLED
            }
            "OPTS" => replies::INVALID_OPTION,
            "AUTH" => replies::NOT_IMPLEMENTED,
            _ if self.login != Login::Authenticated => replies::NOT_LOGGED_IN,
            "PWD" => {
                return Ok(format!(
                    "{PATHNAME} \"{}\" is the current directory",
                    escape(&self.cwd)
                ))
            }
            "TYPE" => match arg.to_ascii_uppercase().as_str() {
                "A" | "A N" => replies::ASCII_TYPE,
                "I" => replies::BINARY_TYPE,
                _ => replies::INVALID_TYPE,
            },
            "PASV" | "EPSV" => {
                self.endpoint = None;
                if cmd == "PASV" && self.local.is_ipv6() {
                    replies::USE_EPSV
                } else if let Ok((endpoint, response)) =
                    Endpoint::passive(self.local, cmd == "EPSV")
                {
                    self.endpoint = Some(endpoint);
                    return Ok(response);
                } else {
                    replies::PASSIVE_FAILED
                }
            }
            "PORT" | "EPRT" => {
                self.endpoint = Endpoint::active(self.peer, arg, cmd == "EPRT");
                if self.endpoint.is_some() {
                    replies::PORT_ACCEPTED
                } else {
                    replies::INVALID_ENDPOINT
                }
            }
            "CWD" | "CDUP" | "MKD" | "RMD" | "DELE" | "SIZE" | "LIST" | "NLST" | "STOR"
            | "RETR" => {
                return self.file_command(control, cmd, arg).await;
            }
            _ => replies::NOT_IMPLEMENTED,
        };
        Ok(response.into())
    }

    async fn file_command(
        &mut self,
        control: &mut BufReader<TcpStream>,
        cmd: &str,
        arg: &str,
    ) -> io::Result<String> {
        let endpoint = self
            .endpoint
            .take_if(|_| matches!(cmd, "STOR" | "RETR" | "LIST" | "NLST"));
        let path = match cmd {
            "CDUP" => "..",
            "LIST" | "NLST" if arg.starts_with('-') => {
                arg.split_once(' ').map_or("", |(_, path)| path)
            }
            "LIST" | "NLST" => arg,
            _ if arg.is_empty() => return Ok(replies::MISSING_PATH.into()),
            _ => arg,
        };
        let Some(path) = normalize(&self.cwd, path) else {
            return Ok(replies::INVALID_PATH.into());
        };
        let root = &self.server.root;
        let response = match cmd {
            "CWD" | "CDUP" => {
                if root.is_dir(&path).await.unwrap_or(false) {
                    self.cwd = path;
                    replies::DIRECTORY_CHANGED
                } else {
                    replies::DIRECTORY_UNAVAILABLE
                }
            }
            "MKD" if root.create_dir(&path).await.is_ok() => {
                return Ok(format!("{PATHNAME} \"{}\" created", escape(&path)))
            }
            "RMD" if root.remove_dir(&path).await.is_ok() => replies::DIRECTORY_REMOVED,
            "DELE" if root.remove_file(&path).await.is_ok() => replies::FILE_DELETED,
            "SIZE" => {
                if let Ok(file) = root.read(&path).await {
                    if let Ok(meta) = file.metadata().await {
                        return Ok(format!("{FILE_STATUS} {}", meta.len()));
                    }
                }
                replies::FILE_UNAVAILABLE
            }
            "STOR" | "RETR" | "LIST" | "NLST" => {
                let Some(endpoint) = endpoint else {
                    return Ok(replies::NEED_DATA_ENDPOINT.into());
                };
                let Ok(transfer) = Transfer::prepare(root, cmd, &path).await else {
                    return Ok(replies::PATH_UNAVAILABLE.into());
                };
                reply(control.get_mut(), replies::OPENING_DATA).await?;
                tokio::select! {
                    result = endpoint.run(self.peer, transfer) => result,
                    _ = disconnected(control, &mut self.queued) => return Err(io::ErrorKind::ConnectionAborted.into()),
                }
            }
            _ => replies::OPERATION_FAILED,
        };
        Ok(response.into())
    }
}

// A queued command can hide EOF from peek. Retain it in wire order and
// continue watching for disconnects, with at most one line's read-ahead.
async fn disconnected(stream: &mut BufReader<TcpStream>, queued: &mut Vec<u8>) {
    while queued.len() < MAX_LINE as usize {
        let Ok(bytes) = stream.fill_buf().await else {
            return;
        };
        if bytes.is_empty() {
            return;
        }
        let used = bytes.len().min(MAX_LINE as usize - queued.len());
        queued.extend_from_slice(&bytes[..used]);
        stream.consume(used);
    }
    std::future::pending::<()>().await;
}

async fn reply(stream: &mut TcpStream, response: &str) -> io::Result<()> {
    timeout(
        IDLE_TIMEOUT,
        stream.write_all(format!("{response}\r\n").as_bytes()),
    )
    .await?
}

fn escape(path: &str) -> String {
    path.replace('"', "\"\"")
}

// Resolve FTP's virtual working directory, never the server's working directory.
fn normalize(cwd: &str, path: &str) -> Option<String> {
    let base = if path.starts_with('/') { "" } else { cwd };
    let mut components = vec![];
    for part in base.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." if path == ".." && cwd == "/" => {}
            ".." => {
                components.pop()?;
            }
            _ => components.push(part),
        }
    }
    let path = format!("/{}", components.join("/"));
    (path.len() <= MAX_PATH_BYTES).then_some(path)
}
