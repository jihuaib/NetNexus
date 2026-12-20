//! The BMP scale stream uses the monitored BGP 16-bit length limit. Every
//! emitted TLV and UPDATE must parse independently, including withdrawal tails.
use netnexus_bgp_codec::{self as bgp, AddressFamily, Context};
use netnexus_bmp_codec::{self as bmp, Body};
use std::{
    io::Read,
    net::{Ipv4Addr, TcpListener},
    process::Command,
    thread,
    time::Duration,
};

struct Limits {
    family: &'static str,
    peer: usize,
    local: usize,
    withdraw: usize,
}

// Each row is the largest count fitting a single 16-bit BGP Message TLV.
// Peer and local AS paths have different lengths. Withdrawals omit the path.
const LIMITS: [Limits; 4] = [
    Limits {
        family: "ipv4-unicast",
        peer: 16367,
        local: 16368,
        withdraw: 16378,
    },
    Limits {
        family: "ipv6-unicast",
        peer: 7272,
        local: 7272,
        withdraw: 7278,
    },
    Limits {
        family: "vpnv4",
        peer: 4363,
        local: 4364,
        withdraw: 4367,
    },
    Limits {
        family: "vpnv6",
        peer: 3272,
        local: 3272,
        withdraw: 3275,
    },
];

fn capture(family: &str, count: usize, batch: usize) -> (Vec<u8>, String) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let read = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut data = Vec::new();
        socket.read_to_end(&mut data).unwrap();
        data
    });
    let count = count.to_string();
    let batch = batch.to_string();
    let mut command = Command::new(env!("CARGO_BIN_EXE_netnexus-lab"));
    command.args([
        "bmp:scale",
        "--once",
        "--peers",
        "1",
        "--port",
        &port,
        "--families",
        family,
        "--routes",
        &count,
        "--loc-rib-routes",
        &count,
        "--batch",
        &batch,
        "--withdraw-percent",
        "100",
    ]);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bytes = read.join().unwrap();
    let dry = command.arg("--dry-run").output().unwrap();
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    (bytes, String::from_utf8(dry.stdout).unwrap())
}

fn verify(limits: Limits, count: usize, batch: usize, split: bool) {
    let (stream, dry) = capture(limits.family, count, batch);
    let mut rest = stream.as_slice();
    let mut frames = 0;
    let mut sizes: [Vec<usize>; 3] = Default::default();
    let mut eor = [0, 0];
    let mut announced = Vec::new();
    let mut withdrawn = Vec::new();
    let mut local = Vec::new();
    let mut family: Option<AddressFamily> = None;
    while !rest.is_empty() {
        let length = bmp::frame_length(rest).unwrap();
        let (head, tail) = rest.split_at(length);
        rest = tail;
        let message = bmp::decode_message(head).unwrap();
        frames += 1;
        let Body::RouteMonitoring { messages, .. } = message.body else {
            continue;
        };
        let loc = message.peer.unwrap().peer_type == bmp::peer_type::LOC_RIB;
        assert_eq!(messages.len(), 1);
        let bytes = &messages[0];
        assert!(bytes.len() <= usize::from(u16::MAX));
        assert_eq!(bgp::monitored_frame_length(bytes).unwrap(), bytes.len());
        let update = bmp::decode_update(bytes, &Context::default()).unwrap();
        if let Some(end) = update.eor {
            assert_eq!(Some(end), family);
            eor[usize::from(loc)] += 1;
            continue;
        }
        if !update.withdrawn.is_empty() {
            assert!(!loc && update.announced.is_empty());
            assert_eq!(eor[0], 1);
            sizes[2].push(update.withdrawn.len());
            withdrawn.extend(update.withdrawn.into_iter().map(|n| n.prefix.unwrap()));
        } else {
            assert_eq!(eor[usize::from(loc)], 0);
            sizes[usize::from(loc)].push(update.announced.len());
            let dst = if loc { &mut local } else { &mut announced };
            for n in update.announced {
                assert_eq!(*family.get_or_insert(n.family), n.family);
                dst.push(n.prefix.unwrap());
            }
        }
    }
    assert_eq!(eor, [1, 1]);
    assert_eq!(announced.len(), count);
    assert_eq!(local.len(), count);
    assert_eq!(announced, withdrawn);
    assert!(announced.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(local.windows(2).all(|pair| pair[0] < pair[1]));
    for (lengths, limit) in sizes
        .into_iter()
        .zip([limits.peer, limits.local, limits.withdraw])
    {
        if split {
            assert_eq!(lengths, vec![limit, batch - limit, count - batch]);
        } else {
            assert_eq!(lengths, vec![count]);
        }
    }
    assert!(dry.ends_with(&format!(
        "dry run: {frames} messages, {:.1} MiB\n",
        stream.len() as f64 / 1_048_576.0
    )));
}

#[test]
fn scale_splits_all_families_preserving_withdrawals_eor_and_batch_boundaries() {
    for limits in LIMITS {
        let batch = limits.withdraw + 1;
        verify(limits, batch + 3, batch, true);
    }
}

#[test]
fn scale_preserves_largest_single_peer_update() {
    for limits in LIMITS {
        let count = limits.peer;
        verify(limits, count, count, false);
    }
}
