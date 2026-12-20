//! Shared terminal commands. TCP selects the first connected client, UDP the latest sender.
use crate::transfer_utils::{flag, option, port};
use anyhow::{ensure, Result};
use chrono::Local;
use std::{
    collections::BTreeMap,
    io::{self, BufRead, Write},
    net::SocketAddr,
    thread,
};
use tokio::sync::mpsc;

const DEFAULT_PORT: &str = "9000";
const INPUT_QUEUE: usize = 32;

#[derive(Clone, Copy, PartialEq)]
pub enum Protocol {
    Tcp,
    Udp,
}

pub struct Console<T> {
    protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub auto_echo: bool,
    pub peers: BTreeMap<u64, (SocketAddr, T)>,
    next: u64,
    pub target: Option<u64>,
}

pub enum Command {
    Quit,
    Send(u64, Vec<u8>),
    Continue,
}

fn state(on: bool) -> &'static str {
    if on {
        "开启"
    } else {
        "关闭"
    }
}

pub fn label(addr: SocketAddr) -> String {
    format!("{}:{}", addr.ip(), addr.port())
}

pub fn timestamp() -> String {
    Local::now().format("%H:%M:%S%.3f").to_string()
}

fn decode_hex(text: &str) -> Result<Vec<u8>> {
    let digits = text.replace(
        |c: char| c.is_whitespace() || matches!(c, ':' | ',' | '-'),
        "",
    );
    ensure!(!digits.is_empty(), "十六进制内容为空");
    hex::decode(digits).map_err(|_| anyhow::anyhow!("无效的十六进制内容"))
}

// An async stdin read on Tokio's blocking pool can prevent shutdown until another
// newline is typed. A closed stdin must also leave the server running for docs.
fn input() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel(INPUT_QUEUE);
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    rx
}

impl<T> Console<T> {
    pub fn new(args: &[String], protocol: Protocol) -> Result<Self> {
        Ok(Self {
            protocol,
            host: option(args, "--host", "127.0.0.1").to_owned(),
            port: port(args, DEFAULT_PORT)?,
            auto_echo: flag(args, "--echo"),
            peers: BTreeMap::new(),
            next: 1,
            target: None,
        })
    }

    pub fn ready(&self, addr: SocketAddr) -> mpsc::Receiver<String> {
        let (name, action) = match self.protocol {
            Protocol::Tcp => ("TCP", "发送"),
            Protocol::Udp => ("UDP", "回发"),
        };
        let host = if self.host == "0.0.0.0" {
            "127.0.0.1"
        } else {
            &self.host
        };
        let port = addr.port();
        let listen = match self.protocol {
            Protocol::Tcp => format!("{}:{port}", self.host),
            Protocol::Udp => label(addr),
        };
        println!("========================================");
        println!(" 交互式 {name} 服务端已启动");
        println!(" 监听地址: {listen}");
        println!(" 自动回显: {}", state(self.auto_echo));
        println!(" 在 {name} 工具中连接 {host}:{port}");
        println!(" 输入 /quit 退出，输入文本或 /hex <十六进制> {action}数据");
        println!("========================================");
        self.prompt();
        input()
    }

    pub fn prompt(&self) {
        print!(
            "{}",
            if self.protocol == Protocol::Tcp {
                "tcp> "
            } else {
                "udp> "
            }
        );
        let _ = io::stdout().flush();
    }

    pub fn log(&self, line: impl std::fmt::Display) {
        println!("\x1b[1G\x1b[2K{line}");
        self.prompt();
    }

    pub fn register(&mut self, addr: SocketAddr, value: T) -> u64 {
        let id = self.next;
        self.next += 1;
        self.peers.insert(id, (addr, value));
        if self.target.is_none() || self.protocol == Protocol::Udp {
            self.target = Some(id);
        }
        id
    }

    pub fn received(&self, id: u64, data: &[u8]) {
        let preview: String = String::from_utf8_lossy(data)
            .encode_utf16()
            .map(|ch| match u8::try_from(ch) {
                Ok(c @ b' '..=b'~') => c as char,
                _ => '.',
            })
            .collect();
        let source = match self.protocol {
            Protocol::Tcp => format!("#{id}"),
            Protocol::Udp => format!("#{id} {}", label(self.peers[&id].0)),
        };
        self.log(format!(
            "← [{}] [{source}] 收到 {} 字节: {}  |  {preview}",
            timestamp(),
            data.len(),
            hex::encode(data)
        ));
    }

    pub fn command(&mut self, line: &str) -> Command {
        let text = line.trim_end();
        let tcp = self.protocol == Protocol::Tcp;
        if text == "/quit" {
            return Command::Quit;
        }
        if text == if tcp { "/clients" } else { "/peers" } {
            if self.peers.is_empty() {
                self.log(if tcp {
                    "（无已连接客户端）"
                } else {
                    "（暂无已知来源）"
                });
            }
            for (id, (addr, _)) in &self.peers {
                let mark = if self.target == Some(*id) { '*' } else { ' ' };
                self.log(format!("{mark} #{id}  {}", label(*addr)));
            }
        } else if let Some(raw) = text.strip_prefix("/to ") {
            let id = raw.trim().parse::<u64>().ok();
            if let Some(id) = id.filter(|id| self.peers.contains_key(id)) {
                self.target = Some(id);
                let action = if tcp { "发送" } else { "回发" };
                self.log(format!("已切换{action}目标为 #{id}"));
            } else {
                let peer = if tcp { "客户端" } else { "来源" };
                let number = raw.trim().parse::<f64>().unwrap_or(f64::NAN);
                self.log(format!("⚠ 不存在{peer} #{number}"));
            }
        } else if let Some(arg) = text.strip_prefix("/echo") {
            match arg.trim() {
                "on" => self.auto_echo = true,
                "off" => self.auto_echo = false,
                _ => {}
            }
            self.log(format!("自动回显: {}", state(self.auto_echo)));
        } else if !text.is_empty() {
            let data = if let Some(input) = text.strip_prefix("/hex ") {
                match decode_hex(input) {
                    Ok(data) => data,
                    Err(error) => {
                        self.log(format!("⚠ {error}"));
                        return Command::Continue;
                    }
                }
            } else if text.starts_with('/') {
                self.log(format!("⚠ 未知命令: {text}"));
                return Command::Continue;
            } else {
                text.as_bytes().to_owned()
            };
            if let Some(id) = self.target {
                return Command::Send(id, data);
            }
            self.log(if tcp {
                "⚠ 当前没有已连接的客户端"
            } else {
                "⚠ 还没有收到任何来源，无法回发"
            });
        }
        Command::Continue
    }
}
