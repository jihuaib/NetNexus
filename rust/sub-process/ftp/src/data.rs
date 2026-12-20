//! A single-use data endpoint belongs to its control peer.
use crate::replies::{self, EXTENDED_PASSIVE, PASSIVE};
use chrono::{DateTime, Local};
use netnexus_transfer_fs::{Entry, Root, Upload};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::{
    fs::File,
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufWriter},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const LIST_LINK_COUNT: u8 = 1;
const EPHEMERAL_PORT: u16 = 0;
const PORT_OCTETS: usize = Ipv4Addr::UNSPECIFIED.octets().len() + size_of::<u16>();
const EPRT_IPV4: &str = "1";
const EPRT_IPV6: &str = "2";
const MIN_ACTIVE_PORT: u16 = 1024;
const TRANSFER_BUFFER_BYTES: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

pub(super) enum Endpoint {
    Passive(TcpListener),
    Active(SocketAddr),
}

impl Endpoint {
    pub fn passive(mut local: SocketAddr, extended: bool) -> io::Result<(Self, String)> {
        local.set_port(EPHEMERAL_PORT);
        let listener = super::listen(local)?;
        let port = listener.local_addr()?.port();
        let response = if extended {
            format!("{EXTENDED_PASSIVE} Entering Extended Passive Mode (|||{port}|)")
        } else {
            let ip = local.ip().to_string().replace('.', ",");
            let [high, low] = port.to_be_bytes();
            format!("{PASSIVE} Entering Passive Mode ({ip},{high},{low})")
        };
        Ok((Self::Passive(listener), response))
    }

    pub fn active(mut peer: SocketAddr, arg: &str, extended: bool) -> Option<Self> {
        let (ip, port) = if extended {
            parse_eprt(arg)?
        } else {
            parse_port(arg)?
        };
        // Refuse third-party transfers and privileged ports (FTP bounce).
        if ip != peer.ip() || port < MIN_ACTIVE_PORT {
            return None;
        }
        peer.set_port(port);
        Some(Self::Active(peer))
    }

    async fn connect(self, peer: SocketAddr) -> io::Result<TcpStream> {
        match self {
            Self::Active(address) => TcpStream::connect(address).await,
            Self::Passive(listener) => loop {
                let (stream, address) = listener.accept().await?;
                if address.ip() == peer.ip() {
                    return Ok(stream);
                }
            },
        }
    }

    pub async fn run(self, peer: SocketAddr, transfer: Transfer) -> &'static str {
        let Ok(Ok(mut stream)) = timeout(CONNECT_TIMEOUT, self.connect(peer)).await else {
            return replies::CONNECTION_FAILED;
        };
        if transfer.send_or_receive(&mut stream).await.is_err() {
            return replies::TRANSFER_ABORTED;
        }
        let _ = stream.shutdown().await;
        replies::TRANSFER_COMPLETE
    }
}

fn parse_port(arg: &str) -> Option<(IpAddr, u16)> {
    let mut parts = arg.split(',');
    let mut bytes = [0u8; PORT_OCTETS];
    for byte in &mut bytes {
        *byte = parts.next()?.parse().ok()?;
    }
    let [a, b, c, d, high, low] = bytes;
    parts.next().is_none().then_some((
        Ipv4Addr::new(a, b, c, d).into(),
        u16::from_be_bytes([high, low]),
    ))
}

fn parse_eprt(arg: &str) -> Option<(IpAddr, u16)> {
    let delimiter = arg.chars().next().filter(char::is_ascii_graphic)?;
    let mut parts = arg.strip_prefix(delimiter)?.split(delimiter);
    let family = parts.next()?;
    let ip: IpAddr = parts.next()?.parse().ok()?;
    let port = parts.next()?.parse().ok()?;
    if !parts.next()?.is_empty()
        || parts.next().is_some()
        || family != if ip.is_ipv4() { EPRT_IPV4 } else { EPRT_IPV6 }
    {
        return None;
    }
    Some((ip, port))
}

pub(super) enum Transfer {
    Download(File),
    Upload(Upload),
    List(Vec<Entry>, bool),
}

impl Transfer {
    pub async fn prepare(root: &Root, command: &str, path: &str) -> io::Result<Self> {
        Ok(match command {
            "RETR" => Self::Download(root.read(path).await?),
            "STOR" => Self::Upload(root.upload(path).await?),
            "LIST" | "NLST" => Self::List(root.list(path).await?, command == "NLST"),
            _ => unreachable!(),
        })
    }

    async fn send_or_receive(self, stream: &mut TcpStream) -> io::Result<()> {
        match self {
            Self::Download(mut file) => copy(&mut file, stream).await,
            Self::Upload(mut upload) => {
                copy(stream, &mut upload.file).await?;
                upload.commit().await
            }
            Self::List(entries, names_only) => {
                let mut writer = BufWriter::new(stream);
                for entry in entries {
                    if entry.name.contains(['\r', '\n']) {
                        continue;
                    }
                    let name = entry.name;
                    let line = if names_only {
                        format!("{name}\r\n")
                    } else {
                        let mode = if entry.is_dir {
                            "drwxr-xr-x"
                        } else {
                            "-rw-r--r--"
                        };
                        let size = entry.size;
                        let date = DateTime::<Local>::from(entry.modified)
                            .format("%b %e %Y")
                            .to_string();
                        format!("{mode} {LIST_LINK_COUNT} owner group {size} {date} {name}\r\n")
                    };
                    timeout(IDLE_TIMEOUT, writer.write_all(line.as_bytes())).await??;
                }
                timeout(IDLE_TIMEOUT, writer.flush()).await?
            }
        }
    }
}

// Limit idle time without limiting the duration or size of a progressing transfer.
async fn copy(
    source: &mut (impl AsyncRead + Unpin),
    destination: &mut (impl AsyncWrite + Unpin),
) -> io::Result<()> {
    let mut buf = vec![0; TRANSFER_BUFFER_BYTES];
    loop {
        let count = timeout(IDLE_TIMEOUT, source.read(&mut buf)).await??;
        if count == 0 {
            return timeout(IDLE_TIMEOUT, destination.flush()).await?;
        }
        timeout(IDLE_TIMEOUT, destination.write_all(&buf[..count])).await??;
    }
}
