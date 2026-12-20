//! Incremental TCP framing. A read may split the length prefix, a UTF-8 sequence,
//! or a delimiter, and a single connection may switch framing between messages.
const DECIMAL_RADIX: u64 = 10;
const MAX_LENGTH_DIGITS: usize = 10;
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
        let delimiter = matches!(b, b'\n' | b'\0');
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
            Mode::Prefix if b.is_ascii_digit() && self.bytes.len() < MAX_LENGTH_DIGITS => {
                self.bytes.push(b);
                return None;
            }
            Mode::Prefix if b == b' ' && !self.bytes.is_empty() => {
                let length = self
                    .bytes
                    .iter()
                    .fold(0u64, |n, digit| DECIMAL_RADIX * n + u64::from(digit - b'0'));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_framing_counts_bytes_and_preserves_embedded_delimiters() {
        let mut decoder = Decoder::new(128);
        let frames: Vec<_> = "6 中\n\0x<2>ok\r\n\n\0<3>body\0tail"
            .bytes()
            .filter_map(|b| decoder.push(b))
            .collect();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].bytes, "中\n\0x".as_bytes());
        assert_eq!(frames[1].bytes, b"<2>ok");
        assert_eq!(frames[2].bytes, b"<3>body");
        assert_eq!(decoder.finish().unwrap().bytes, b"tail");
    }

    #[test]
    fn invalid_counts_and_premature_eof_are_errors() {
        for bytes in ["0 ", "129 ", "9999999999 ", "42 short"] {
            let mut decoder = Decoder::new(128);
            let frame = bytes
                .bytes()
                .find_map(|b| decoder.push(b))
                .or_else(|| decoder.finish())
                .unwrap();
            assert!(matches!(frame.outcome, Outcome::Error(_)));
        }
    }

    #[test]
    fn discard_is_bounded_and_resumes_at_next_line() {
        let mut decoder = Decoder::new(128);
        let frames: Vec<_> = format!("{}\r\n{}\nhello\0", "x".repeat(128), "y".repeat(300))
            .bytes()
            .filter_map(|b| decoder.push(b))
            .collect();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].outcome, Outcome::Complete);
        assert_eq!(frames[1].outcome, Outcome::Truncated);
        assert_eq!(frames[1].bytes.len(), 128);
        assert_eq!(frames[2].bytes, b"hello");
        let frames: Vec<_> = (0..=MAX_TCP_FRAME)
            .filter_map(|_| decoder.push(b'x'))
            .collect();
        assert_eq!(frames.len(), 2);
        assert!(matches!(frames[1].outcome, Outcome::Error(_)));
    }
}
