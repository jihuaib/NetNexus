//! Byte-for-byte checks against the original generators. The only variable
//! fields in these fixtures are timestamps. No device or service is required.
use netnexus_bgp_codec::{afi, mrt, IPV4_LEN, IPV6_LEN};
use netnexus_bmp_codec as bmp;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    net::{Ipv4Addr, TcpListener},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const LAB: &str = env!("CARGO_BIN_EXE_netnexus-lab");

fn seconds() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as u32
}

fn bmp_case(command: &str, args: &[&str], count: usize, expected: &str) -> String {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    // These are small bounded samples. The child closes after writing.
    let start = seconds();
    let output = Command::new(LAB)
        .arg(command)
        .args(args)
        .args(["--port", &port, "--interval", "0", "--once"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let end = seconds();
    listener.set_nonblocking(true).unwrap();
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut data = Vec::new();
    stream.read_to_end(&mut data).unwrap();
    let mut rest = data.as_mut_slice();
    let mut frames = 0;
    while !rest.is_empty() {
        let len = bmp::frame_length(rest).unwrap();
        let (frame, tail) = rest.split_at_mut(len);
        if frame[bmp::TYPE_OFFSET] != bmp::message::INITIATION {
            let peer = &mut frame[bmp::HEADER_LEN..bmp::PEER_BODY_OFFSET];
            let time = &mut peer[bmp::peer_field::SECONDS];
            let stamp = u32::from_be_bytes(time.try_into().unwrap());
            assert!((start..=end).contains(&stamp));
            time.copy_from_slice(&1_700_000_000u32.to_be_bytes());
        }
        frames += 1;
        rest = tail;
    }
    assert_eq!(frames, count);
    assert_eq!(hex::encode(Sha256::digest(data)), expected);
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn original_bmp_samples_and_dynamic_route_counts() {
    let full = bmp_case(
        "bmp",
        &["--no-dump-packets"],
        130,
        "48cb11f52867a8f28f0b8de17dedf24a95e165748d9efb651ea7793ed872a065",
    );
    assert!(full.contains("sent ipv4-route-25 (112 bytes)"));
    assert!(full.ends_with("BMP mock connection closed\n"));
    let single = bmp_case(
        "mock:bmp",
        &["--routes", "1"],
        84,
        "e2454ebca053e4e475fe1e8e0e6dfc7ae40025b388095c185f30c608e1ed3c01",
    );
    assert!(single.contains("sent initiation (57 bytes)\n04 00 00 00 39 04"));
    assert!(single.contains("sent add-path-route-5"));
    assert!(single.contains("sent loc-rib-route-8"));
    let history = bmp_case(
        "bmp",
        &["--scenario", "non-ip-lifecycle", "--no-dump-packets"],
        20,
        "c7e8a995552b63cca0fb90f96bec6ebb07b3820d910ba7c8fbcdb898501db4f2",
    );
    assert!(history.contains("sent non-ip-lifecycle-flowspec-withdraw"));
}

#[test]
fn scale_matches_remainder_withdraw_and_empty_table_cases() {
    let sample = bmp_case(
        "bmp:scale",
        &[
            "--peers",
            "2",
            "--routes",
            "11",
            "--loc-rib-routes",
            "3",
            "--batch",
            "2",
            "--withdraw-percent",
            "50",
        ],
        43,
        "306895664ff8a1df9b83cbd7db26e82d5227b8cf1318da9832dd5a8d2cf80e9c",
    );
    assert!(sample.contains("done: 20 route NLRIs"));
    let empty = bmp_case(
        "mock:bmp:scale",
        &["--peers", "1", "--routes", "1", "--loc-rib-routes", "0"],
        13,
        "e0a02532c490e200bc98c8ca145b1bfd7e905ab133581382addd8cea407f508c",
    );
    assert!(empty.contains("done: 0 route NLRIs"));
    let unique = bmp_case(
        "bmp:scale",
        &[
            "--peers",
            "3",
            "--routes",
            "15",
            "--loc-rib-routes",
            "4",
            "--families",
            "vpnv6,ipv4-unicast",
            "--unique-prefixes",
            "--withdraw-percent",
            "100",
            "--batch",
            "3",
        ],
        57,
        "54b10c950ac7abcd4d9685cad2a770b9251f2076c3effdba7c36415265b89ac4",
    );
    assert!(unique.contains("done: 8 route NLRIs"));
}

#[test]
fn bmp_invalid_options_never_connect() {
    for (args, error) in [
        (["bmp", "--routes", "0"], "Invalid --routes: 0"),
        (
            ["bmp:scale", "--withdraw-percent", "101"],
            "--withdraw-percent must be between 0 and 100",
        ),
        (
            ["bmp:scale", "--families", ""],
            "At least one family is required",
        ),
    ] {
        let output = Command::new(LAB).args(args).output().unwrap();
        assert!(!output.status.success());
        assert_eq!(String::from_utf8(output.stderr).unwrap().trim(), error);
    }
}

#[test]
fn mrt_generator_matches_the_bundled_table_dump_and_never_replaces_it() {
    const SAMPLE: &[u8] = include_bytes!("../../../../scripts/test-data/test_routes_100.mrt");
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("subdirectory/output.mrt");
    let run = || {
        Command::new(LAB)
            .args(["mrt", "--output"])
            .arg(&path)
            .output()
            .unwrap()
    };
    let start = seconds();
    let output = run();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data = fs::read(&path).unwrap();
    let timestamp = u32::from_be_bytes(data[..4].try_into().unwrap());
    assert!((start..=seconds()).contains(&timestamp));
    let mut expected = SAMPLE.to_vec();
    let mut offset = 0;
    let mut counts = [0usize; 2];
    while offset < expected.len() {
        let record = &mut expected[offset..];
        assert_eq!(
            u16::from_be_bytes(record[4..6].try_into().unwrap()),
            mrt::TABLE_DUMP
        );
        let family = u16::from_be_bytes(record[6..8].try_into().unwrap());
        let len = u32::from_be_bytes(record[8..mrt::HEADER_BYTES].try_into().unwrap()) as usize;
        let address_len = match family {
            afi::IPV4 => {
                counts[0] += 1;
                IPV4_LEN
            }
            afi::IPV6 => {
                counts[1] += 1;
                IPV6_LEN
            }
            _ => panic!("unknown family"),
        };
        let origin = mrt::HEADER_BYTES + mrt::VIEW_AND_SEQUENCE_BYTES + address_len + 2;
        record[..4].copy_from_slice(&timestamp.to_be_bytes());
        record[origin..origin + 4].copy_from_slice(&timestamp.to_be_bytes());
        offset += mrt::HEADER_BYTES + len;
    }
    assert_eq!(counts, [50, 50]);
    assert_eq!(data, expected);
    assert!(!run().status.success());
    assert_eq!(fs::read(path).unwrap(), data);
}

#[test]
fn offline_scale_count_includes_the_split_update_frames() {
    let result = Command::new(LAB)
        .args([
            "bmp:scale",
            "--dry-run",
            "--peers",
            "1",
            "--families",
            "vpnv6",
            "--routes",
            "17000",
            "--batch",
            "17000",
            "--loc-rib-routes",
            "0",
        ])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(String::from_utf8(result.stdout)
        .unwrap()
        .ends_with("dry run: 13 messages, 0.3 MiB\n"));
}
