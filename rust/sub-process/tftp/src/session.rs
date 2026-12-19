use crate::{
    history::Record,
    network::Server,
    wire::{header, Direction, Error, Request, ACK, DATA, ERROR},
};
use std::{io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader, BufWriter},
    net::UdpSocket,
    sync::watch,
    time::{timeout, Instant},
};

enum Failure {
    Reject(Error),
    Client(u16),
    Network,
    Timeout,
    Stopped,
}

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self {
        Self::Network
    }
}

fn write_error(error: io::Error) -> Failure {
    Failure::Reject(if error.kind() == io::ErrorKind::StorageFull {
        Error::Full
    } else {
        Error::Access
    })
}

struct Channel {
    socket: UdpSocket,
    peer: SocketAddr,
    shutdown: watch::Receiver<()>,
    wait: Duration,
    retries: u8,
    incoming: Vec<u8>,
}

impl Channel {
    async fn send(&self, packet: &[u8]) -> Result<(), Failure> {
        self.socket.send_to(packet, self.peer).await?;
        Ok(())
    }

    // Duplicate, out-of-order and unrelated packets cannot extend a retry deadline.
    async fn exchange(
        &mut self,
        packet: &[u8],
        expected: u16,
        block: u16,
    ) -> Result<usize, Failure> {
        for _ in 0..=self.retries {
            self.send(packet).await?;
            if let Ok(result) = timeout(self.wait, self.receive(packet, expected, block)).await {
                return result;
            }
        }
        Err(Failure::Timeout)
    }

    async fn receive(&mut self, sent: &[u8], expected: u16, block: u16) -> Result<usize, Failure> {
        loop {
            let (size, peer) = tokio::select! {
                biased;
                _ = self.shutdown.changed() => return Err(Failure::Stopped),
                result = self.socket.recv_from(&mut self.incoming) => result?,
            };
            if peer != self.peer {
                let _ = self.socket.send_to(&Error::UnknownTid.packet(), peer).await;
                continue;
            }
            let [a, b, c, d, ..] = self.incoming[..size] else {
                continue;
            };
            let op = u16::from_be_bytes([a, b]);
            let number = u16::from_be_bytes([c, d]);
            if op == ERROR {
                return Err(Failure::Client(number));
            }
            if op != expected {
                continue;
            }
            if number == block {
                if op == ACK && size != 4 {
                    return Err(Failure::Reject(Error::Illegal));
                }
                return Ok(size - 4);
            }
            if op == DATA && number == block.wrapping_sub(1) {
                self.send(sent).await?;
            }
        }
    }
}

pub async fn serve(
    server: Arc<Server>,
    socket: UdpSocket,
    peer: SocketAddr,
    request: Request,
    shutdown: watch::Receiver<()>,
) {
    let record = server.history.begin(&request, peer).await;
    let channel = Channel {
        socket,
        peer,
        shutdown,
        wait: Duration::from_secs(request.timeout.unwrap_or(server.config.timeout).into()),
        retries: server.config.retries,
        incoming: vec![0; 65535],
    };
    let mut session = Session {
        server,
        channel,
        record,
        last_progress: Instant::now(),
    };
    let result = match request.direction {
        _ if request.filename.starts_with(['/', '\\']) => Err(Failure::Reject(Error::Access)),
        Direction::Read if session.server.config.allow_read => session.download(&request).await,
        Direction::Write if session.server.config.allow_write => session.upload(&request).await,
        _ => Err(Failure::Reject(Error::Access)),
    };
    if let Err(error) = &result {
        session.record.status = "error";
        session.record.message = match error {
            Failure::Reject(reason) => {
                let _ = session.channel.send(&reason.packet()).await;
                match reason {
                    Error::Missing => "文件不存在",
                    Error::Access => "读写权限不足或文件路径无效",
                    Error::Full => "磁盘空间不足",
                    _ => "无效的 TFTP 数据包",
                }
                .into()
            }
            Failure::Client(code) => format!("客户端错误 ({code})"),
            Failure::Timeout => "传输超时".into(),
            Failure::Network => "网络错误".into(),
            Failure::Stopped => return,
        };
    } else {
        let action = match request.direction {
            Direction::Read => "下载",
            Direction::Write => "上传",
        };
        session.record.status = "completed";
        session.record.total_size = session.record.bytes;
        session.record.message = format!("{action}完成 ({} 字节)", session.record.bytes);
    }
    session.server.history.update(&session.record).await;

    // If the last ACK was lost, acknowledge the retransmitted DATA without writing it again.
    if result.is_ok() && request.direction == Direction::Write {
        if let Ok(_slot) = session.server.dally_slots.try_acquire() {
            let last = session.record.blocks as u16;
            let channel = &mut session.channel;
            let _ = timeout(
                channel.wait + Duration::from_millis(500),
                channel.receive(&header(ACK, last), DATA, last.wrapping_add(1)),
            )
            .await;
        }
    }
}

struct Session {
    server: Arc<Server>,
    channel: Channel,
    record: Record,
    last_progress: Instant,
}

impl Session {
    async fn progress(&mut self, size: usize) {
        self.record.bytes += size as u64;
        self.record.blocks += 1;
        // Bound event frequency independently of the block size and local link speed.
        if self.last_progress.elapsed() >= Duration::from_millis(100) {
            self.server.history.update(&self.record).await;
            self.last_progress = Instant::now();
        }
    }

    async fn download(&mut self, request: &Request) -> Result<(), Failure> {
        let file = self
            .server
            .root
            .read(&request.filename)
            .await
            .map_err(|error| {
                Failure::Reject(if error.kind() == io::ErrorKind::NotFound {
                    Error::Missing
                } else {
                    Error::Access
                })
            })?;
        let size = file
            .metadata()
            .await
            .map_err(|_| Failure::Reject(Error::Access))?
            .len();
        self.record.total_size = size;
        self.server.history.update(&self.record).await;
        if let Some(oack) = request.oack(size) {
            self.channel.exchange(&oack, ACK, 0).await?;
        }
        let mut reader = BufReader::new(file);
        let mut packet = vec![0; self.record.block_size + 4];
        loop {
            let block = (self.record.blocks + 1) as u16;
            let len = (size - self.record.bytes).min(self.record.block_size as u64) as usize;
            packet[..4].copy_from_slice(&header(DATA, block));
            reader
                .read_exact(&mut packet[4..4 + len])
                .await
                .map_err(|_| Failure::Reject(Error::Access))?;
            self.channel
                .exchange(&packet[..4 + len], ACK, block)
                .await?;
            self.progress(len).await;
            if len < self.record.block_size {
                return Ok(());
            }
        }
    }

    async fn upload(&mut self, request: &Request) -> Result<(), Failure> {
        let mut upload = self
            .server
            .root
            .upload(&request.filename)
            .await
            .map_err(write_error)?;
        let mut writer = BufWriter::new(&mut upload.file);
        let mut reply = request
            .oack(self.record.total_size)
            .unwrap_or_else(|| header(ACK, 0).to_vec());
        loop {
            let block = (self.record.blocks + 1) as u16;
            let len = self.channel.exchange(&reply, DATA, block).await?;
            if len > self.record.block_size {
                return Err(Failure::Reject(Error::Illegal));
            }
            writer
                .write_all(&self.channel.incoming[4..4 + len])
                .await
                .map_err(write_error)?;
            self.progress(len).await;
            reply = header(ACK, block).to_vec();
            if len < self.record.block_size {
                writer.flush().await.map_err(write_error)?;
                drop(writer);
                upload.commit().await.map_err(write_error)?;
                return self.channel.send(&reply).await;
            }
        }
    }
}
