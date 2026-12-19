#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_mock_client_and_pages_read_only_rows() {
        let sample = Sample::load().unwrap();
        let page = sample.page(2, 16).unwrap();
        assert_eq!(page.total, 48);
        assert_eq!(page.list.len(), 16);
        let route = &page.list[0];
        assert_eq!(route.id, 17);
        assert_eq!(route.peer_ip, "192.0.2.2");
        assert_eq!(route.peer_as, 65002);
        assert_eq!(route.as_path, "65002 65100");
        assert_eq!(route.prefix, "10.2.0.0/24");
        assert_eq!(route.next_hop, "192.0.2.2");
        assert_eq!(route.origin, "IGP");
        assert!(sample.page(4, 16).unwrap().list.is_empty());
        assert!(sample.page(0, 20).is_err());
        assert!(sample.0.execute("DELETE FROM routes", []).is_err());
    }

    #[test]
    fn rejects_truncated_attributes_and_invalid_prefixes() {
        let mut input = CAPTURE;
        take(&mut input, 1).unwrap();
        let length = u32::from_be_bytes(number(&mut input).unwrap()) as usize;
        let packet = &CAPTURE[6..length];
        for n in 0..packet.len() {
            assert!(decode_peer(&packet[..n]).is_err());
        }
        let mut bad = packet.to_vec();
        bad[packet.len() - 4] = 33;
        assert!(decode_peer(&bad).is_err());
    }
}
