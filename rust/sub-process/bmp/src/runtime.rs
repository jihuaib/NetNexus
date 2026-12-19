mod pool;

use self::pool::{Lease, Pool, Threads};
use crate::{ingest::Parser, number, store::Database, Emit};
use anyhow::{ensure, Result};
use netnexus_bmp_codec::frame_length;
use serde_json::Value;
use socket2::{Domain, Socket, Type};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout_at, Instant},
};

pub(crate) struct Server {
    stop: watch::Sender<bool>,
    workers: JoinHandle<()>,
    pool: Arc<Pool>,
    threads: Threads,
}

fn listener(address: SocketAddr, auth: &Value) -> Result<Option<TcpListener>> {
    let optional = address.is_ipv6() && auth["authType"] == "none";
    let sock = match Socket::new(Domain::for_address(address), Type::STREAM, None) {
        Ok(sock) => sock,
        Err(_) if optional => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    if address.is_ipv6() {
        sock.set_only_v6(true)?;
    }
    #[cfg(unix)]
    sock.set_reuse_address(true)?;
    if !netnexus_tcp_auth::configure(&sock, address.is_ipv6(), auth)? {
        return Ok(None);
    }
    if let Err(err) = sock.bind(&address.into()) {
        if optional && err.kind() == std::io::ErrorKind::AddrNotAvailable {
            return Ok(None);
        }
        return Err(err.into());
    }
    sock.listen(128)?;
    sock.set_nonblocking(true)?;
    Ok(Some(TcpListener::from_std(sock.into())?))
}

async fn accept(listener: &Option<TcpListener>) -> std::io::Result<(TcpStream, SocketAddr)> {
    match listener {
        Some(listener) => listener.accept().await,
        None => std::future::pending().await,
    }
}

impl Server {
    pub fn start(db: Database, config: Value, emit: Emit, auth: Value) -> Result<Self> {
        let port = number(&config["port"]).unwrap() as u16;
        let v4 = listener(([0; 4], port).into(), &auth)?;
        let v6 = listener(([0; 8], port).into(), &auth)?;
        ensure!(v4.is_some() || v6.is_some(), "未配置可用的 BMP 监听地址");
        let count = number(&config["threadCount"]).unwrap_or(4) as usize;
        let (pool, threads) = Pool::new(count, db.clone(), emit)?;
        db.start();
        let incoming = pool.clone();
        let (stop, mut rx) = watch::channel(false);
        let workers = tokio::spawn(async move {
            let mut clients = JoinSet::new();
            let timeout_ms =
                number(&config["persistenceRefreshTimeoutMs"]).unwrap_or(1_800_000) as i64;
            let mut sweep = tokio::time::interval(Duration::from_secs(2));
            sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let accept = tokio::select! {
                    _ = rx.changed() => break,
                    Some(_) = clients.join_next() => continue,
                    _ = sweep.tick() => {
                        incoming.sweep(timeout_ms);
                        continue;
                    }
                    stream = accept(&v4) => stream,
                    stream = accept(&v6) => stream,
                };
                let Ok((stream, remote)) = accept else {
                    sleep(Duration::from_millis(100)).await;
                    continue;
                };
                // The lease covers the TCP handshake through the writer's CLOSE
                // acknowledgement. A full pool refuses the socket without queuing it.
                let Some(lease) = incoming.reserve(remote) else {
                    continue;
                };
                let Ok(profile) = netnexus_tcp_auth::matched_profile(&stream, &auth) else {
                    continue;
                };
                let Ok(local) = stream.local_addr() else {
                    continue;
                };
                clients.spawn(collect(
                    stream,
                    Parser::new(local, remote, config.clone(), profile),
                    rx.clone(),
                    lease,
                ));
            }
            drop((v4, v6));
            while clients.join_next().await.is_some() {}
        });
        Ok(Self {
            stop,
            workers,
            pool,
            threads,
        })
    }

    pub fn status(&self) -> Value {
        self.pool.status()
    }

    pub async fn mutate(&self, method: String, args: Vec<Value>) -> Result<Value> {
        self.pool.mutate(method, args).await
    }

    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.workers.await;
        drop(self.pool);
        let _ = tokio::task::spawn_blocking(move || {
            for thread in self.threads {
                let _ = thread.join();
            }
        })
        .await;
    }
}

const READ_BUFFER: usize = 65536;
const MAX_FRAME: usize = 1024 * 1024;

// read_exact hides partial bytes. Track only incomplete reads so the status
// endpoint can account for a slow client without a lock per complete frame.
async fn fill(
    reader: &mut BufReader<TcpStream>,
    mut dst: &mut [u8],
    mut used: usize,
    lease: &Lease,
) -> Result<()> {
    while !dst.is_empty() {
        let count = reader.read(dst).await?;
        ensure!(count > 0, "BMP 连接已关闭");
        used += count;
        dst = &mut dst[count..];
        if !dst.is_empty() {
            lease.retained(used);
        }
    }
    Ok(())
}

// Bound each batch by both bytes and frame count. A blocked writer naturally
// backpressures this TCP connection instead of queuing unbounded updates.
async fn read_batch(reader: &mut BufReader<TcpStream>, lease: &Lease) -> Result<Vec<Vec<u8>>> {
    let mut frames = Vec::new();
    let mut size = 0;
    loop {
        let mut header = [0; 6];
        fill(reader, &mut header, 0, lease).await?;
        let len = frame_length(&header)?;
        ensure!((6..=MAX_FRAME).contains(&len), "BMP 帧长度异常");
        let mut frame = vec![0; len];
        frame[..6].copy_from_slice(&header);
        if len > 6 && reader.buffer().is_empty() {
            lease.retained(6);
        }
        fill(reader, &mut frame[6..], 6, lease).await?;
        frames.push(frame);
        size += len;
        let buffer = reader.buffer();
        if size >= READ_BUFFER
            || frames.len() >= 128
            || buffer.len() < 6
            || frame_length(&buffer[..6]).map_or(true, |len| len > buffer.len())
        {
            break;
        }
    }
    Ok(frames)
}

async fn collect(
    stream: TcpStream,
    mut parser: Parser,
    mut stop: watch::Receiver<bool>,
    mut lease: Lease,
) {
    let mut reader = BufReader::with_capacity(READ_BUFFER, stream);
    let handshake = Instant::now() + Duration::from_secs(15);
    let mut draining = None;
    loop {
        // Keep the same read future when STOP races a partial header. Allow
        // buffered complete frames through, but never wait on a stalled peer
        // indefinitely or cut short an accepted parser/writer operation.
        let batch = {
            let buffered = reader.buffer();
            let complete = buffered.len() >= 6
                && frame_length(buffered).is_ok_and(|len| len <= buffered.len());
            let mut pending = std::pin::pin!(read_batch(&mut reader, &lease));
            if let Some(deadline) = draining {
                if !complete && Instant::now() >= deadline {
                    break;
                }
                timeout_at(deadline, &mut pending).await
            } else {
                tokio::select! {
                    biased;
                    _=stop.changed()=>{
                        let deadline=Instant::now()+Duration::from_millis(100);
                        draining=Some(deadline);
                        timeout_at(deadline,&mut pending).await
                    }
                    _=tokio::time::sleep_until(handshake),if !lease.initiated()=>break,
                    frames=&mut pending=>Ok(frames),
                }
            }
        };
        let Ok(Ok(frames)) = batch else { break };
        match lease.process(parser, frames, reader.buffer().len()).await {
            Ok((next, false)) => parser = next,
            _ => break,
        }
    }
    lease.close().await;
}
