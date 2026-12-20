//! HWTACACS+ single-connection login, authorization and accounting demo.
use anyhow::{anyhow, ensure, Result};
use netnexus_hwtacacs::wire::{client::*, *};
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

const VTY: &str = "vty0";
const REMOTE: &str = "127.0.0.1";
const TIMEOUT: Duration = Duration::from_secs(3);

fn session_id() -> Result<u32> {
    let mut bytes = [0u8; size_of::<u32>()];
    getrandom::fill(&mut bytes).map_err(|_| anyhow!("cannot create session id"))?;
    Ok(u32::from_be_bytes(bytes))
}

pub fn run(args: &[String]) -> Result<()> {
    use PacketType::{Authentication, Authorization};
    if args.iter().any(|arg| arg == "--help") {
        print!("{}", include_str!("help/hwtacacs.txt"));
        return Ok(());
    }
    let opt = |name: &str| {
        args.as_chunks::<2>()
            .0
            .iter()
            .rev()
            .find(|pair| pair[0].trim_start_matches("--") == name)
            .map(|pair| pair[1].as_str())
    };
    let host = opt("host").unwrap_or("127.0.0.1");
    let port = opt("port").unwrap_or("49").parse::<u16>()?;
    let user = opt("username").unwrap_or("demo");
    let password = opt("password").unwrap_or("demo");
    let secret = opt("secret").unwrap_or("testing123").as_bytes();
    let mut command = opt("command")
        .unwrap_or("display version")
        .split_whitespace();
    let mut arguments = vec![
        "service=shell".to_owned(),
        format!("cmd={}", command.next().unwrap_or("")),
    ];
    arguments.extend(command.map(|word| format!("cmd-arg={word}")));
    arguments.push("cmd-arg=<cr>".into());

    let mut socket = TcpStream::connect((host, port))?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    let mut send = |kind, session, seq, body: Result<Vec<u8>, &'static str>| -> Result<String> {
        let bytes = packet(
            kind,
            session,
            seq,
            body.map_err(anyhow::Error::msg)?,
            secret,
        );
        socket.write_all(&bytes)?;
        let mut raw = [0; HEADER_BYTES];
        socket.read_exact(&mut raw).map_err(|e| match e.kind() {
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
                anyhow!("HWTACACS+ response timeout")
            }
            _ => e.into(),
        })?;
        let header = Header::parse(&raw).map_err(anyhow::Error::msg)?;
        ensure!(
            header.kind == kind && header.session == session && header.sequence == seq + 1,
            "unexpected HWTACACS+ reply"
        );
        let mut response = vec![0; header.length];
        socket.read_exact(&mut response)?;
        header.crypt(&mut response, secret);
        status(kind, &response).map_err(anyhow::Error::msg)
    };
    let auth = session_id()?;
    let challenge = send(
        Authentication,
        auth,
        FIRST_REQUEST,
        start_body(user, VTY, REMOTE),
    )?;
    println!("Authentication challenge: {challenge}");
    let result = send(
        Authentication,
        auth,
        FIRST_REQUEST + REQUEST_INTERVAL,
        password_body(password),
    )?;
    println!("Authentication result: {result}");
    ensure!(result == "PASS", "authentication failed");
    let authorization = send(
        Authorization,
        session_id()?,
        FIRST_REQUEST,
        arguments_body(user, VTY, REMOTE, &arguments, None),
    )?;
    println!("Authorization result: {authorization}");
    arguments.insert(
        1,
        format!("task_id={}", chrono::Utc::now().timestamp_millis()),
    );
    for (label, phase) in [("start", Accounting::Start), ("stop", Accounting::Stop)] {
        let result = send(
            PacketType::Accounting,
            session_id()?,
            FIRST_REQUEST,
            arguments_body(user, VTY, REMOTE, &arguments, Some(phase)),
        )?;
        println!("Accounting {label}: {result}");
    }
    Ok(())
}
