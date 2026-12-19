//! TFTP packet formats and RFC 2347/2348/2349 option negotiation.
use serde::Serialize;
use std::ops::RangeInclusive;

pub const DEFAULT_BLOCK_SIZE: usize = 512;
pub const BLOCK_SIZES: RangeInclusive<usize> = 8..=65464;
pub const DATA: u16 = 3;
pub const ACK: u16 = 4;
pub const ERROR: u16 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy)]
#[repr(u16)]
pub enum Error {
    Busy = 0,
    Missing = 1,
    Access = 2,
    Full = 3,
    Illegal = 4,
    UnknownTid = 5,
    Options = 8,
}

impl Error {
    pub fn packet(self) -> Vec<u8> {
        let message = match self {
            Self::Busy => "Server busy",
            Self::Missing => "File not found",
            Self::Access => "Access violation",
            Self::Full => "Disk full",
            Self::Illegal => "Illegal TFTP operation",
            Self::UnknownTid => "Unknown transfer ID",
            Self::Options => "Invalid TFTP option",
        };
        let mut result = header(ERROR, self as u16).to_vec();
        result.extend_from_slice(message.as_bytes());
        result.push(0);
        result
    }
}

pub fn header(opcode: u16, block: u16) -> [u8; 4] {
    let [a, b] = opcode.to_be_bytes();
    let [c, d] = block.to_be_bytes();
    [a, b, c, d]
}

pub struct Request {
    pub direction: Direction,
    pub filename: String,
    pub mode: String,
    pub block_size: Option<usize>,
    pub timeout: Option<u8>,
    pub tsize: Option<u64>,
}

impl Request {
    pub fn parse(packet: &[u8], block_limit: usize) -> Result<Self, Error> {
        // RFC 2347 limits the entire request to 512 octets, even for large DATA blocks.
        if packet.len() > 512 {
            return Err(Error::Illegal);
        }
        let direction = match packet {
            [0, 1, ..] => Direction::Read,
            [0, 2, ..] => Direction::Write,
            _ => return Err(Error::Illegal),
        };
        let fields = packet[2..].strip_suffix(&[0]).ok_or(Error::Illegal)?;
        let mut fields = std::str::from_utf8(fields)
            .map_err(|_| Error::Illegal)?
            .split('\0');
        let filename = fields
            .next()
            .filter(|s| !s.is_empty())
            .ok_or(Error::Illegal)?;
        let mode = fields.next().ok_or(Error::Illegal)?.to_ascii_lowercase();
        if !matches!(mode.as_str(), "octet" | "netascii") {
            return Err(Error::Illegal);
        }
        let mut request = Self {
            direction,
            filename: filename.to_owned(),
            mode,
            block_size: None,
            timeout: None,
            tsize: None,
        };
        while let Some(name) = fields.next() {
            let value = fields.next().ok_or(Error::Options)?;
            match name.to_ascii_lowercase().as_str() {
                "blksize" => {
                    let size = value.parse().map_err(|_| Error::Options)?;
                    if request.block_size.is_some() || !BLOCK_SIZES.contains(&size) {
                        return Err(Error::Options);
                    }
                    request.block_size = Some(size.min(block_limit));
                }
                "timeout" => {
                    let timeout = value.parse().map_err(|_| Error::Options)?;
                    if timeout == 0 || request.timeout.replace(timeout).is_some() {
                        return Err(Error::Options);
                    }
                }
                "tsize" => {
                    let size = value.parse().map_err(|_| Error::Options)?;
                    if request.tsize.replace(size).is_some() {
                        return Err(Error::Options);
                    }
                }
                "" => return Err(Error::Options),
                _ => {} // Unsupported options are omitted from the OACK.
            }
        }
        Ok(request)
    }

    pub fn oack(&self, size: u64) -> Option<Vec<u8>> {
        let mut packet = vec![0, 6];
        if let Some(n) = self.block_size {
            packet.extend_from_slice(format!("blksize\0{n}\0").as_bytes());
        }
        if let Some(n) = self.timeout {
            packet.extend_from_slice(format!("timeout\0{n}\0").as_bytes());
        }
        if self.tsize.is_some() {
            packet.extend_from_slice(format!("tsize\0{size}\0").as_bytes());
        }
        (packet.len() > 2).then_some(packet)
    }
}
