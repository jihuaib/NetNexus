//! Incremental TCP framing. A read may split the length prefix, a UTF-8 sequence,
//! or a delimiter, and a single connection may switch framing between messages.
pub(crate) const MAX_TCP_FRAME: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Complete,
    Truncated,
    Error(&'static str),
}

#[derive(Debug)]
pub(crate) struct Frame {
    pub bytes: Vec<u8>,
    pub outcome: Outcome,
}

enum Mode {
    Prefix,
    Counted(usize),
    Delimited,
    Discard(usize),
}

pub(crate) struct Decoder {
    limit: usize,
    bytes: Vec<u8>,
    mode: Mode,
}

impl Decoder {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            bytes: Vec::new(),
            mode: Mode::Prefix,
        }
    }

    fn emit(&mut self, outcome: Outcome) -> Frame {
        self.mode = Mode::Prefix;
        Frame {
            bytes: std::mem::take(&mut self.bytes),
            outcome,
        }
    }

    fn end_line(&mut self) -> Option<Frame> {
        while self.bytes.last() == Some(&b'\r') {
            self.bytes.pop();
        }
        self.mode = Mode::Prefix;
        (!self.bytes.is_empty()).then(|| self.emit(Outcome::Complete))
    }

    pub fn push(&mut self, b: u8) -> Option<Frame> {
        let delimiter = matches!(b, b'\n' | 0);
        match &mut self.mode {
            Mode::Discard(size) => {
                // Do not interpret the tail of an oversized line as another log entry.
                if delimiter {
                    self.mode = Mode::Prefix;
                } else if *size == MAX_TCP_FRAME {
                    return Some(self.emit(Outcome::Error("TCP缓冲区超过限制，连接已关闭")));
                } else {
                    *size += 1;
                }
                return None;
            }
            Mode::Counted(length) => {
                self.bytes.push(b);
                if self.bytes.len() == *length {
                    return Some(self.emit(Outcome::Complete));
                }
                return None;
            }
            Mode::Prefix if b.is_ascii_digit() && self.bytes.len() < 10 => {
                self.bytes.push(b);
                return None;
            }
            Mode::Prefix if b == b' ' && !self.bytes.is_empty() => {
                let length = self
                    .bytes
                    .iter()
                    .fold(0u64, |n, digit| 10 * n + u64::from(digit - b'0'));
                if length == 0 || length > self.limit as u64 {
                    self.bytes.push(b);
                    let reason = if length == 0 {
                        "TCP octet-counting长度无效"
                    } else {
                        "TCP octet-counting长度超过单条消息限制，连接已关闭"
                    };
                    return Some(self.emit(Outcome::Error(reason)));
                }
                self.bytes.clear();
                self.mode = Mode::Counted(length as usize);
                return None;
            }
            Mode::Prefix => self.mode = Mode::Delimited,
            Mode::Delimited => {}
        }

        if delimiter {
            return self.end_line();
        }
        // Keep a possible trailing CR until we see the next byte.
        if self.bytes.len() < self.limit || (self.bytes.len() == self.limit && b == b'\r') {
            self.bytes.push(b);
            return None;
        }
        let size = self.bytes.len() + 1;
        self.bytes.truncate(self.limit);
        let frame = self.emit(Outcome::Truncated);
        self.mode = Mode::Discard(size);
        Some(frame)
    }

    pub fn finish(&mut self) -> Option<Frame> {
        match self.mode {
            Mode::Counted(_) => Some(self.emit(Outcome::Error("TCP octet-counting消息不完整"))),
            Mode::Discard(_) => None,
            _ => self.end_line(),
        }
    }
}

// Keep the original #[cfg(test)] module at its frozen path and in this scope.
include!("../../../crates/syslog/src/framing.rs");
