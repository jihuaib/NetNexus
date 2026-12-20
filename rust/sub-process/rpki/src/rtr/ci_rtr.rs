use super::{
    clients::Clients,
    history::{History, HISTORY_ENTRIES},
    wire::*,
    INTERVALS_SECONDS,
};
use crate::store::model::{Aspa, Delta, Record, Roa, RouterKey};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

fn encoder(version: u8) -> Encoder {
    Encoder {
        version,
        session_id: 0xabcd,
        legacy_aspa: false,
        intervals_seconds: INTERVALS_SECONDS,
    }
}
fn bytes(input: &str) -> Vec<u8> {
    hex::decode(input.replace(' ', "")).unwrap()
}
fn encode(encoder: Encoder, record: &Record, action: Action) -> Vec<u8> {
    let mut output = vec![];
    encoder.record(&mut output, record, action).unwrap();
    output
}

#[test]
fn rpki_pdu() {
    let reset = Header::decode([1, 2, 0, 0, 0, 0, 0, 8]).unwrap();
    assert_eq!(reset.body_bytes, 0);
    assert!(matches!(reset.request(&[]), Request::Reset { version: 1 }));
    let serial = Header::decode([2, 1, 0xab, 0xcd, 0, 0, 0, 12]).unwrap();
    assert!(matches!(
        serial.request(&42u32.to_be_bytes()),
        Request::Serial {
            version: 2,
            session_id: 0xabcd,
            serial: 42
        }
    ));
    let (v0, v1, v2) = (encoder(V0), encoder(V1), encoder(V2));
    assert_eq!(v1.cache_response(), bytes("01 03 ABCD 00000008"));
    assert_eq!(v1.cache_reset(), bytes("01 08 0000 00000008"));
    assert_eq!(v1.notify(42), bytes("01 00 ABCD 0000000C 0000002A"));
    assert_eq!(v0.end_of_data(1), bytes("00 07 ABCD 0000000C 00000001"));
    assert_eq!(
        v1.end_of_data(1),
        bytes("01 07 ABCD 00000018 00000001 00000E10 00000258 00001C20")
    );
    assert_eq!(
        v2.end_of_data(1),
        bytes("02 07 ABCD 00000018 00000001 00000E10 00000258 00001C20")
    );
    assert_eq!(
        error(V1, ErrorCode::UnsupportedVersion),
        bytes("01 0A 0004 00000010 00000000 00000000")
    );
    let v4 = Record::Roa(Roa {
        ip: "192.0.2.0".parse().unwrap(),
        mask: 24,
        max_length: 24,
        asn: 65001,
    });
    assert_eq!(
        encode(v1, &v4, Action::Announce),
        bytes("01 04 0000 00000014 01 18 18 00 C0000200 0000FDE9")
    );
    assert_eq!(
        encode(v1, &v4, Action::Withdraw),
        bytes("01 04 0000 00000014 00 18 18 00 C0000200 0000FDE9")
    );
    let v6 = Record::Roa(Roa {
        ip: "2001:db8::".parse().unwrap(),
        mask: 32,
        max_length: 64,
        asn: 65001,
    });
    assert_eq!(
        encode(v1, &v6, Action::Announce),
        bytes("01 06 0000 00000020 01 20 40 00 20010db8000000000000000000000000 0000FDE9")
    );
    let key = Record::RouterKey(RouterKey {
        ski: bytes("0123456789ABCDEF0123456789ABCDEF01234567")
            .try_into()
            .unwrap(),
        spki: bytes("AABBCCDD"),
        asn: 65001,
    });
    assert!(encode(v0, &key, Action::Announce).is_empty());
    assert_eq!(
        encode(v1, &key, Action::Announce),
        bytes("01 09 0100 00000024 0123456789ABCDEF0123456789ABCDEF01234567 0000FDE9 AABBCCDD")
    );
    let original = Aspa {
        customer_asn: 65000,
        provider_asns: vec![65001, 65002],
        afi_flags: 3,
    };
    let aspa = Record::Aspa(original.clone());
    assert!(encode(v1, &aspa, Action::Announce).is_empty());
    assert_eq!(
        encode(v2, &aspa, Action::Announce),
        bytes("02 0B 0100 00000014 0000FDE8 0000FDE9 0000FDEA")
    );
    assert_eq!(
        encode(v2, &aspa, Action::Withdraw),
        bytes("02 0B 0000 0000000C 0000FDE8")
    );
    let legacy = Encoder {
        legacy_aspa: true,
        ..v2
    };
    assert_eq!(encode(legacy,&aspa,Action::Announce),bytes("02 0B 0000 00000018 0100 0002 0000FDE8 0000FDE9 0000FDEA 02 0B 0000 00000018 0101 0002 0000FDE8 0000FDE9 0000FDEA"));
    let empty = Aspa {
        customer_asn: 65000,
        provider_asns: vec![],
        afi_flags: 1,
    };
    let replacement = Delta::Replace(original, empty.clone());
    let mut data = vec![];
    legacy.delta(&mut data, &replacement).unwrap();
    assert_eq!(
        data,
        bytes("02 0B 0000 00000010 0100 0000 0000FDE8 02 0B 0000 00000010 0001 0000 0000FDE8")
    );
    data.clear();
    v2.delta(&mut data, &replacement).unwrap();
    assert_eq!(data, bytes("02 0B 0100 0000000C 0000FDE8"));
    let oversize = Record::Aspa(Aspa {
        provider_asns: vec![65001; MAX_LEGACY_PROVIDER_ASNS + 1],
        ..empty
    });
    assert!(legacy
        .record(&mut vec![], &oversize, Action::Announce)
        .is_err());
    assert_eq!(
        encode(v2, &oversize, Action::Announce).len(),
        12 + 65536 * 4
    );

    let change = Delta::Announce(v4);
    let mut history = History::new(u32::MAX);
    history.publish(0, Some(change.clone()));
    assert_eq!(history.since(u32::MAX).unwrap().1.len(), 1);
    for serial in 1..=HISTORY_ENTRIES as u32 {
        history.publish(serial, Some(change.clone()));
    }
    assert!(history.since(u32::MAX).is_none());
    assert_eq!(history.since(0).unwrap().1.len(), HISTORY_ENTRIES);
    assert!(history.publish(HISTORY_ENTRIES as u32 + 1, None));
    assert!(history.since(0).is_none());
}

#[test]
fn rpki_tcp_auth_forward() {
    for len in [0u32, 7, 16 * 1024 * 1024 + 1] {
        let mut raw = [1, 2, 0, 0, 0, 0, 0, 0];
        raw[4..].copy_from_slice(&len.to_be_bytes());
        assert!(Header::decode(raw).is_none());
    }
    let log = Arc::new(Mutex::new(vec![]));
    let events = log.clone();
    let clients = Clients::new(Arc::new(move |v| events.lock().unwrap().push(v)));
    let profile = json!({"id":"lab","name":"test","peer":"192.0.2.0/24","keys":[{"key":"private-test-secret"}]});
    let local = "127.0.0.1:8282".parse().unwrap();
    let peer = "192.0.2.9:10001".parse().unwrap();
    for (mode, field) in [("tcp-ao", "tcpAoProfileId"), ("tcp-md5", "tcpMd5ProfileId")] {
        let previous =
            clients.register(local, peer, mode, Some(&profile), CancellationToken::new());
        previous.negotiated(2);
        let next = clients.register(local, peer, mode, Some(&profile), CancellationToken::new());
        assert!(previous.cancel.is_cancelled());
        drop(previous);
        let active = clients.list();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0][field], "lab");
        assert_eq!(active[0]["protocolVersion"], 0);
        assert_eq!(active[0]["remoteIp"], "192.0.2.9");
        assert_eq!(active[0]["remotePort"], 10001);
        assert_eq!(active[0]["authentication"], mode);
        assert!(!active[0].to_string().contains("private-test-secret"));
        drop(next);
        assert!(clients.list().is_empty());
        let mut log = log.lock().unwrap();
        assert_eq!(
            log.iter()
                .map(|v| v["opType"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["add", "update", "delete", "add", "delete"]
        );
        assert!(!serde_json::to_string(&*log)
            .unwrap()
            .contains("private-test-secret"));
        log.clear();
    }
}
