//! RADIUS test NAS. Build the same sequence independently of the server lifecycle.
use crate::transfer_utils::{flag, option};
use anyhow::{anyhow, ensure, Result};
use netnexus_radius::wire::{client::*, *};
use serde_json::json;
use std::{
    net::{IpAddr, UdpSocket},
    time::Duration,
};

const DEMO_NAS_PORT: u32 = 1001;
const SESSION_SECONDS: u32 = 3600;
const FIRST_IDENTIFIER: u8 = 10;
const RESPONSE_CAPACITY: usize = u16::MAX as usize;

struct Options<'a> {
    host: &'a str,
    auth: u16,
    accounting: u16,
    coa: u16,
    ipv6: bool,
    username: &'a str,
    password: &'a str,
    secret: &'a [u8],
    session: String,
    interval: Duration,
    timeout: Duration,
}

impl<'a> Options<'a> {
    fn parse(args: &'a [String]) -> Result<Self> {
        fn numeric<T: std::str::FromStr + Default + PartialEq>(
            args: &[String],
            key: &str,
            fallback: &str,
        ) -> Result<T> {
            let value = option(args, key, fallback);
            value
                .parse()
                .ok()
                .filter(|v| key == "--interval" || *v != T::default())
                .ok_or_else(|| anyhow!("Invalid {key}: {value}"))
        }
        let ipv6 = flag(args, "--ipv6");
        let secret = option(args, "--secret", "testing123").as_bytes();
        let username = option(args, "--username", "demo");
        let mut session = option(args, "--session-id", "").to_owned();
        if session.is_empty() {
            session = format!("demo-{}", chrono::Utc::now().timestamp_millis());
        }
        let options = Self {
            host: option(args, "--host", if ipv6 { "::1" } else { "127.0.0.1" }),
            auth: numeric(args, "--auth-port", "1812")?,
            accounting: numeric(args, "--accounting-port", "1813")?,
            coa: numeric(args, "--coa-port", "3799")?,
            username,
            password: option(args, "--password", "demo"),
            secret,
            session,
            ipv6,
            interval: Duration::from_millis(numeric(args, "--interval", "200")?),
            timeout: Duration::from_millis(numeric(args, "--timeout", "3000")?),
        };
        ensure!(
            !secret.is_empty(),
            "Invalid --secret: shared secret cannot be empty"
        );
        ensure!(
            !username.is_empty(),
            "Invalid --username: username cannot be empty"
        );
        Ok(options)
    }

    fn request(&self, code: u8, id: u8, phase: Option<u32>) -> Result<Vec<u8>, &'static str> {
        let mut attrs = Attributes::default();
        let mut auth = None;
        if matches!(code, ACCESS_REQUEST | ACCOUNTING_REQUEST) {
            if let Some(status) = phase {
                attrs.push(ACCT_STATUS_TYPE, &status.to_be_bytes())?;
            }
            attrs.push(USER_NAME, self.username.as_bytes())?;
            if code == ACCESS_REQUEST {
                let mut nonce = Authenticator::default();
                getrandom::fill(&mut nonce).map_err(|_| "cannot create request authenticator")?;
                attrs.push(
                    USER_PASSWORD,
                    &pap(self.password.as_bytes(), self.secret, &nonce)?,
                )?;
                auth = Some(nonce);
            } else {
                attrs.push(ACCT_SESSION_ID, self.session.as_bytes())?;
            }
            match self.host.parse::<IpAddr>() {
                Ok(IpAddr::V4(addr)) if !self.ipv6 => attrs.push(NAS_IP_ADDRESS, &addr.octets())?,
                Ok(IpAddr::V6(addr)) if self.ipv6 => {
                    attrs.push(NAS_IPV6_ADDRESS, &addr.octets())?
                }
                _ => return Err("Invalid NAS IP address"),
            }
            attrs.push(NAS_PORT, &DEMO_NAS_PORT.to_be_bytes())?;
            attrs.push(NAS_IDENTIFIER, b"netnexus-radius-demo")?;
            attrs.push(CALLING_STATION_ID, b"00-11-22-33-44-55")?;
            attrs.push(CALLED_STATION_ID, b"netnexus-lab")?;
        } else {
            attrs.push(ACCT_SESSION_ID, self.session.as_bytes())?;
            if code == COA_REQUEST {
                attrs.push(FILTER_ID, b"netnexus-demo-filter")?;
                attrs.push(SESSION_TIMEOUT, &SESSION_SECONDS.to_be_bytes())?;
            }
        }
        if matches!(code, ACCOUNTING_REQUEST | COA_REQUEST) {
            let update = code == COA_REQUEST;
            if self.ipv6 {
                let prefix = if update {
                    "2001:db8:200::/64"
                } else {
                    "2001:db8:100::/64"
                };
                attrs.push(
                    FRAMED_IPV6_PREFIX,
                    &encode_prefix(prefix).ok_or("Invalid session prefix")?,
                )?;
            } else {
                attrs.push(
                    FRAMED_IP_ADDRESS,
                    &[10, 10, 10, if update { 200 } else { 100 }],
                )?;
            }
        }
        request(code, id, attrs, self.secret, auth, code == COA_REQUEST)
    }

    fn send(
        &self,
        id: u8,
        step: &str,
        name: &str,
        port: u16,
        code: u8,
        phase: Option<u32>,
    ) -> Result<()> {
        let bytes = self.request(code, id, phase).map_err(anyhow::Error::msg)?;
        println!(
            "{}",
            json!({"event":"sent-request","step":step,"port":port,"code":name,"identifier":id,"sessionId":self.session})
        );
        let socket = UdpSocket::bind(if self.ipv6 { "[::]:0" } else { "0.0.0.0:0" })?;
        socket.set_read_timeout(Some(self.timeout))?;
        socket.connect((self.host, port))?;
        socket.send(&bytes)?;
        let mut data = vec![0; RESPONSE_CAPACITY];
        let n = socket.recv(&mut data).map_err(|e| match e.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                anyhow!("RADIUS response timeout on {}:{port}", self.host)
            }
            _ => e.into(),
        })?;
        let reply = Packet::parse(&data[..n]).map_err(anyhow::Error::msg)?;
        let req = Packet::parse(&bytes).map_err(anyhow::Error::msg)?;
        println!(
            "{}",
            json!({"event":"received-response","step":step,"code":reply.code,"codeName":code_name(reply.code),"identifier":reply.id,"authenticatorValid":authentic_response(&req,&reply,self.secret)})
        );
        std::thread::sleep(self.interval);
        Ok(())
    }
}

fn scenario(args: &[String]) -> Result<()> {
    let opt = Options::parse(args)?;
    if flag(args, "--help") || flag(args, "-h") {
        println!("{}", include_str!("help/radius.txt"));
        return Ok(());
    }
    println!(
        "{}",
        json!({"event":"started","host":opt.host,"authPort":opt.auth,"accountingPort":opt.accounting,"coaPort":opt.coa,"username":opt.username,"sessionId":opt.session,"ipv6":opt.ipv6})
    );
    let mut steps = vec![
        (
            "access-request",
            "Access-Request",
            opt.auth,
            ACCESS_REQUEST,
            None,
        ),
        (
            "accounting-start",
            "Accounting-Request",
            opt.accounting,
            ACCOUNTING_REQUEST,
            Some(ACCT_START),
        ),
        (
            "accounting-interim-update",
            "Accounting-Request",
            opt.accounting,
            ACCOUNTING_REQUEST,
            Some(ACCT_INTERIM),
        ),
    ];
    if !flag(args, "--skip-coa") {
        steps.push(("coa-request", "CoA-Request", opt.coa, COA_REQUEST, None));
    }
    let disconnect = flag(args, "--disconnect");
    if disconnect {
        steps.push((
            "disconnect-request",
            "Disconnect-Request",
            opt.coa,
            DISCONNECT_REQUEST,
            None,
        ));
    }
    for (i, (step, name, port, code, phase)) in steps.into_iter().enumerate() {
        opt.send(FIRST_IDENTIFIER + i as u8, step, name, port, code, phase)?;
    }
    println!(
        "{}",
        json!({"event":"completed","sessionId":opt.session,"sessionKept":!disconnect})
    );
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    scenario(args).map_err(|e| {
        println!("{}", json!({"event":"error","message":e.to_string()}));
        anyhow!("")
    })
}
