//! Standalone peers and clients. Neither application starts or links this executable.
mod benchmark;
mod bgp;
mod bmp;
mod dhcp;
mod echo;
mod ftp;
mod grpc;
mod hwtacacs;
mod mrt;
mod netconf;
mod ntp;
mod radius;
mod snmp;
mod syslog;
mod tcp;
mod tftp;
mod transfer_utils;
mod udp;

use anyhow::{bail, Result};
use std::{env, process::ExitCode};

fn dispatch(command: &str, args: &[String]) -> Result<()> {
    match command {
        "benchmark" => benchmark::run(args),
        "mrt" => mrt::run(args),
        "grpc" | "mock:grpc" => grpc::run(args),
        "netconf" | "mock:netconf" => netconf::run(args),
        "bmp" | "mock:bmp" => bmp::run(args, false),
        "bmp:scale" | "mock:bmp:scale" => bmp::run(args, true),
        "radius" | "mock:radius" => radius::run(args),
        "hwtacacs" | "mock:hwtacacs" => hwtacacs::run(args),
        "bgp" | "mock:bgp" => bgp::run(args),
        "dhcp" | "test:dhcp" => dhcp::run(args),
        "ntp" | "test:ntp" => ntp::run(args),
        "tcp" | "mock:tcp" => tcp::run(args),
        "udp" | "mock:udp" => udp::run(args),
        "ftp" | "mock:ftp" => ftp::run(args),
        "tftp" | "mock:tftp" => tftp::run(args),
        "syslog" | "test:syslog" => syslog::run(args),
        "snmp" | "mock:snmp" => snmp::run(args),
        "snmp:trap" | "test:snmp" => snmp::send_traps(args),
        "-h" | "--help" | "help" => {
            print!("{}", include_str!("help/lab.txt"));
            Ok(())
        }
        _ => bail!("Unknown netnexus-lab command: {command}"),
    }
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "--help".into());
    match dispatch(&command, &args.collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let message = format!("{error:#}");
            if !message.is_empty() {
                eprintln!("{message}");
            }
            ExitCode::FAILURE
        }
    }
}
