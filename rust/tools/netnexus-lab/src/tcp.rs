//! Interactive TCP mock with a per-client writer and a shared target selector.
use crate::{
    echo::{label, timestamp, Command, Console, Protocol},
    transfer_utils,
};
use anyhow::{Context, Result};
use std::{io, sync::Arc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, Mutex},
};

const READ_BUFFER_BYTES: usize = 64 * 1024;
const MANUAL_SEND_QUEUE: usize = 32;
type Clients = Arc<Mutex<Console<mpsc::Sender<Vec<u8>>>>>;

pub fn run(args: &[String]) -> Result<()> {
    transfer_utils::run(serve(Console::new(args, Protocol::Tcp)?))
}

async fn serve(console: Console<mpsc::Sender<Vec<u8>>>) -> Result<()> {
    let listener = TcpListener::bind((console.host.as_str(), console.port))
        .await
        .context("服务端启动失败")?;
    let mut input = console.ready(listener.local_addr()?);
    let clients = Arc::new(Mutex::new(console));
    let interrupt = tokio::signal::ctrl_c();
    tokio::pin!(interrupt);
    loop {
        tokio::select! {
            result = &mut interrupt => { result?; break; }
            connection = listener.accept() => {
                let (stream, addr) = connection?;
                let (tx, rx) = mpsc::channel(MANUAL_SEND_QUEUE);
                let mut console = clients.lock().await;
                let id = console.register(addr, tx);
                console.log(format!("✓ [{}] 客户端 #{id} 已连接: {}（当前共 {} 个）",
                    timestamp(), label(addr), console.peers.len()));
                tokio::spawn(client(clients.clone(), id, stream, rx));
            }
            Some(line) = input.recv() => {
                let mut console = clients.lock().await;
                match console.command(&line) {
                    Command::Quit => break,
                    Command::Send(id, bytes) => {
                        if let Err(error) = console.peers[&id].1.try_send(bytes) {
                            console.log(format!("⚠ [#{id}] 发送失败: {error}"));
                        }
                    }
                    Command::Continue => {}
                }
                console.prompt();
            }
        }
    }
    clients.lock().await.log("正在关闭服务端...");
    Ok(())
}

async fn client(clients: Clients, id: u64, stream: TcpStream, rx: mpsc::Receiver<Vec<u8>>) {
    let result = exchange(&clients, id, stream, rx).await;
    let mut console = clients.lock().await;
    if let Err(error) = result {
        console.log(format!("⚠ [#{id}] 连接错误: {error}"));
    }
    console.peers.remove(&id);
    if console.target == Some(id) {
        console.target = console.peers.keys().next().copied();
    }
    console.log(format!(
        "✗ [{}] 客户端 #{id} 已断开（剩余 {} 个）",
        timestamp(),
        console.peers.len()
    ));
}

async fn exchange(
    clients: &Clients,
    id: u64,
    mut stream: TcpStream,
    mut rx: mpsc::Receiver<Vec<u8>>,
) -> io::Result<()> {
    let mut buffer = vec![0; READ_BUFFER_BYTES];
    loop {
        tokio::select! {
            result = stream.read(&mut buffer) => {
                let size = result?;
                if size == 0 {
                    return Ok(());
                }
                let data = &buffer[..size];
                let echo = {
                    let console = clients.lock().await;
                    console.received(id, data);
                    console.auto_echo
                };
                if echo {
                    stream.write_all(data).await?;
                    clients.lock().await.log(format!("→ [#{id}] 自动回显 {size} 字节"));
                }
            }
            Some(bytes) = rx.recv() => {
                stream.write_all(&bytes).await?;
                clients.lock().await.log(format!("→ [#{id}] 已发送 {} 字节: {}", bytes.len(), hex::encode(bytes)));
            }
        }
    }
}
