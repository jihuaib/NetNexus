use crate::{
    data::{Endpoint, Transfer, IDLE_TIMEOUT},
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
const CLIENT_EVENT: u8 = 1;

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
            "type":CLIENT_EVENT, "opType":operation, "data":data
        }));
    }

    async fn control(&mut self, mut reader: BufReader<TcpStream>) -> io::Result<()> {
        reply(reader.get_mut(), "220 Welcome to the NetNexus FTP server").await?;
        loop {
            // Frame before UTF-8 decoding; commands can be split across TCP reads.
            let mut bytes = Zeroizing::new(Vec::new());
            let mut limited = (&mut reader).take(MAX_LINE);
            let count = timeout(IDLE_TIMEOUT, limited.read_until(b'\n', &mut bytes)).await??;
            if count == 0 {
                return Ok(());
            }
            let control = reader.get_mut();
            if bytes.pop() != Some(b'\n') {
                return reply(control, "500 Invalid or too long command").await;
            }
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
            let Ok(line) = std::str::from_utf8(&bytes) else {
                reply(control, "501 Expected UTF-8").await?;
                continue;
            };
            if line.contains(['\r', '\0']) {
                reply(control, "501 Invalid command").await?;
                continue;
            }
            let (command, arg) = line.split_once(' ').unwrap_or((line, ""));
            let command = command.to_ascii_uppercase();
            if command == "QUIT" {
                return reply(control, "221 Goodbye").await;
            }
            let response = self.handle(control, &command, arg).await?;
            reply(control, &response).await?;
        }
    }

    async fn handle(
        &mut self,
        control: &mut TcpStream,
        cmd: &str,
        arg: &str,
    ) -> io::Result<String> {
        let response = match cmd {
            "USER" => {
                if self.server.username == arg {
                    self.set_login(Login::AwaitPassword);
                    "331 Username OK, password required"
                } else {
                    self.set_login(Login::Anonymous);
                    "530 Authentication failed"
                }
            }
            "PASS" => {
                if self.login == Login::Anonymous {
                    "530 Authentication failed"
                } else if bool::from(self.server.password.as_bytes().ct_eq(arg.as_bytes())) {
                    self.cwd = "/".into();
                    self.set_login(Login::Authenticated);
                    "230 User logged in, proceed"
                } else {
                    self.set_login(Login::AwaitPassword);
                    "530 Authentication failed"
                }
            }
            "SYST" => "215 UNIX Type: L8",
            "NOOP" => "200 NOOP command successful",
            "FEAT" => {
                "211-Features:\r\n UTF8\r\n SIZE\r\n PASV\r\n EPSV\r\n EPRT\r\n TYPE A;I\r\n211 End"
            }
            "OPTS"
                if arg
                    .split_whitespace()
                    .next()
                    .is_some_and(|opt| opt.eq_ignore_ascii_case("UTF8")) =>
            {
                "200 UTF8 set to ON"
            }
            "OPTS" => "501 Option not supported",
            "AUTH" => "502 Command not implemented",
            _ if self.login != Login::Authenticated => "530 Not logged in",
            "PWD" => {
                return Ok(format!(
                    "257 \"{}\" is the current directory",
                    escape(&self.cwd)
                ))
            }
            "TYPE" => match arg.to_ascii_uppercase().as_str() {
                "A" | "A N" => "200 Type set to ASCII",
                "I" => "200 Type set to binary",
                _ => "504 Type not implemented",
            },
            "PASV" | "EPSV" => {
                self.endpoint = None;
                if cmd == "PASV" && self.local.is_ipv6() {
                    "522 Use EPSV with IPv6"
                } else if let Ok((endpoint, response)) =
                    Endpoint::passive(self.local, cmd == "EPSV")
                {
                    self.endpoint = Some(endpoint);
                    return Ok(response);
                } else {
                    "425 Cannot open passive connection"
                }
            }
            "PORT" | "EPRT" => {
                self.endpoint = Endpoint::active(self.peer, arg, cmd == "EPRT");
                if self.endpoint.is_some() {
                    "200 Data port accepted"
                } else {
                    "501 Invalid data endpoint"
                }
            }
            "CWD" | "CDUP" | "MKD" | "RMD" | "DELE" | "SIZE" | "LIST" | "NLST" | "STOR"
            | "RETR" => {
                return self.file_command(control, cmd, arg).await;
            }
            _ => "502 Command not implemented",
        };
        Ok(response.into())
    }

    async fn file_command(
        &mut self,
        control: &mut TcpStream,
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
            _ if arg.is_empty() => return Ok("501 Missing path".into()),
            _ => arg,
        };
        let Some(path) = normalize(&self.cwd, path) else {
            return Ok("550 Invalid path".into());
        };
        let root = &self.server.root;
        let response = match cmd {
            "CWD" | "CDUP" => {
                if root.is_dir(&path).await.unwrap_or(false) {
                    self.cwd = path;
                    "250 Directory changed"
                } else {
                    "550 Directory not accessible"
                }
            }
            "MKD" if root.create_dir(&path).await.is_ok() => {
                return Ok(format!("257 \"{}\" created", escape(&path)))
            }
            "RMD" if root.remove_dir(&path).await.is_ok() => "250 Directory removed",
            "DELE" if root.remove_file(&path).await.is_ok() => "250 File deleted",
            "SIZE" => {
                if let Ok(file) = root.read(&path).await {
                    if let Ok(meta) = file.metadata().await {
                        return Ok(format!("213 {}", meta.len()));
                    }
                }
                "550 File not accessible"
            }
            "STOR" | "RETR" | "LIST" | "NLST" => {
                let Some(endpoint) = endpoint else {
                    return Ok("425 Use PORT or PASV first".into());
                };
                let Ok(transfer) = Transfer::prepare(root, cmd, &path).await else {
                    return Ok("550 Path not accessible".into());
                };
                reply(control, "150 Opening data connection").await?;
                tokio::select! {
                    result = endpoint.run(self.peer, transfer) => result,
                    _ = disconnected(control) => return Err(io::ErrorKind::ConnectionAborted.into()),
                }
            }
            _ => "550 Operation failed",
        };
        Ok(response.into())
    }
}

// Do not consume a pipelined command while waiting for the data channel.
async fn disconnected(stream: &TcpStream) {
    if matches!(stream.peek(&mut [0]).await, Ok(n) if n > 0) {
        std::future::pending::<()>().await;
    }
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
    (path.len() <= 4096).then_some(path)
}
