//! Interactive UDP mock. A datagram from a known sender also reselects it.
use crate::{
    echo::{Command, Console, Protocol},
    transfer_utils,
};
use anyhow::{Context, Result};
use std::collections::HashMap;
use tokio::net::UdpSocket;

const DATAGRAM_BUFFER_BYTES: usize = u16::MAX as usize;

pub fn run(args: &[String]) -> Result<()> {
    transfer_utils::run(serve(Console::new(args, Protocol::Udp)?))
}

async fn serve(mut console: Console<()>) -> Result<()> {
    let addr = transfer_utils::resolve(&console.host, console.port, console.host.contains(':'))
        .await
        .context("服务端启动失败")?;
    let socket = UdpSocket::bind(addr).await.context("服务端启动失败")?;
    let mut input = console.ready(socket.local_addr()?);
    let mut ids = HashMap::new();
    let mut buffer = vec![0; DATAGRAM_BUFFER_BYTES];
    let interrupt = tokio::signal::ctrl_c();
    tokio::pin!(interrupt);
    loop {
        tokio::select! {
            result = &mut interrupt => { result?; break; }
            event = socket.recv_from(&mut buffer) => {
                let (size, source) = event?;
                let id = *ids.entry(source).or_insert_with(|| console.register(source, ()));
                console.target = Some(id);
                let data = &buffer[..size];
                console.received(id, data);
                if console.auto_echo {
                    match socket.send_to(data, source).await {
                        Ok(_) => console.log(format!("→ [#{id}] 自动回显 {size} 字节")),
                        Err(error) => console.log(format!("⚠ 回发失败: {error}")),
                    }
                }
            }
            Some(line) = input.recv() => {
                match console.command(&line) {
                    Command::Quit => break,
                    Command::Send(id, bytes) => {
                        match socket.send_to(&bytes, console.peers[&id].0).await {
                            Ok(n) => console.log(format!("→ [#{id}] 已回发 {n} 字节: {}", hex::encode(bytes))),
                            Err(error) => console.log(format!("⚠ 回发失败: {error}")),
                        }
                    }
                    Command::Continue => {}
                }
                console.prompt();
            }
        }
    }
    console.log("正在关闭服务端...");
    Ok(())
}
