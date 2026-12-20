//! Reproduce the original 100-route demo fixture without replacing the bundled sample.
use anyhow::{bail, ensure, Context, Result};
use netnexus_bgp_codec::{
    mrt::{TableDump, VALID},
    Attributes, Origin,
};
use std::{
    fs::{self, File},
    io::Write,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const PER_FAMILY: u16 = 50;
const PEER_AS: u16 = 65000;
const DEMO_FILE: &str = "test_routes_100.mrt";

fn generate(timestamp: u32) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for peer in [
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
        IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0xffff, 0, 0, 0, 0, 1)),
    ] {
        for index in 0..PER_FAMILY {
            let (network, mask) = if peer.is_ipv4() {
                let [hi, lo] = index.to_be_bytes();
                (IpAddr::from(Ipv4Addr::new(10, hi, lo, 0)), 24)
            } else {
                (
                    IpAddr::from(Ipv6Addr::new(0x2001, 0xdb8, index, 0, 0, 0, 0, 0)),
                    64,
                )
            };
            // Match the source fixture's two through five AS hops.
            let mut as_path = vec![u32::from(PEER_AS)];
            for hop in 1..2 + index % 4 {
                as_path.push(u32::from(PEER_AS + 1 + index * 10 + hop));
            }
            TableDump {
                view: 0,
                sequence: 0,
                network,
                mask,
                status: VALID,
                originated: timestamp,
                peer,
                peer_as: PEER_AS,
                attributes: Attributes {
                    origin: Some(Origin::Igp),
                    as_path,
                    next_hop: Some(peer),
                    ..Default::default()
                },
            }
            .append(&mut bytes, timestamp)?;
        }
    }
    Ok(bytes)
}

pub fn run(args: &[String]) -> Result<()> {
    let mut output = PathBuf::from(DEMO_FILE);
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let value = match arg {
            "--help" | "-h" => {
                println!("Usage: netnexus-lab mrt [--output FILE]\nCreates a new {DEMO_FILE} in the current directory by default.");
                return Ok(());
            }
            "--output" => args.next().context("Missing value for --output")?,
            _ => arg
                .strip_prefix("--output=")
                .with_context(|| format!("Unknown option: {arg}"))?,
        };
        ensure!(!value.is_empty(), "Missing value for --output");
        output = PathBuf::from(value);
    }
    let path = std::env::current_dir()?.join(output);
    if path.try_exists()? {
        bail!("文件已存在，请选择新的输出路径: {}", path.display());
    }
    println!("正在生成测试 MRT 文件...");
    let timestamp = u32::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
    let bytes = generate(timestamp)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    File::create_new(&path)?.write_all(&bytes)?;
    println!("✓ 成功生成测试文件: {}", path.display());
    println!("  文件大小: {:.2} KB", bytes.len() as f64 / 1024.0);
    println!(
        "  包含路由: {} 条 ({PER_FAMILY} IPv4 + {PER_FAMILY} IPv6)",
        2 * PER_FAMILY
    );
    Ok(())
}
