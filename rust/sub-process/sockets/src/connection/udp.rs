use super::{Socket, WRITE_TIMEOUT};
use crate::command::{Options, Write};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};
use tokio::{
    net::{lookup_host, UdpSocket},
    sync::mpsc,
    time::timeout,
};

const READ_BUFFER_BYTES: usize = 64 * 1024;

impl Socket {
    pub(super) async fn udp(
        &self,
        options: Options,
        rx: &mut mpsc::Receiver<Write>,
    ) -> io::Result<()> {
        let v6 = options.host.contains(':');
        let bind = if v6 {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        };
        let socket = UdpSocket::bind((bind, options.bind_port())).await?;
        self.change("listening", "已就绪", Some(socket.local_addr()?));
        let receive = async {
            let mut buf = vec![0; READ_BUFFER_BYTES];
            loop {
                let (len, source) = socket.recv_from(&mut buf).await?;
                self.received(&buf[..len], Some(source));
            }
        };
        let send = async {
            while let Some(write) = rx.recv().await {
                let destination = (
                    write.host.as_deref().unwrap_or(&options.host),
                    write.port.unwrap_or(options.port),
                );
                let datagram = async {
                    let addr = lookup_host(destination)
                        .await?
                        .find(|addr| addr.is_ipv6() == v6)
                        .ok_or_else(|| {
                            io::Error::new(io::ErrorKind::InvalidInput, "目标地址族不匹配")
                        })?;
                    socket.send_to(&write.bytes, addr).await
                };
                let result = match timeout(WRITE_TIMEOUT, datagram).await {
                    Ok(Ok(length)) => Ok(self.sent(length)),
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(_) => Err("发送超时".into()),
                };
                let _ = write.reply.send(result);
            }
            Ok(())
        };
        tokio::select! {
            result = receive => result,
            result = send => result,
        }
    }
}
