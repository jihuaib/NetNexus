//! The initial hello always uses the NETCONF 1.0 delimiter. A client can
//! pipeline its first chunked RPC into the very same SSH packet.
use anyhow::{ensure, Result};
use bytes::{Buf, BytesMut};
use roxmltree::Document;

const MAX_MESSAGE: usize = 8 * 1024 * 1024;
const DELIMITER: &[u8] = b"]]>]]>";
const CHUNK_PREFIX: &[u8] = b"\n#";
const CHUNK_END: &[u8] = b"\n##\n";
const MAX_HEADER: usize = 14;
const V10: &str = "urn:ietf:params:netconf:base:1.0";
const V11: &str = "urn:ietf:params:netconf:base:1.1";

#[derive(Default)]
pub(super) struct Framer {
    buffer: BytesMut,
    search_from: usize,
    message: Vec<u8>,
    chunked: bool,
}
impl Framer {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    pub fn negotiate(&mut self, hello: &str) -> Result<&'static str> {
        let document = Document::parse(hello)?;
        let root = document.root_element();
        ensure!(
            root.tag_name().name() == "hello",
            "expected NETCONF client hello"
        );
        let mut supported = root
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "capability")
            .filter_map(|n| n.text())
            .map(str::trim);
        self.chunked = supported.clone().any(|c| c.starts_with(V11));
        ensure!(
            self.chunked || supported.any(|c| c.starts_with(V10)),
            "client advertises no supported NETCONF base"
        );
        Ok(if self.chunked { "1.1" } else { "1.0" })
    }

    pub fn next(&mut self) -> Result<Option<String>> {
        if !self.chunked {
            let pos = self.buffer[self.search_from..]
                .windows(DELIMITER.len())
                .position(|w| w == DELIMITER);
            let Some(end) = pos.map(|p| p + self.search_from) else {
                self.search_from = self.buffer.len().saturating_sub(DELIMITER.len() - 1);
                ensure!(self.search_from <= MAX_MESSAGE, "NETCONF message too large");
                return Ok(None);
            };
            ensure!(end <= MAX_MESSAGE, "NETCONF message too large");
            let msg = self.buffer.split_to(end);
            self.buffer.advance(DELIMITER.len());
            self.search_from = 0;
            return Ok(Some(String::from_utf8(msg.to_vec())?));
        }
        while self.buffer.len() >= CHUNK_END.len() {
            if self.buffer.starts_with(CHUNK_END) {
                ensure!(!self.message.is_empty(), "expected chunk data");
                self.buffer.advance(CHUNK_END.len());
                return Ok(Some(String::from_utf8(std::mem::take(&mut self.message))?));
            }
            ensure!(
                self.buffer.starts_with(CHUNK_PREFIX),
                "expected NETCONF 1.1 chunk"
            );
            let start = CHUNK_PREFIX.len();
            let Some(n) = self.buffer[start..].iter().position(|&b| b == b'\n') else {
                ensure!(self.buffer.len() < MAX_HEADER, "invalid chunk length");
                break;
            };
            let header_len = start + n + 1;
            let digits = &self.buffer[start..start + n];
            ensure!(
                header_len <= MAX_HEADER
                    && !digits.is_empty()
                    && digits[0] != b'0'
                    && digits.iter().all(u8::is_ascii_digit),
                "invalid chunk length"
            );
            let length = std::str::from_utf8(digits)?.parse::<u32>()? as usize;
            ensure!(
                length <= MAX_MESSAGE - self.message.len(),
                "NETCONF message too large"
            );
            if self.buffer.len() < header_len + length {
                break;
            }
            self.buffer.advance(header_len);
            self.message
                .extend_from_slice(&self.buffer.split_to(length));
        }
        Ok(None)
    }
}

pub(super) fn frame(xml: &str, version: &str) -> Vec<u8> {
    if version == "1.1" {
        format!("\n#{}\n{xml}\n##\n", xml.len()).into_bytes()
    } else {
        [xml.as_bytes(), DELIMITER].concat()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_and_first_rpc_can_share_an_ssh_packet() {
        for (capability, version) in [(V10, "1.0"), (V11, "1.1")] {
            let hello = format!(
                "<hello><capabilities><capability>{capability}</capability></capabilities></hello>"
            );
            let rpc = "<rpc><get/></rpc>";
            let bytes = [
                frame(&hello, "1.0"),
                frame(rpc, version),
                frame(rpc, version),
            ]
            .concat();
            for split in 0..=bytes.len() {
                let mut stream = Framer::default();
                let mut messages = Vec::new();
                for fragment in [&bytes[..split], &bytes[split..]] {
                    stream.push(fragment);
                    while let Some(message) = stream.next().unwrap() {
                        if messages.is_empty() {
                            assert_eq!(stream.negotiate(&message).unwrap(), version);
                        }
                        messages.push(message);
                    }
                }
                assert_eq!(messages, [hello.as_str(), rpc, rpc]);
            }
        }
    }

    #[test]
    fn chunk_lengths_are_bytes_and_limits_apply_to_the_entire_message() {
        let mut stream = Framer {
            chunked: true,
            ..Default::default()
        };
        let chunks = "\n#3\n网\n#3\n络\n##\n";
        for byte in chunks.as_bytes() {
            stream.push(&[*byte]);
        }
        assert_eq!(stream.next().unwrap().as_deref(), Some("网络"));
        for invalid in ["\n##\n", "\n#0\n", "\n#03\nabc", "\n#1\nx\n#8388608\n"] {
            let mut stream = Framer {
                chunked: true,
                ..Default::default()
            };
            stream.push(invalid.as_bytes());
            assert!(stream.next().is_err());
        }
    }
}
