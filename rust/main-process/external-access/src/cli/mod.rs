//! Loopback Telnet CLI. Each accepted connection owns its editor, paging
//! cursor and BMP IDs. Only the line directory and history span connections.
mod editor;
mod handlers;
mod tree;

use crate::{Settings, HOST};
use editor::{Action, Editor};
use handlers::{table, BmpSession};
use netnexus_core::BmpReader;
use std::{
    collections::{BTreeMap, VecDeque},
    fmt::Write,
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::JoinSet,
    time::timeout,
};
use tree::{Command, Tree};

const BANNER: &[u8] = b"\xff\xfb\x01\xff\xfb\x03\r\nWelcome to NetNexus CLI\r\nType '?' for available commands\r\n\r\n";

pub(crate) fn validate() -> anyhow::Result<()> {
    tree::commands().map(|_| ())
}

fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

struct Client {
    peer: String,
    view: &'static str,
    connected: String,
    busy: bool,
}

struct History {
    id: u64,
    peer: String,
    time: String,
    command: Arc<str>,
}

#[derive(Default)]
struct Directory {
    clients: BTreeMap<u64, Client>,
    history: VecDeque<History>,
}

impl Directory {
    fn clients(&self) -> String {
        let rows = self
            .clients
            .iter()
            .map(|(id, c)| {
                vec![
                    id.to_string(),
                    c.peer.clone(),
                    c.view.into(),
                    c.connected.clone(),
                    c.busy.to_string(),
                ]
            })
            .collect();
        table(&["Line", "Peer", "View", "Connected", "Busy"], rows)
    }

    fn history(&self) -> String {
        let rows = self
            .history
            .iter()
            .skip(self.history.len().saturating_sub(50))
            .enumerate()
            .map(|(i, h)| {
                vec![
                    (i + 1).to_string(),
                    h.id.to_string(),
                    h.peer.clone(),
                    h.time.clone(),
                    h.command.to_string(),
                ]
            })
            .collect();
        table(&["#", "Line", "Peer", "Time", "Command"], rows)
    }

    fn record(&mut self, id: u64, command: Arc<str>) {
        let peer = self.clients[&id].peer.clone();
        self.history.push_back(History {
            id,
            peer,
            time: now(),
            command,
        });
        while self.history.len() > 200
            || self.history.iter().map(|h| h.command.len()).sum::<usize>() > 4 * 1024 * 1024
        {
            self.history.pop_front();
        }
    }
}

struct Server {
    tree: &'static Tree,
    reader: BmpReader,
    settings: watch::Receiver<Settings>,
    sessions: Arc<AtomicUsize>,
    directory: Mutex<Directory>,
}

impl Server {
    fn status(&self) -> String {
        let config = self.settings.borrow();
        let services = [
            ("HTTP API", false, config.port),
            ("Telnet CLI", true, config.cli_port),
        ];
        let rows = services
            .into_iter()
            .map(|(name, enabled, port)| {
                vec![
                    name.into(),
                    enabled.to_string(),
                    format!("{HOST}:{port}"),
                    enabled.to_string(),
                ]
            })
            .collect();
        table(&["Service", "Running", "Listen", "Enabled"], rows)
    }
}

struct Session {
    server: Arc<Server>,
    id: u64,
    view: &'static str,
    editor: Editor,
    bmp: BmpSession,
    paging: bool,
    next: Option<(Command, usize)>,
    output: String,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.server
            .directory
            .lock()
            .unwrap()
            .clients
            .remove(&self.id);
        self.server.sessions.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Session {
    fn open(server: Arc<Server>, id: u64, addr: SocketAddr) -> Self {
        server.directory.lock().unwrap().clients.insert(
            id,
            Client {
                peer: addr.to_string(),
                view: "user",
                connected: now(),
                busy: false,
            },
        );
        server.sessions.fetch_add(1, Ordering::Relaxed);
        Self {
            server,
            id,
            view: "user",
            editor: Editor::default(),
            bmp: BmpSession::default(),
            paging: true,
            next: None,
            output: String::new(),
        }
    }

    fn prompt(&mut self) {
        self.output.push_str(self.server.tree.prompt(self.view));
        self.output.push(' ');
    }

    fn busy(&self, busy: bool) {
        if let Some(client) = self
            .server
            .directory
            .lock()
            .unwrap()
            .clients
            .get_mut(&self.id)
        {
            client.busy = busy;
            client.view = self.view;
        }
    }

    async fn flush(&mut self, stream: &mut TcpStream) -> io::Result<()> {
        if !self.output.is_empty() {
            timeout(
                Duration::from_secs(10),
                stream.write_all(self.output.as_bytes()),
            )
            .await??;
            self.output.clear();
            self.output.shrink_to(8192);
        }
        Ok(())
    }

    async fn execute(&mut self, input: String) -> bool {
        let line = input.trim();
        if line.is_empty() {
            return true;
        }
        let command: Arc<str> = line.into();
        self.editor.remember(command.clone());
        self.server
            .directory
            .lock()
            .unwrap()
            .record(self.id, command);
        if line.starts_with('!') {
            return true;
        }
        let tree = self.server.tree;
        if line.eq_ignore_ascii_case("help") {
            let help = tree
                .suggestions(self.view, "", false, &self.server.reader, &mut self.bmp)
                .await;
            self.output.push_str(&help.text);
            return true;
        }
        let command = match tree.parse_command(self.view, line) {
            Ok(command) => command,
            Err(error) => {
                let _ = write!(self.output, "Error: {error}\r\n");
                return true;
            }
        };
        match command.group {
            "show-cli-command-info" => self
                .output
                .push_str(&table(&["View", "Group", "Command"], tree.rows())),
            "show-cli-history" => self
                .output
                .push_str(&self.server.directory.lock().unwrap().history()),
            "show-cli-client" => self
                .output
                .push_str(&self.server.directory.lock().unwrap().clients()),
            "show-api-status" => self.output.push_str(&self.server.status()),
            "config" => self.view = "config",
            "exit" if self.view == "user" => return false,
            "end" | "exit" => self.view = "user",
            "terminal-length-disable" => {
                self.paging = false;
                self.output.push_str("Terminal length is disabled.\r\n");
            }
            "terminal-length-default" => {
                self.paging = true;
                self.output.push_str("Terminal length is 24.\r\n");
            }
            _ => self.next = Some((command, 1)),
        }
        true
    }

    async fn pages(&mut self, stream: &mut TcpStream) -> io::Result<()> {
        while let Some((command, page)) = self.next.take() {
            let query = self
                .bmp
                .execute(&self.server.reader, command.group, &command.args, page);
            let result = match timeout(Duration::from_secs(30), query).await {
                Ok(Ok(result)) => result,
                Ok(Err(error)) => {
                    let _ = write!(self.output, "Error: {error}\r\n");
                    break;
                }
                Err(_) => {
                    self.output.push_str("Error: BMP query timed out.\r\n");
                    break;
                }
            };
            // Pretty-printed JSON has bare LF internally. Tables already use CRLF.
            for line in result.text.lines() {
                self.output.push_str(line);
                self.output.push_str("\r\n");
            }
            let Some((displayed, total)) = result.more else {
                break;
            };
            self.next = Some((command, page + 1));
            if self.paging {
                let _ = write!(
                    self.output,
                    "--More-- {displayed}/{total} (Space/Enter: next, q: quit)"
                );
                break;
            }
            // Stream unpaged output one query at a time and respect TCP backpressure.
            self.flush(stream).await?;
        }
        Ok(())
    }

    async fn run(&mut self, stream: &mut TcpStream) -> io::Result<()> {
        stream.set_nodelay(true)?;
        stream.write_all(BANNER).await?;
        self.prompt();
        let mut input = [0; 4096];
        let mut keys = VecDeque::new();
        loop {
            self.flush(stream).await?;
            let n = stream.read(&mut input).await?;
            if n == 0 {
                return Ok(());
            }
            keys.extend(&input[..n]);
            while let Some(byte) = keys.pop_front() {
                if self.output.len() >= 16 * 1024 {
                    self.flush(stream).await?;
                }
                let prompt = self.server.tree.prompt(self.view);
                match self
                    .editor
                    .feed(byte, self.next.is_some(), prompt, &mut self.output)
                {
                    Action::None => continue,
                    Action::Close => {
                        self.flush(stream).await?;
                        return Ok(());
                    }
                    Action::Cancel => {
                        self.next = None;
                        self.bmp.cancel_pager();
                    }
                    Action::Assist { tab } => {
                        self.flush(stream).await?;
                        // Lookups can take seconds. Don't overwrite new input with
                        // stale suggestions. Repeated Tabs share a pending lookup.
                        let mut repeats = 0;
                        let changed = async {
                            loop {
                                while tab && keys.front() == Some(&9) {
                                    keys.pop_front();
                                    repeats += 1;
                                }
                                if !keys.is_empty() {
                                    return Ok::<_, io::Error>(());
                                }
                                let n = stream.read(&mut input).await?;
                                if n == 0 {
                                    return Ok(());
                                }
                                keys.extend(&input[..n]);
                            }
                        };
                        let suggestions = tokio::select! {
                            biased;
                            result = self.server.tree.suggestions(self.view, self.editor.prefix(),
                                tab, &self.server.reader, &mut self.bmp) => result,
                            result = changed => {
                                result?;
                                continue;
                            }
                        };
                        self.editor
                            .assist(tab, repeats, suggestions, prompt, &mut self.output);
                        continue;
                    }
                    action => {
                        self.busy(true);
                        self.flush(stream).await?;
                        if let Action::Submit(line) = action {
                            if !self.execute(line).await {
                                return Ok(());
                            }
                        }
                        self.pages(stream).await?;
                        self.busy(false);
                    }
                }
                if self.next.is_none() {
                    self.prompt();
                }
            }
        }
    }
}

pub(crate) async fn serve(
    listener: Arc<TcpListener>,
    reader: BmpReader,
    settings: watch::Receiver<Settings>,
    sessions: Arc<AtomicUsize>,
    mut stop: watch::Receiver<bool>,
) -> io::Result<()> {
    let server = Arc::new(Server {
        tree: tree::commands().map_err(io::Error::other)?,
        reader,
        settings,
        sessions,
        directory: Mutex::default(),
    });
    let mut tasks = JoinSet::new();
    let mut next_id = 1;
    while !*stop.borrow() {
        let (mut socket, peer) = tokio::select! {
            biased;
            _ = stop.changed() => break,
            _ = tasks.join_next(), if !tasks.is_empty() => continue,
            accepted = listener.accept() => accepted?,
        };
        if server.sessions.load(Ordering::Relaxed) >= server.settings.borrow().cli_max_sessions {
            let _ = timeout(
                Duration::from_millis(250),
                socket.write_all(b"Line pool is full.\r\n"),
            )
            .await;
            continue;
        }
        let mut session = Session::open(server.clone(), next_id, peer);
        next_id += 1;
        let mut cancel = stop.clone();
        tasks.spawn(async move {
            tokio::select! {
                _ = cancel.wait_for(|stop| *stop) => {
                    let _ = socket.try_write(b"\r\nCLI session closed.\r\n");
                }
                _ = session.run(&mut socket) => (),
            }
        });
    }
    while tasks.join_next().await.is_some() {}
    Ok(())
}
