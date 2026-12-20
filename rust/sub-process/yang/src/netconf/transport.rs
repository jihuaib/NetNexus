//! NETCONF over a single SSH subsystem. The initial exchange is always delimiter framed.
use super::*;
use bytes::{Buf, BytesMut};
use md5::{Digest, Md5};
use russh::{
    client,
    keys::{
        agent::client::AgentClient, decode_secret_key, HashAlg, PrivateKeyWithHashAlg,
        PublicKeyOrCertificate,
    },
    ChannelMsg, ChannelStream,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const MAX_CHUNK: usize = 16 * 1024 * 1024;
const MAX_CHUNK_HEADER: usize = 14;
const EOM: &[u8] = b"]]>]]>";
const CHUNK_END: &[u8] = b"\n##\n";
const V10: &str = "urn:ietf:params:netconf:base:1.0";
const V11: &str = "urn:ietf:params:netconf:base:1.1";
pub(super) const DEFAULT_PORT: u16 = 830;
const MAX_KEY_BYTES: usize = 1024 * 1024;

struct Pin {
    expected: String,
    observed: Arc<Mutex<String>>,
}

impl client::Handler for Pin {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = key.public_key();
        let pin = key.fingerprint(HashAlg::Sha256).to_string();
        *self.observed.lock().unwrap() = pin.clone();
        let expected = self.expected.trim_end_matches('=');
        if expected.is_empty() {
            return Ok(true);
        }
        if let Some((prefix, encoded)) = expected.split_once(':') {
            if prefix.eq_ignore_ascii_case("sha256") {
                return Ok(pin.strip_prefix("SHA256:") == Some(encoded));
            }
        }
        let Ok(bytes) = key.to_bytes() else {
            return Ok(false);
        };
        if expected
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("md5:"))
        {
            return Ok(hex::encode(Md5::digest(bytes))
                .eq_ignore_ascii_case(&expected[4..].replace(':', "")));
        }
        Ok(hex::encode(bytes).eq_ignore_ascii_case(&expected.replace(':', "")))
    }
}

#[derive(Default)]
struct Framer {
    buffer: BytesMut,
    offset: usize,
    message: Vec<u8>,
    chunked: bool,
}

impl Framer {
    fn next(&mut self) -> Result<Option<String>> {
        if !self.chunked {
            let found = self.buffer[self.offset..]
                .windows(EOM.len())
                .position(|w| w == EOM);
            let Some(end) = found.map(|pos| pos + self.offset) else {
                self.offset = self.buffer.len().saturating_sub(EOM.len() - 1);
                ensure!(self.offset <= MAX_MESSAGE, "NETCONF 消息过大");
                return Ok(None);
            };
            ensure!(end <= MAX_MESSAGE, "NETCONF 消息过大");
            let msg = self.buffer.split_to(end);
            self.buffer.advance(EOM.len());
            self.offset = 0;
            return Ok(Some(String::from_utf8(msg.to_vec())?));
        }
        while self.buffer.len() >= CHUNK_END.len() {
            if self.buffer.starts_with(CHUNK_END) {
                ensure!(!self.message.is_empty(), "NETCONF 空报文");
                self.buffer.advance(CHUNK_END.len());
                return Ok(Some(String::from_utf8(std::mem::take(&mut self.message))?));
            }
            ensure!(self.buffer.starts_with(b"\n#"), "NETCONF 1.1 分块头无效");
            let Some(n) = self.buffer[2..].iter().position(|b| *b == b'\n') else {
                ensure!(self.buffer.len() < MAX_CHUNK_HEADER, "NETCONF 分块长度无效");
                return Ok(None);
            };
            let header = n + 3;
            let digits = &self.buffer[2..header - 1];
            ensure!(
                header <= MAX_CHUNK_HEADER
                    && !digits.is_empty()
                    && digits[0] != b'0'
                    && digits.iter().all(u8::is_ascii_digit),
                "NETCONF 分块长度无效"
            );
            let size = std::str::from_utf8(digits)?.parse::<u32>()? as usize;
            ensure!(
                size <= MAX_CHUNK && size <= MAX_MESSAGE - self.message.len(),
                "NETCONF 分块过大"
            );
            if self.buffer.len() < header + size {
                return Ok(None);
            }
            self.buffer.advance(header);
            self.message.extend_from_slice(&self.buffer.split_to(size));
        }
        Ok(None)
    }

    async fn read(&mut self, stream: &mut (impl AsyncRead + Unpin)) -> Result<String> {
        let mut data = [0; 16384];
        loop {
            if let Some(xml) = self.next()? {
                return Ok(xml);
            }
            let n = stream.read(&mut data).await?;
            ensure!(n > 0, "NETCONF 连接已关闭");
            self.buffer.extend_from_slice(&data[..n]);
        }
    }
}

fn frame(xml: &str, chunked: bool) -> Result<Vec<u8>> {
    ensure!(xml.len() <= MAX_MESSAGE, "NETCONF 消息过大");
    if chunked {
        let mut out = Vec::with_capacity(xml.len() + MAX_CHUNK_HEADER + CHUNK_END.len());
        for chunk in xml.as_bytes().chunks(MAX_CHUNK) {
            out.extend_from_slice(format!("\n#{}\n", chunk.len()).as_bytes());
            out.extend_from_slice(chunk);
        }
        out.extend_from_slice(CHUNK_END);
        Ok(out)
    } else {
        ensure!(!xml.contains("]]>]]>"), "NETCONF 1.0 消息包含结束标记");
        Ok([xml.as_bytes(), EOM].concat())
    }
}

pub(super) struct Connection {
    _handle: client::Handle<Pin>,
    stream: ChannelStream<client::Msg>,
    reader: Framer,
    pub info: Value,
}

async fn agent_login(ssh: &mut client::Handle<Pin>, user: &str) -> Result<bool> {
    #[cfg(unix)]
    let mut agent = AgentClient::connect_env().await?;
    #[cfg(windows)]
    let mut agent = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await?;
    let hash = ssh.best_supported_rsa_hash().await?.flatten();
    for identity in agent.request_identities().await? {
        if ssh
            .authenticate_publickey_with(user, identity.public_key().into_owned(), hash, &mut agent)
            .await
            .is_ok_and(|v| v.success())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) async fn open(profile: &Value) -> Result<Connection> {
    let duration = duration(profile, "connectTimeout", 15000);
    timeout(duration, handshake(profile))
        .await
        .map_err(|_| failure("NETCONF_CONNECT_TIMEOUT", "NETCONF 连接超时", Value::Null))?
}

async fn handshake(p: &Value) -> Result<Connection> {
    let host = string(p, "host");
    let user = string(p, "username");
    let port = u16::try_from(p["port"].as_u64().unwrap_or(DEFAULT_PORT.into()))?;
    ensure!(
        !host.is_empty() && !user.is_empty() && port != 0,
        "NETCONF 连接参数不完整"
    );
    let expected = string(p, "hostKeyFingerprint");
    if expected.is_empty() && p["hostKeyPolicy"] == "strict" {
        return Err(failure(
            "NETCONF_HOST_VERIFICATION_REQUIRED",
            "严格主机密钥校验需要预先配置指纹",
            Value::Null,
        ));
    }
    ensure!(
        expected.is_empty() || !expected.trim_end_matches('=').is_empty(),
        "无效主机密钥指纹"
    );
    let observed = Arc::new(Mutex::new(String::new()));
    let pin = Pin {
        expected: expected.into(),
        observed: observed.clone(),
    };
    let interval = p["keepaliveInterval"].as_u64().unwrap_or(30000);
    let config = client::Config {
        keepalive_interval: (interval > 0).then(|| Duration::from_millis(interval)),
        keepalive_max: p["keepaliveCountMax"].as_u64().unwrap_or(3) as usize,
        ..Default::default()
    };
    let result = client::connect(Arc::new(config), (host, port), pin).await;
    let fingerprint = observed.lock().unwrap().clone();
    let mut ssh = match result {
        Err(russh::Error::UnknownKey) if !fingerprint.is_empty() => {
            return Err(failure(
                "NETCONF_HOST_KEY_MISMATCH",
                "设备 Host Key 指纹已变化，请核对新指纹后确认更新",
                json!({
                    "profileId":p["id"],"host":host,"port":port,"expectedFingerprint":expected,"observedFingerprint":fingerprint
                }),
            ))
        }
        other => other?,
    };
    let authenticated = match string(p, "authMethod") {
        "agent" => agent_login(&mut ssh, user).await?,
        "privateKey" => {
            let private = p["privateKey"].as_str().unwrap_or_default();
            ensure!(
                !private.is_empty() && private.len() <= MAX_KEY_BYTES,
                "SSH 私钥为空或超过 1 MiB"
            );
            let key =
                decode_secret_key(private, p["passphrase"].as_str().filter(|s| !s.is_empty()))
                    .map_err(|_| anyhow::anyhow!("无法读取 SSH 私钥，请检查密钥和口令"))?;
            let hash = ssh.best_supported_rsa_hash().await?.flatten();
            ssh.authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await?
                .success()
        }
        "password" | "" => ssh
            .authenticate_password(user, p["password"].as_str().unwrap_or_default())
            .await?
            .success(),
        _ => bail!("SSH 认证方式不支持"),
    };
    ensure!(authenticated, "SSH 认证失败");
    let mut channel = ssh.channel_open_session().await?;
    channel.request_subsystem(true, "netconf").await?;
    ensure!(
        matches!(channel.wait().await, Some(ChannelMsg::Success)),
        "SSH 服务器拒绝 NETCONF 子系统"
    );
    let mut stream = channel.into_stream();
    let hello = format!(
        r#"<hello xmlns="{BASE}"><capabilities><capability>{V10}</capability><capability>{V11}</capability></capabilities></hello>"#
    );
    stream.write_all(&frame(&hello, false)?).await?;
    let mut reader = Framer::default();
    let xml = reader.read(&mut stream).await?;
    let doc = Document::parse(&xml)?;
    let root = doc.root_element();
    ensure!(
        root.has_tag_name("hello") && matches!(root.tag_name().namespace(), None | Some(BASE)),
        "设备返回了无效的 NETCONF hello"
    );
    let session_id = text(root, "session-id").context("设备没有返回 NETCONF Session ID")?;
    ensure!(session_id.parse::<u32>()? > 0, "设备 Session ID 无效");
    let caps = child(root, "capabilities").context("NETCONF hello 缺少 capabilities")?;
    let capabilities: Vec<_> = children(caps, "capability")
        .filter_map(|n| n.text())
        .map(str::trim)
        .collect();
    reader.chunked = capabilities.contains(&V11);
    ensure!(
        reader.chunked || capabilities.contains(&V10),
        "设备未声明支持 NETCONF 1.0 或 1.1"
    );
    let info = json!({"profileId":p["id"],"profileName":p["name"].as_str().unwrap_or(string(p,"id")),"host":host,"port":port,
        "hostKeyFingerprint":fingerprint,"baseVersion":if reader.chunked{"1.1"}else{"1.0"},
        "sessionId":session_id,"capabilities":capabilities,"serverCapabilities":capabilities,
        "connectedAt":now(),"disconnectedAt":null,"reconnectAttempt":0,"lastError":null,
        "capabilityDiscoveryPending":false,"capabilityDiscoveryError":null});
    Ok(Connection {
        _handle: ssh,
        stream,
        reader,
        info,
    })
}

impl Connection {
    pub async fn run(
        self,
        mut requests: mpsc::Receiver<String>,
        shared: &Weak<Shared>,
        generation: u64,
    ) -> Result<()> {
        let Self {
            _handle,
            stream,
            mut reader,
            ..
        } = self;
        let chunked = reader.chunked;
        let (mut input, mut output) = tokio::io::split(stream);
        let write = async {
            while let Some(xml) = requests.recv().await {
                output.write_all(&frame(&xml, chunked)?).await?;
            }
            Ok(())
        };
        let read = async {
            let mut expiry = None;
            loop {
                let frame = match expiry {
                    Some(wait) => timeout(wait, reader.read(&mut input))
                        .await
                        .ok()
                        .transpose()?,
                    None => Some(reader.read(&mut input).await?),
                };
                let Some(xml) = frame else {
                    let Some(shared) = shared.upgrade() else {
                        return Ok(());
                    };
                    let mut state = shared.state.lock().unwrap();
                    if state.generation != generation {
                        return Ok(());
                    }
                    expiry = state.expire_subscriptions();
                    continue;
                };
                let (xml, envelope) = if xml.len() > INLINE_REPLY_BYTES {
                    tokio::task::spawn_blocking(move || {
                        let envelope = rpc::compact_envelope(&xml)?;
                        anyhow::Ok((xml, envelope))
                    })
                    .await??
                } else {
                    (xml, None)
                };
                let Some(shared) = shared.upgrade() else {
                    return Ok(());
                };
                let mut state = shared.state.lock().unwrap();
                if state.generation != generation {
                    return Ok(());
                }
                state.receive(xml, envelope)?;
                expiry = state.expire_subscriptions();
            }
        };
        tokio::select! {
            result=write=>result,
            result=read=>result,
        }
    }

    pub async fn close_test(mut self) {
        let xml = format!(r#"<rpc xmlns="{BASE}" message-id="1"><close-session/></rpc>"#);
        let _ = timeout(Duration::from_millis(CLOSE_TIMEOUT_MS), async {
            self.stream
                .write_all(&frame(&xml, self.reader.chunked)?)
                .await?;
            self.reader.read(&mut self.stream).await
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimiter_and_chunked_messages_survive_fragmentation_and_pipelining() {
        let mut decoder = Framer::default();
        let mut wire = frame("<hello/>", false).unwrap();
        wire.extend_from_slice(b"\n#1\n\xe6\n#2\n\xb5\x8b\n##\n");
        wire.extend(frame("<ok/>", true).unwrap());
        for boundary in 0..=wire.len() {
            let mut messages = Vec::new();
            decoder.chunked = false;
            for fragment in [&wire[..boundary], &wire[boundary..]] {
                decoder.buffer.extend_from_slice(fragment);
                while let Some(msg) = decoder.next().unwrap() {
                    messages.push(msg);
                    decoder.chunked = true;
                }
            }
            assert_eq!(messages, ["<hello/>", "测", "<ok/>"]);
        }
    }

    #[test]
    fn invalid_chunk_lengths_are_rejected_before_buffering_payloads() {
        for header in ["\n#0\n", "\n#01\n", "\n##\n", "\n#16777217\n", "\n#-1\n"] {
            let mut decoder = Framer {
                chunked: true,
                ..Framer::default()
            };
            decoder.buffer.extend_from_slice(header.as_bytes());
            assert!(decoder.next().is_err());
        }
    }
}
