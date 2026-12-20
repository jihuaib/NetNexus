use super::telnet;
use super::tree::{token_end, Suggestions};
use std::{collections::VecDeque, fmt::Write, sync::Arc};

const CTRL_C: u8 = 3;
const CTRL_D: u8 = 4;
const BACKSPACE: u8 = 8;
const ESCAPE: u8 = 27;
const DELETE: u8 = 127;
const HISTORY_LINES: usize = 100;

// Allow the full XML route-key limit plus its enclosing command.
const MAX_LINE: usize = 262_144 + 1024;
const HISTORY_BYTES: usize = 1024 * 1024;
const CLEAR: &str = "\r\x1b[2K";

#[derive(Default)]
enum Input {
    #[default]
    Data,
    Iac,
    Option,
    Subnegotiation,
    SubIac,
    Escape,
    Csi,
}

struct Cycle {
    line: String,
    cursor: usize,
    next: usize,
}

#[derive(Default)]
pub(super) struct Editor {
    input: Input,
    ignore_lf: bool,
    line: String,
    cursor: usize,
    overflow: bool,
    cycle: Option<Cycle>,
    history: VecDeque<Arc<str>>,
    index: Option<usize>,
}

pub(super) enum Action {
    None,
    Close,
    Submit(String),
    Assist { tab: bool },
    Advance,
    Cancel,
}

impl Editor {
    pub fn remember(&mut self, command: Arc<str>) {
        self.history.push_back(command);
        while self.history.len() > HISTORY_LINES
            || self.history.iter().map(|s| s.len()).sum::<usize>() > HISTORY_BYTES
        {
            self.history.pop_front();
        }
    }

    fn render(&self, prompt: &str, output: &mut String) {
        output.push_str(prompt);
        output.push(' ');
        output.push_str(&self.line);
        if self.cursor != self.line.len() {
            let _ = write!(output, "\x1b[{}D", self.line.len() - self.cursor);
        }
    }

    fn recall(&mut self, up: bool) {
        self.index = if up {
            Some(self.index.unwrap_or(self.history.len()).saturating_sub(1))
        } else {
            self.index
                .map(|i| i + 1)
                .filter(|i| *i < self.history.len())
        };
        self.line = self
            .index
            .map(|i| self.history[i].to_string())
            .unwrap_or_default();
        self.cursor = self.line.len();
    }

    pub fn prefix(&self) -> &str {
        match &self.cycle {
            Some(cycle) => &cycle.line[..cycle.cursor],
            None => &self.line[..self.cursor],
        }
    }

    pub fn assist(
        &mut self,
        tab: bool,
        extra_tabs: usize,
        suggestions: Suggestions,
        prompt: &str,
        output: &mut String,
    ) {
        if tab && !suggestions.candidates.is_empty() {
            let mut cycle = self.cycle.take().unwrap_or_else(|| Cycle {
                line: self.line.clone(),
                cursor: self.cursor,
                next: 0,
            });
            let count = suggestions.candidates.len();
            let index = (cycle.next + extra_tabs) % count;
            let candidate = &suggestions.candidates[index];
            let end = token_end(&cycle.line, suggestions.start);
            let suffix = &cycle.line[end..];
            let space = count == 1 && !suffix.starts_with(' ');
            let length = suggestions.start + candidate.len() + usize::from(space);
            if length + suffix.len() <= MAX_LINE {
                self.line.clear();
                self.line.push_str(&cycle.line[..suggestions.start]);
                self.line.push_str(candidate);
                if space {
                    self.line.push(' ');
                }
                self.cursor = length;
                self.line.push_str(suffix);
                self.index = None;
                if count > 1 {
                    cycle.next = (index + 1) % count;
                    self.cycle = Some(cycle);
                }
            }
        } else {
            self.cycle = None;
        }
        output.push_str("\r\n");
        output.push_str(&suggestions.text);
        if !tab {
            output.push_str(CLEAR);
        }
        self.render(prompt, output);
    }

    // Negotiation may span reads or occur in the middle of a command.
    fn telnet(&mut self, byte: u8) -> bool {
        use Input::*;
        self.input = match self.input {
            Iac => match byte {
                telnet::WILL | telnet::WONT | telnet::DO | telnet::DONT => Option,
                telnet::SB => Subnegotiation,
                _ => Data,
            },
            Option => Data,
            Subnegotiation if byte == telnet::IAC => SubIac,
            SubIac if byte == telnet::SE => Data,
            Subnegotiation | SubIac => Subnegotiation,
            _ if byte == telnet::IAC => Iac,
            _ => return false,
        };
        true
    }

    pub fn feed(&mut self, byte: u8, paging: bool, prompt: &str, output: &mut String) -> Action {
        if self.telnet(byte) {
            return Action::None;
        }
        if std::mem::take(&mut self.ignore_lf) && matches!(byte, b'\0' | b'\n') {
            return Action::None;
        }
        self.ignore_lf = byte == b'\r';
        if paging {
            match byte {
                b'\n' | b'\r' | b' ' => {
                    output.push_str(CLEAR);
                    return Action::Advance;
                }
                CTRL_C | b'q' | b'Q' => {
                    output.push_str(CLEAR);
                    output.push_str(if byte == CTRL_C { "^C\r\n" } else { "\r\n" });
                    return Action::Cancel;
                }
                _ => return Action::None,
            }
        }
        if byte != b'\t' {
            self.cycle = None;
        }
        if self.overflow && !matches!(byte, CTRL_C | b'\n' | b'\r') {
            return Action::None;
        }
        match std::mem::take(&mut self.input) {
            Input::Escape => {
                if byte == b'[' {
                    self.input = Input::Csi;
                }
                return Action::None;
            }
            Input::Csi => match byte {
                b'A' if !self.history.is_empty() => self.recall(true),
                b'B' if self.index.is_some() => self.recall(false),
                b'C' if self.cursor < self.line.len() => {
                    self.cursor += 1;
                    output.push_str("\x1b[C");
                    return Action::None;
                }
                b'D' if self.cursor > 0 => {
                    self.cursor -= 1;
                    output.push_str("\x1b[D");
                    return Action::None;
                }
                _ => return Action::None,
            },
            _ => match byte {
                ESCAPE => {
                    self.input = Input::Escape;
                    return Action::None;
                }
                CTRL_C | b'\n' | b'\r' => {
                    self.cursor = 0;
                    self.index = None;
                    let overflow = std::mem::take(&mut self.overflow);
                    let line = std::mem::take(&mut self.line);
                    if byte == CTRL_C {
                        output.push_str("^C\r\n");
                    } else if overflow {
                        output.push_str("\r\nError: Command too long.\r\n");
                    } else {
                        output.push_str("\r\n");
                        return Action::Submit(line);
                    }
                    return Action::Cancel;
                }
                CTRL_D if self.line.is_empty() => return Action::Close,
                BACKSPACE | DELETE if self.cursor > 0 => {
                    self.cursor -= 1;
                    self.line.remove(self.cursor);
                }
                b'\t' | b'?' => return Action::Assist { tab: byte == b'\t' },
                b' '..=b'~' => {
                    if self.line.len() >= MAX_LINE {
                        self.overflow = true;
                        return Action::None;
                    }
                    self.index = None;
                    self.line.insert(self.cursor, byte as char);
                    self.cursor += 1;
                    if self.cursor == self.line.len() {
                        output.push(byte as char);
                        return Action::None;
                    }
                }
                _ => return Action::None,
            },
        }
        output.push_str(CLEAR);
        self.render(prompt, output);
        Action::None
    }
}
