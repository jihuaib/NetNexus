use crate::{ingest::Client, number, store::Database, Emit};
use anyhow::{ensure, Result};
use netnexus_bmp_codec::{decode_message, frame_length};
use serde_json::Value;
use socket2::{Domain, Socket, Type};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{watch, Semaphore},
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};

pub(crate) struct Server {
    stop: watch::Sender<bool>,
    workers: JoinHandle<()>,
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
        let decoders = Arc::new(Semaphore::new(
            number(&config["threadCount"]).unwrap_or(4) as usize
        ));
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
                        let send=emit.clone();
                        let _=db.with(move|store|{
                            if crate::refresh::sweep(store.conn()?,timeout_ms,&send).is_err(){
                                store.write_failures+=1;
                            }
                            Ok(())
                        }).await;
                        continue;
                    }
                    stream = accept(&v4) => stream,
                    stream = accept(&v6) => stream,
                };
                let Ok((stream, remote)) = accept else {
                    sleep(Duration::from_millis(100)).await;
                    continue;
                };
                if clients.len() >= 256 {
                    continue;
                }
                let Ok(profile) = netnexus_tcp_auth::matched_profile(&stream, &auth) else {
                    continue;
                };
                let Ok(local) = stream.local_addr() else {
                    continue;
                };
                clients.spawn(collect(
                    stream,
                    Client::new(local, remote, config.clone(), profile),
                    db.clone(),
                    rx.clone(),
                    emit.clone(),
                    decoders.clone(),
                ));
            }
            drop((v4, v6));
            while clients.join_next().await.is_some() {}
        });
        Ok(Self { stop, workers })
    }

    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.workers.await;
    }
}

// Bound each batch by both bytes and frame count. A blocked writer naturally
// backpressures this TCP connection instead of queuing unbounded updates.
async fn read_batch(reader: &mut BufReader<TcpStream>) -> Result<Vec<Vec<u8>>> {
    let mut frames = Vec::new();
    let mut size = 0;
    loop {
        let mut header = [0; 6];
        reader.read_exact(&mut header).await?;
        let len = frame_length(&header)?;
        ensure!((6..=1024 * 1024).contains(&len), "BMP 帧长度异常");
        let mut frame = vec![0; len];
        frame[..6].copy_from_slice(&header);
        reader.read_exact(&mut frame[6..]).await?;
        frames.push(frame);
        size += len;
        let buffer = reader.buffer();
        if size >= 65536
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
    mut client: Client,
    db: Database,
    mut stop: watch::Receiver<bool>,
    emit: Emit,
    decoders: Arc<Semaphore>,
) {
    let mut reader = BufReader::with_capacity(65536, stream);
    loop {
        let batch = tokio::select! {
            biased;
            _ = stop.changed() => break,
            frames = async {
                if client.connected() {
                    read_batch(&mut reader).await
                } else {
                    timeout(Duration::from_secs(30), read_batch(&mut reader)).await?
                }
            } => frames,
        };
        let Ok(frames) = batch else { break };
        let Ok(_permit) = decoders.acquire().await else {
            break;
        };
        let frame_count = frames.len();
        let Ok(messages) = tokio::task::spawn_blocking(move || {
            frames
                .into_iter()
                .filter_map(|frame| decode_message(&frame).ok())
                .collect::<Vec<_>>()
        })
        .await
        else {
            break;
        };
        let send = emit.clone();
        let result = db
            .with(move |store| {
                store.invalid_frames += (frame_count - messages.len()) as u64;
                let mut done = false;
                for message in messages {
                    match client.apply(store.conn()?, message, &send) {
                        Ok(false) => {}
                        Ok(true) => {
                            done = true;
                            break;
                        }
                        Err(error) => {
                            if error.is::<rusqlite::Error>() {
                                store.write_failures += 1;
                            } else {
                                store.invalid_frames += 1;
                            }
                            // The failed transaction rolled back. Never publish
                            // change hints for its partially processed scopes.
                            return Ok((client, true));
                        }
                    }
                }
                store.dropped_updates += std::mem::take(&mut client.dropped_updates);
                store.diagnostics.append(&mut client.diagnostics);
                let excess = store.diagnostics.len().saturating_sub(32);
                store.diagnostics.drain(..excess);
                if client.flush(store.conn()?, &send).is_err() {
                    store.write_failures += 1;
                    done = true;
                }
                Ok((client, done))
            })
            .await;
        let Ok((next, done)) = result else { return };
        client = next;
        if done {
            break;
        }
    }
    let _ = db
        .with(move |store| {
            if client.close(store.conn()?, &emit).is_err() {
                store.write_failures += 1;
            }
            Ok(())
        })
        .await;
}
