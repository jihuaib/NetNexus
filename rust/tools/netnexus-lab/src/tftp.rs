//! RFC 1350 mock. Accept a server's first valid reply from its transfer ID,
//! including the original request port used by the browser test peer.
use crate::transfer_utils::{self, closed, option, port, resolve, transfer_value};
use anyhow::{ensure, Result};
use serde_json::json;
use tokio::{net::UdpSocket, time::timeout};

const DEFAULT_PORT: &str = "69";
const DEFAULT_TIMEOUT_MS: &str = "10000";
const DEFAULT_BLOCK_SIZE: &str = "512";
const DEFAULT_CONTENT: &str = "NetNexus TFTP E2E payload\n";
const DATAGRAM_BUFFER_BYTES: usize = u16::MAX as usize;
const RRQ: u16 = 1;
const WRQ: u16 = 2;
const DATA: u16 = 3;
const ACK: u16 = 4;
const ERROR: u16 = 5;
const INITIAL_ACK: u16 = 0;
const FIRST_DATA: u16 = 1;

fn request(opcode: u16, filename: &str) -> Vec<u8> {
    let mut packet = opcode.to_be_bytes().to_vec();
    // Match Buffer.from(filename, 'ascii') used by the legacy mock.
    packet.extend(filename.encode_utf16().map(|unit| unit as u8));
    packet.extend_from_slice(b"\0octet\0");
    packet
}

fn packet(opcode: u16, block: u16, data: &[u8]) -> Vec<u8> {
    let mut bytes = opcode.to_be_bytes().to_vec();
    bytes.extend_from_slice(&block.to_be_bytes());
    bytes.extend_from_slice(data);
    bytes
}

pub fn run(args: &[String]) -> Result<()> {
    let wait = transfer_utils::timeout(args, DEFAULT_TIMEOUT_MS)?;
    let result = transfer_utils::run(async {
        timeout(wait, exchange(args))
            .await
            .map_err(|_| anyhow::anyhow!("TFTP client timed out"))?
    });
    if let Err(error) = &result {
        println!("{}", json!({"event":"error", "message":error.to_string()}));
    }
    closed(result.unwrap_or(false))
}

async fn exchange(args: &[String]) -> Result<bool> {
    let host = option(args, "--host", "127.0.0.1");
    let port = port(args, DEFAULT_PORT)?;
    let mode = option(args, "--mode", "write");
    let filename = transfer_value(args, "--filename", "netnexus-e2e.txt");
    let content = transfer_value(args, "--content", DEFAULT_CONTENT).as_bytes();
    let block_size = option(args, "--block-size", DEFAULT_BLOCK_SIZE).parse::<usize>()?;
    ensure!(block_size > 0, "invalid TFTP block size");
    let opcode = match mode {
        "read" => RRQ,
        "write" => WRQ,
        _ => anyhow::bail!("invalid TFTP mode: {mode}"),
    };
    let server = resolve(host, port, false).await?;
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    socket.send_to(&request(opcode, filename), server).await?;
    println!(
        "{}",
        json!({"event":"sent-request", "mode":mode, "host":host, "port":port, "filename":filename})
    );

    let mut buffer = vec![0; DATAGRAM_BUFFER_BYTES];
    let mut transfer = None;
    loop {
        let (size, sender) = socket.recv_from(&mut buffer).await?;
        if sender.ip() != server.ip() || transfer.is_some_and(|peer| peer != sender) {
            continue;
        }
        let [a, b, c, d, data @ ..] = &buffer[..size] else {
            continue;
        };
        let op = u16::from_be_bytes([*a, *b]);
        let block = u16::from_be_bytes([*c, *d]);
        if op == ERROR {
            let Some(text) = data.strip_suffix(b"\0") else {
                continue;
            };
            println!(
                "{}",
                json!({"event":"received-error", "code":block, "text":String::from_utf8_lossy(text)})
            );
            return Ok(false);
        }
        if op == ACK && !data.is_empty() {
            continue;
        }
        if transfer.is_none() {
            if !matches!(
                (opcode, op, block),
                (WRQ, ACK, INITIAL_ACK) | (RRQ, DATA, FIRST_DATA)
            ) {
                continue;
            }
            transfer = Some(sender);
        }
        match (opcode, op) {
            (WRQ, ACK) => {
                println!("{}", json!({"event":"received-ack", "block":block}));
                if block == INITIAL_ACK {
                    socket
                        .send_to(&packet(DATA, FIRST_DATA, content), sender)
                        .await?;
                    println!(
                        "{}",
                        json!({"event":"sent-data","block":FIRST_DATA,"bytes":content.len()})
                    );
                } else if block == FIRST_DATA {
                    println!(
                        "{}",
                        json!({"event":"completed","mode":mode,"bytes":content.len()})
                    );
                    return Ok(true);
                }
            }
            (RRQ, DATA) => {
                println!(
                    "{}",
                    json!({"event":"received-data","block":block,"bytes":data.len(),"content":String::from_utf8_lossy(data)})
                );
                socket.send_to(&packet(ACK, block, &[]), sender).await?;
                println!("{}", json!({"event":"sent-ack","block":block}));
                if data.len() < block_size {
                    println!(
                        "{}",
                        json!({"event":"completed","mode":mode,"bytes":data.len()})
                    );
                    return Ok(true);
                }
            }
            _ => {}
        }
    }
}
