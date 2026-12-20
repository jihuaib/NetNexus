//! Exercise the public CLI against small loopback peers. A single-port test
//! alone cannot detect sending the first DATA or the last ACK to the listener.
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, UdpSocket},
    process::{Command, Output},
    thread,
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(5);
const CLIENT: &str = env!("CARGO_BIN_EXE_netnexus-lab");

fn run(protocol: &str, port: u16, args: &[&str]) -> Output {
    Command::new(CLIENT)
        .args([protocol, "--port", &port.to_string(), "--timeout", "3500"])
        .args(args)
        .output()
        .unwrap()
}
fn events(output: &Output) -> Vec<Value> {
    assert!(output.status.success(), "{output:?}");
    let items: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        items.last().unwrap(),
        &serde_json::json!({"event":"closed","completed":true})
    );
    items
}

#[test]
fn ftp_login_writes_the_password_but_redacts_the_command_event() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(WAIT)).unwrap();
        let mut conn = BufReader::new(conn);
        for (response, command) in [
            ("220 Ready", "USER demo"),
            ("331 Password", "PASS ephemeral-test"),
            ("230 Welcome", "PWD"),
            ("257 Directory", "NOOP"),
            ("200 OK", "QUIT"),
        ] {
            writeln!(conn.get_mut(), "{response}\r").unwrap();
            let mut line = String::new();
            conn.read_line(&mut line).unwrap();
            assert_eq!(line, format!("{command}\r\n"));
        }
        conn.get_mut().write_all(b"221 Goodbye\r\n").unwrap();
    });
    let output = run(
        "mock:ftp",
        port,
        &["--username", "demo", "--password", "ephemeral-test"],
    );
    let items = events(&output);
    server.join().unwrap();
    for stream in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(stream).contains("ephemeral-test"));
    }
    assert!(items.contains(&serde_json::json!({"event":"sent-command","command":"PASS ***"})));
}

fn udp() -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    socket
}
#[test]
fn tftp_write_selects_first_valid_ack_and_pins_transfer_id() {
    for same_port in [true, false] {
        let listener = udp();
        let port = listener.local_addr().unwrap().port();
        let peer = thread::spawn(move || {
            let mut buf = [0; 1024];
            let (n, addr) = listener.recv_from(&mut buf).unwrap();
            assert_eq!(&buf[..n], b"\0\x02write.txt\0octet\0");
            let transfer = if same_port { listener } else { udp() };
            let stray = udp();
            for bad in [&b"\0\x04\0"[..], b"\0\x04\0\x01", b"\0\x04\0\0extra"] {
                stray.send_to(bad, addr).unwrap();
            }
            transfer.send_to(b"\0\x04\0\0", addr).unwrap();
            let (n, from) = transfer.recv_from(&mut buf).unwrap();
            assert_eq!(from, addr);
            assert_eq!(&buf[..n], b"\0\x03\0\x01payload");
            stray
                .send_to(b"\0\x05\0\x01wrong transfer\0", addr)
                .unwrap();
            transfer.send_to(b"\0\x04\0\x01", addr).unwrap();
        });
        let items = events(&run(
            "tftp",
            port,
            &[
                "--mode",
                "write",
                "--filename",
                "write.txt",
                "--content",
                "payload",
            ],
        ));
        peer.join().unwrap();
        assert_eq!(items[1]["block"], 0);
        assert_eq!(items[3]["block"], 1);
    }
}
#[test]
fn tftp_read_acknowledges_empty_tail_on_negotiated_port() {
    let listener = udp();
    let port = listener.local_addr().unwrap().port();
    let peer = thread::spawn(move || {
        let mut buf = [0; 1024];
        let (n, addr) = listener.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"\0\x01read.txt\0octet\0");
        let transfer = udp();
        for block in [1, 2] {
            let mut data = vec![0, 3, 0, block];
            if block == 1 {
                data.extend_from_slice(&[b'x'; 512]);
            }
            transfer.send_to(&data, addr).unwrap();
            let (n, from) = transfer.recv_from(&mut buf).unwrap();
            assert_eq!(from, addr);
            assert_eq!(&buf[..n], &[0, 4, 0, block]);
        }
    });
    let items = events(&run(
        "mock:tftp",
        port,
        &["--mode", "read", "--filename", "read.txt"],
    ));
    peer.join().unwrap();
    assert_eq!(items[1]["bytes"], 512);
    assert_eq!(items[3]["bytes"], 0);
}
