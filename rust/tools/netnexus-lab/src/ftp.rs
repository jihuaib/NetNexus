//! Exercise the FTP control channel and emit one JSON event per exchange.
use crate::transfer_utils::{self, closed, option, port, transfer_value};
use anyhow::{ensure, Result};
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};

const DEFAULT_PORT: &str = "21";
const DEFAULT_TIMEOUT_MS: &str = "10000";
const REPLY_DIGITS: usize = 3;
const FAILURE_REPLY: u16 = 400;
const WELCOME: u16 = 220;
const PASSWORD_REQUIRED: u16 = 331;
const LOGGED_IN: u16 = 230;
const PATHNAME: u16 = 257;
const COMMAND_OK: u16 = 200;
const GOODBYE: u16 = 221;

pub fn run(args: &[String]) -> Result<()> {
    let mut step = "greeting";
    let wait = transfer_utils::timeout(args, DEFAULT_TIMEOUT_MS)?;
    let result = transfer_utils::run(async {
        timeout(wait, exchange(args, &mut step))
            .await
            .map_err(|_| anyhow::anyhow!("FTP client timed out"))?
    });
    if let Err(error) = &result {
        println!(
            "{}",
            json!({"event": "error", "message": error.to_string(), "step": step})
        );
    }
    closed(result.unwrap_or(false))
}

async fn exchange(args: &[String], step: &mut &'static str) -> Result<bool> {
    let host = option(args, "--host", "127.0.0.1");
    let port = port(args, DEFAULT_PORT)?;
    let username = transfer_value(args, "--username", "netnexus");
    let password = transfer_value(args, "--password", "netnexus");
    ensure!(
        !username.contains(['\r', '\n']) && !password.contains(['\r', '\n']),
        "FTP credentials must fit on a single line"
    );
    let mut socket = BufReader::new(TcpStream::connect((host, port)).await?);
    println!("{}", json!({"event":"connected", "host":host, "port":port}));
    let mut raw = Vec::new();
    loop {
        raw.clear();
        socket.read_until(b'\n', &mut raw).await?;
        if !raw.ends_with(b"\n") {
            // A peer closing early emits only the unsuccessful closed event.
            return Ok(false);
        }
        let reply = String::from_utf8_lossy(&raw);
        let line = reply.trim();
        if line.is_empty() {
            continue;
        }
        let code = line.get(..REPLY_DIGITS).and_then(|s| s.parse::<u16>().ok());
        println!(
            "{}",
            json!({"event":"received-reply", "code":code, "line":line})
        );
        let Some(code) = code else { continue };
        ensure!(code < FAILURE_REPLY, "{line}");
        let (next, command) = match (*step, code) {
            ("greeting", WELCOME) => ("user", format!("USER {username}")),
            ("user", PASSWORD_REQUIRED) => ("pass", format!("PASS {password}")),
            ("pass", LOGGED_IN) => {
                println!("{}", json!({"event":"authenticated", "username":username}));
                ("pwd", "PWD".to_owned())
            }
            ("pwd", PATHNAME) => ("noop", "NOOP".to_owned()),
            ("noop", COMMAND_OK) => ("quit", "QUIT".to_owned()),
            ("quit", GOODBYE) => {
                println!("{}", json!({"event":"completed"}));
                return Ok(true);
            }
            _ => continue,
        };
        *step = next;
        let display = if next == "pass" { "PASS ***" } else { &command };
        println!("{}", json!({"event":"sent-command", "command": display}));
        socket
            .get_mut()
            .write_all(format!("{command}\r\n").as_bytes())
            .await?;
    }
}
