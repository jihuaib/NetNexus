//! Parse the same header fields as the desktop Syslog viewer, borrowing the packet text.
use std::borrow::Cow;

const FACILITIES: [&str; 24] = [
    "kernel", "user", "mail", "daemon", "auth", "syslog", "lpr", "news", "uucp", "clock",
    "authpriv", "ftp", "ntp", "audit", "alert", "clock2", "local0", "local1", "local2", "local3",
    "local4", "local5", "local6", "local7",
];
const SEVERITIES: [&str; 8] = [
    "emergency",
    "alert",
    "critical",
    "error",
    "warning",
    "notice",
    "info",
    "debug",
];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Debug)]
pub(crate) struct Parsed<'a> {
    pub raw: &'a str,
    pub priority: Option<u16>,
    pub facility: Option<usize>,
    pub severity: Option<usize>,
    pub format: &'static str,
    pub version: Option<u16>,
    pub timestamp: Cow<'a, str>,
    pub hostname: &'a str,
    pub app: &'a str,
    pub proc_id: &'a str,
    pub msg_id: &'a str,
    pub structured: &'a str,
    pub tag: &'a str,
    pub message: &'a str,
    pub error: &'static str,
}

impl<'a> Parsed<'a> {
    pub fn raw(raw: &'a str, error: &'static str) -> Self {
        Self {
            raw,
            priority: None,
            facility: None,
            severity: None,
            format: "RAW",
            version: None,
            timestamp: Cow::Borrowed("-"),
            hostname: "-",
            app: "-",
            proc_id: "-",
            msg_id: "-",
            structured: "-",
            tag: "-",
            message: raw,
            error,
        }
    }

    pub fn facility_name(&self) -> &'static str {
        self.facility.map_or("-", |index| FACILITIES[index])
    }

    pub fn severity_name(&self) -> &'static str {
        self.severity.map_or("-", |index| SEVERITIES[index])
    }

    fn rfc5424(&mut self, version: u16, mut rest: &'a str) {
        self.format = "RFC5424";
        let mut fields = ["-"; 5];
        for field in &mut fields {
            let Some(value) = token(&mut rest) else {
                self.error = "RFC5424字段不足";
                return;
            };
            *field = value;
        }
        self.version = Some(version);
        self.timestamp = Cow::Borrowed(fields[0]);
        self.hostname = fields[1];
        self.app = fields[2];
        self.proc_id = fields[3];
        self.msg_id = fields[4];
        self.message = rest;
        if let Some(body) = rest.strip_prefix('-') {
            self.message = body.trim_start();
        } else if rest.starts_with('[') {
            if let Some((structured, body)) = structured_data(rest) {
                self.structured = structured;
                self.message = body;
            } else {
                self.error = "RFC5424结构化数据不完整";
            }
        } else if !rest.is_empty() {
            self.error = "RFC5424结构化数据缺失";
        }
    }

    fn rfc3164(&mut self, month: &str, mut rest: &'a str) {
        let (Some(day), Some(time)) = (token(&mut rest), token(&mut rest)) else {
            return;
        };
        if !digits(day, 2)
            || (day.len() == 2 && day.as_bytes()[0] > b'3')
            || time.len() != 8
            || !time.bytes().enumerate().all(|(i, byte)| match i {
                2 | 5 => byte == b':',
                _ => byte.is_ascii_digit(),
            })
        {
            return;
        }
        self.format = "RFC3164";
        self.timestamp = Cow::Owned(format!("{month} {day} {time}"));
        self.hostname = token(&mut rest).unwrap_or("-");
        self.message = rest;
        let Some((label, body)) = rest.split_once(':') else {
            return;
        };
        let (tag, pid) = match label.split_once('[') {
            Some((tag, suffix)) => {
                let Some(pid) = suffix.strip_suffix(']').filter(|pid| digits(pid, 10)) else {
                    return;
                };
                (tag, pid)
            }
            None => (label, "-"),
        };
        if (1..=64).contains(&tag.len())
            && tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
        {
            self.tag = tag;
            self.app = tag;
            self.proc_id = pid;
            self.message = body.trim_start();
        }
    }
}

fn token<'a>(rest: &mut &'a str) -> Option<&'a str> {
    if rest.is_empty() {
        return None;
    }
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (field, tail) = rest.split_at(end);
    *rest = tail.trim_start();
    Some(field)
}

fn digits(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

// Scan only ASCII delimiters, so each slice boundary is also a UTF-8 boundary.
fn structured_data(text: &str) -> Option<(&str, &str)> {
    let mut rest = text;
    while let Some(element) = rest.strip_prefix('[') {
        let mut escaped = false;
        let end = element.bytes().position(|b| {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b']' {
                return true;
            }
            false
        })?;
        rest = element[end + 1..].trim_start_matches(' ');
    }
    Some((
        text[..text.len() - rest.len()].trim_end(),
        rest.trim_start(),
    ))
}

pub(crate) fn parse(input: &str) -> Parsed<'_> {
    let text = input
        .strip_prefix('\u{feff}')
        .unwrap_or(input)
        .trim_end_matches('\0');
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    let Some((pri, rest)) = text.strip_prefix('<').and_then(|s| s.split_once('>')) else {
        return Parsed::raw(text, "缺少PRI字段");
    };
    if !digits(pri, 3) {
        return Parsed::raw(text, "缺少PRI字段");
    }
    let priority = pri.parse::<u16>().expect("up to three decimal digits");
    let mut result = Parsed::raw(text, "");
    result.priority = Some(priority);
    if priority <= 191 {
        result.facility = Some(usize::from(priority / 8));
        result.severity = Some(usize::from(priority % 8));
    } else {
        result.error = "PRI范围应为0-191";
    }
    result.message = rest;
    if let Some((first, after)) = rest.split_once(char::is_whitespace) {
        if digits(first, 3) {
            if let Ok(version @ 1..) = first.parse::<u16>() {
                result.rfc5424(version, after.trim_start());
            }
        } else if MONTHS.contains(&first) {
            result.rfc3164(first, after.trim_start());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bsd_tag_and_timestamp() {
        let message = parse("\u{feff}<34>Oct  1 22:14:15 mymachine su[123]: 密码错误\r\n\0");
        assert_eq!(message.format, "RFC3164");
        assert_eq!(message.timestamp, "Oct 1 22:14:15");
        assert_eq!(message.hostname, "mymachine");
        assert_eq!(message.app, "su");
        assert_eq!(message.proc_id, "123");
        assert_eq!(message.message, "密码错误");
        assert_eq!(message.facility_name(), "auth");
        assert_eq!(message.severity_name(), "critical");
        assert_eq!(
            parse("<13>Jun 13 08:00:01 host app: hello\n").message,
            "hello"
        );
        assert_eq!(parse("<13>Jul 12 bad-time host app: hi").format, "RAW");
    }

    #[test]
    fn modern_structured_data() {
        let parsed = parse(
            r#"<165>1 2003-10-11T22:14:15.003Z host app 8710 ID47 [x p="a\]b"][y v="三"] hello"#,
        );
        assert_eq!(parsed.format, "RFC5424");
        assert_eq!(parsed.version, Some(1));
        assert_eq!(parsed.hostname, "host");
        assert_eq!(parsed.proc_id, "8710");
        assert_eq!(parsed.msg_id, "ID47");
        assert_eq!(parsed.facility_name(), "local4");
        assert_eq!(parsed.severity_name(), "notice");
        assert_eq!(parsed.structured, r#"[x p="a\]b"][y v="三"]"#);
        assert_eq!(parsed.message, "hello");
        assert_eq!(
            parse("<14>1 - h app - - - service started").message,
            "service started"
        );
    }

    #[test]
    fn malformed_headers_still_have_details() {
        assert_eq!(parse("plain").error, "缺少PRI字段");
        assert_eq!(parse("<999>body").error, "PRI范围应为0-191");
        assert_eq!(parse("<13>1 short").error, "RFC5424字段不足");
        assert_eq!(
            parse("<14>1 - h a - - invalid").error,
            "RFC5424结构化数据缺失"
        );
        assert_eq!(
            parse("<14>1 - h a - - [a][b").error,
            "RFC5424结构化数据不完整"
        );
        assert_eq!(parse("<191>raw").facility_name(), "local7");
        assert_eq!(parse("<191>raw").severity_name(), "debug");
    }
}
