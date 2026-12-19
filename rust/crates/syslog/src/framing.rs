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
