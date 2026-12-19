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
