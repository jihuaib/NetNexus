use super::{Socket, WRITE_TIMEOUT};
use crate::command::{Options, Write};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
    time::timeout,
};

const READ_BUFFER_BYTES: usize = 16 * 1024;

impl Socket {
    pub(super) async fn tcp(
        &self,
        options: Options,
        rx: &mut mpsc::Receiver<Write>,
    ) -> io::Result<()> {
        let deadline = Duration::from_millis(self.status.lock().unwrap().timeout);
        let mut stream = timeout(
            deadline,
            TcpStream::connect((options.host.as_str(), options.port)),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "连接超时"))??;
        stream.set_nodelay(true)?;
        self.change("connected", "已连接", Some(stream.peer_addr()?));
        let (mut reader, mut writer) = stream.split();
        let receive = async {
            let mut buf = vec![0; READ_BUFFER_BYTES];
            loop {
                let len = reader.read(&mut buf).await?;
                if len == 0 {
                    return Ok(());
                }
                self.received(&buf[..len], None);
            }
        };
        let send = async {
            while let Some(write) = rx.recv().await {
                let result = timeout(WRITE_TIMEOUT, writer.write_all(&write.bytes))
                    .await
                    .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "发送超时")));
                if let Err(error) = result {
                    let _ = write.reply.send(Err(error.to_string()));
                    return Err(error);
                }
                let _ = write.reply.send(Ok(self.sent(write.bytes.len())));
            }
            Ok(())
        };
        tokio::select! {
            result = receive => result,
            result = send => result,
        }
    }
}
