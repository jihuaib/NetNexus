use super::{
    clients::Registration,
    history::newer,
    wire::{self, Encoder, ErrorCode, Header, Request, BODY_WORD_BYTES, HEADER_BYTES},
    Cache, INTERVALS_SECONDS, V0, WRITE_CHUNK_BYTES,
};
use std::io;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::broadcast::error::RecvError,
};

async fn read_request(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Request> {
    let mut header = [0; HEADER_BYTES];
    reader.read_exact(&mut header).await?;
    let header = Header::decode(header).ok_or(io::ErrorKind::InvalidData)?;
    // Never allocate a peer-supplied length or log raw encapsulated packets.
    let mut body = [0; BODY_WORD_BYTES];
    let keep = header.body_bytes.min(body.len());
    reader.read_exact(&mut body[..keep]).await?;
    let rest = (header.body_bytes - keep) as u64;
    if rest > 0 && tokio::io::copy(&mut reader.take(rest), &mut tokio::io::sink()).await? != rest {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(header.request(&body[..keep]))
}

impl Cache {
    pub(super) async fn session(
        &self,
        stream: &mut TcpStream,
        registration: &Registration<'_>,
    ) -> io::Result<()> {
        let remote = stream.peer_addr()?;
        let (mut reader, mut writer) = stream.split();
        let mut encoder = Encoder {
            version: V0,
            session_id: rand::random(),
            legacy_aspa: self.legacy_aspa,
            intervals_seconds: INTERVALS_SECONDS,
        };
        let mut updates = self.updates.subscribe();
        let mut advertised = None;
        loop {
            let request = {
                // read_exact is not cancellation safe. Keep this same future
                // across notifications, even in the middle of a fragmented PDU.
                let read = read_request(&mut reader);
                tokio::pin!(read);
                loop {
                    tokio::select! {
                        request = &mut read => break request?,
                        event = updates.recv() => {
                            let serial = match event {
                                Ok(serial) => serial,
                                Err(RecvError::Closed) => return Ok(()),
                                Err(RecvError::Lagged(_)) => {
                                    updates = self.updates.subscribe();
                                    self.history.lock().unwrap().serial
                                }
                            };
                            if advertised.is_some_and(|sent| newer(serial, sent)) {
                                writer.write_all(&encoder.notify(serial)).await?;
                                advertised = Some(serial);
                            }
                        }
                    }
                }
            };
            tracing::info!(%remote, ?request, "RPKI 收到客户端请求");
            let error = match request {
                Request::Reset { version } => {
                    if version > self.max_version {
                        writer
                            .write_all(&wire::error(
                                self.max_version,
                                ErrorCode::UnsupportedVersion,
                            ))
                            .await?;
                        return Ok(());
                    }
                    encoder.version = version;
                    registration.negotiated(version);
                    if let Some(serial) = self.reset(&mut writer, encoder).await? {
                        advertised = Some(serial);
                    }
                    continue;
                }
                Request::Serial { version, .. } if version != encoder.version => {
                    ErrorCode::UnexpectedVersion
                }
                Request::Serial { session_id, .. }
                    if advertised.is_none() || session_id != encoder.session_id =>
                {
                    ErrorCode::CorruptData
                }
                Request::Serial { serial, .. } => {
                    if let Some(current) = self.send_deltas(&mut writer, encoder, serial).await? {
                        advertised = Some(current);
                    }
                    continue;
                }
                Request::Unsupported(kind) => {
                    tracing::warn!(kind, "不支持的 RPKI PDU 类型");
                    ErrorCode::UnsupportedPdu
                }
                Request::Malformed => ErrorCode::Internal,
                Request::ErrorReport {
                    code,
                    encapsulated_bytes,
                } => {
                    tracing::error!(%remote, code, encapsulated_bytes, "RPKI 客户端错误报告");
                    continue;
                }
            };
            writer
                .write_all(&wire::error(encoder.version, error))
                .await?;
        }
    }

    async fn send_deltas(
        &self,
        writer: &mut (impl AsyncWrite + Unpin),
        encoder: Encoder,
        requested: u32,
    ) -> io::Result<Option<u32>> {
        let history = self.history.lock().unwrap().since(requested);
        let Some((serial, deltas)) = history else {
            writer.write_all(&encoder.cache_reset()).await?;
            return Ok(None);
        };
        let mut chunk = encoder.cache_response();
        for delta in deltas {
            if let Err(reason) = encoder.delta(&mut chunk, &delta) {
                tracing::error!(reason, "RPKI 增量编码失败");
                writer
                    .write_all(&wire::error(encoder.version, ErrorCode::Internal))
                    .await?;
                return Ok(None);
            }
            if chunk.len() >= WRITE_CHUNK_BYTES {
                writer.write_all(&chunk).await?;
                chunk.clear();
            }
        }
        chunk.extend(encoder.end_of_data(serial));
        writer.write_all(&chunk).await?;
        Ok(Some(serial))
    }
}
