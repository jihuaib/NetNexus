use super::frames::{Family, VPNV4, VPNV6};
use anyhow::{bail, ensure, Context, Result};

pub(super) const FAMILIES: [(&str, Family); 4] = [
    ("ipv4-unicast", Family::IPV4_UNICAST),
    ("ipv6-unicast", Family::IPV6_UNICAST),
    ("vpnv4", VPNV4),
    ("vpnv6", VPNV6),
];

pub(super) struct Options {
    pub host: String,
    pub port: u64,
    pub routes: u64,
    pub interval: u64,
    pub once: bool,
    pub help: bool,
    pub dump: bool,
    pub history: bool,
    pub dry: bool,
    pub peers: u64,
    pub local_routes: u64,
    pub batch: u64,
    pub withdraw_percent: u64,
    pub unique_prefixes: bool,
    pub families: Vec<Family>,
    pub sys_name: String,
}

// The ordinary client validates integers at the end. The scale client floors
// each non-negative number as it is parsed (including --port and --interval).
fn number(text: &str) -> f64 {
    let s = text.trim();
    if s.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0b", 2), ("0o", 8)] {
        if s.get(..2).is_some_and(|p| p.eq_ignore_ascii_case(prefix)) {
            return u64::from_str_radix(&s[2..], radix).map_or(f64::NAN, |n| n as f64);
        }
    }
    s.parse().unwrap_or(f64::NAN)
}

impl Options {
    pub fn parse(args: &[String], scale: bool) -> Result<Self> {
        let mut opts = Self {
            host: "127.0.0.1".into(),
            port: u64::from(netnexus_bmp_codec::DEFAULT_PORT),
            routes: if scale { 10_000 } else { 25 },
            interval: if scale { 0 } else { 30 },
            once: false,
            help: false,
            dump: !scale,
            history: false,
            dry: false,
            peers: 100,
            local_routes: 100_000,
            batch: 50,
            withdraw_percent: 0,
            unique_prefixes: false,
            families: FAMILIES.iter().map(|&(_, f)| f).collect(),
            sys_name: "netnexus-scale-router".into(),
        };
        let mut scenario = "full";
        let mut family_list = None;
        let mut port = opts.port as f64;
        let mut routes = opts.routes as f64;
        let mut interval = opts.interval as f64;
        let mut args = args.iter().map(String::as_str);
        while let Some(key) = args.next() {
            let mut next = || {
                args.next()
                    .with_context(|| format!("Missing value for {key}"))
            };
            match key {
                "-h" | "--help" => opts.help = true,
                "--once" => opts.once = true,
                "--host" if scale => opts.host = next()?.to_owned(),
                "--host" | "--scenario" | "--port" | "--routes" | "--interval" if !scale => {
                    if let Some(value) = args.next().filter(|v| !v.is_empty()) {
                        match key {
                            "--host" => opts.host = value.to_owned(),
                            "--scenario" => scenario = value,
                            "--port" => port = number(value),
                            "--routes" => routes = number(value),
                            _ => interval = number(value),
                        }
                    }
                }
                "--dump-packets" | "--no-dump-packets" if !scale => {
                    opts.dump = key == "--dump-packets"
                }
                "--unique-prefixes" if scale => opts.unique_prefixes = true,
                "--dry-run" if scale => opts.dry = true,
                "--sys-name" if scale => opts.sys_name = next()?.to_owned(),
                "--families" if scale => family_list = Some(next()?),
                "--port" | "--peers" | "--routes" | "--loc-rib-routes" | "--interval"
                | "--batch" | "--withdraw-percent"
                    if scale =>
                {
                    let raw = next()?;
                    let n = number(raw);
                    ensure!(n.is_finite() && n >= 0.0, "Invalid {key}: {raw}");
                    let value = n.floor() as u64;
                    match key {
                        "--port" => opts.port = value,
                        "--peers" => opts.peers = value,
                        "--routes" => opts.routes = value,
                        "--loc-rib-routes" => opts.local_routes = value,
                        "--interval" => opts.interval = value,
                        "--batch" => opts.batch = value,
                        _ => opts.withdraw_percent = value,
                    }
                }
                _ => bail!("Unknown option: {key}"),
            }
        }
        if !scale {
            ensure!(
                port.fract() == 0.0 && (1.0..=u16::MAX as f64).contains(&port),
                "Invalid --port: {port}"
            );
            ensure!(
                routes.fract() == 0.0 && routes > 0.0,
                "Invalid --routes: {routes}"
            );
            ensure!(
                interval.fract() == 0.0 && interval >= 0.0,
                "Invalid --interval: {interval}"
            );
            ensure!(
                matches!(scenario, "full" | "non-ip-lifecycle"),
                "Invalid --scenario: {scenario}; expected full or non-ip-lifecycle"
            );
            opts.port = port as u64;
            opts.routes = routes as u64;
            opts.interval = interval as u64;
            opts.history = scenario == "non-ip-lifecycle";
        }
        if let Some(list) = family_list {
            opts.families.clear();
            for name in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let (_, family) =
                    FAMILIES
                        .iter()
                        .find(|(key, _)| *key == name)
                        .with_context(|| {
                            format!(
                                "Unknown family {name}; supported: {}",
                                FAMILIES.map(|(key, _)| key).join(", ")
                            )
                        })?;
                opts.families.push(*family);
            }
        }
        ensure!(!opts.families.is_empty(), "At least one family is required");
        ensure!(
            opts.peers > 0 && opts.batch > 0,
            "--peers and --batch must be at least 1"
        );
        ensure!(
            opts.withdraw_percent <= 100,
            "--withdraw-percent must be between 0 and 100"
        );
        Ok(opts)
    }
}
