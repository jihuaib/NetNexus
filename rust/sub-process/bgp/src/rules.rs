//! Expand form rules by row. Prefix, path ID and attribute repetitions are
//! independent. Checked address arithmetic rejects wrapping batch ranges.
use crate::config::{num_or, number, string};
use anyhow::{ensure, Context as _, Result};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const DEFAULT_ADD_PATH_COUNT: u32 = 2;
const MAX_COMMUNITIES: u32 = 1_024;
pub fn address_bits(ip: IpAddr) -> u8 {
    if ip.is_ipv4() {
        u32::BITS as u8
    } else {
        u128::BITS as u8
    }
}

pub fn step_index(rule: &Value, index: u32, default_repeat: u32) -> Result<u32> {
    let repeat = num_or(&rule["repeat"], default_repeat)?.max(1);
    let cycle = num_or(&rule["cycle"], 0)?;
    let n = index / repeat;
    Ok(if cycle > 0 { n % cycle } else { n })
}

fn raw(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(v) => u32::from(v).into(),
        IpAddr::V6(v) => v.into(),
    }
}
fn from_raw(ip: IpAddr, n: u128) -> Result<IpAddr> {
    Ok(if ip.is_ipv4() {
        Ipv4Addr::from(u32::try_from(n).context("IPv4 递增范围越界")?).into()
    } else {
        Ipv6Addr::from(n).into()
    })
}

pub fn increment(ip: IpAddr, mask: u8, step: u32, index: u32) -> Result<IpAddr> {
    let bits = address_bits(ip);
    ensure!(mask <= bits, "无效的前缀长度");
    let shift = u32::from(bits - mask);
    let units = raw(ip)
        .checked_shr(shift)
        .unwrap_or(0)
        .checked_add(u128::from(step) * u128::from(index))
        .context("前缀递增范围越界")?;
    ensure!(
        units <= u128::MAX.checked_shr(shift).unwrap_or(0),
        "前缀递增范围越界"
    );
    from_raw(ip, units.checked_shl(shift).unwrap_or(0))
}

pub fn list_value(rule: &Value, n: u32) -> Result<&Value> {
    let list = rule["values"]
        .as_array()
        .filter(|v| !v.is_empty())
        .context("列表规则至少需要一个值")?;
    Ok(&list[n as usize % list.len()])
}

fn numeric(rule: &Value, n: u32) -> Result<u32> {
    match string(&rule["mode"]) {
        "random" => {
            let min = number(&rule["min"])?;
            let max = number(&rule["max"])?;
            ensure!(min <= max, "随机值范围无效");
            Ok(fastrand::u32(min..=max))
        }
        "increment" => {
            let start = num_or(&rule["start"], 0)?;
            let step = num_or(&rule["step"], 1)?;
            step.checked_mul(n)
                .and_then(|v| v.checked_add(start))
                .context("数值超出范围")
        }
        "list" => number(list_value(rule, n)?),
        _ => number(&rule["value"]),
    }
}

// shared/bgpNlriSequence.js uses a field-specific SplitMix64 sample. Sampling
// by tick keeps previews, retries and withdrawals identical even out of order.
fn sampled_number(config: &Value, field: &str, rule: &Value, index: u32) -> Result<u32> {
    const SEED_MULTIPLIER: u64 = 131;
    const INCREMENT: u64 = 0x9e37_79b9_7f4a_7c15;
    const MIX_FIRST: u64 = 0xbf58_476d_1ce4_e5b9;
    const MIX_SECOND: u64 = 0x94d0_49bb_1331_11eb;
    let min = number(&rule["min"])?;
    let max = number(&rule["max"])?;
    ensure!(min <= max, "随机值范围无效");
    let tick = step_index(rule, index, 1)?;
    let seed = match &config["nlriSeed"] {
        Value::Null => "0".to_owned(),
        Value::String(s) => s.clone(),
        value => value.to_string(),
    };
    let hash = seed
        .encode_utf16()
        .chain(":".encode_utf16())
        .chain(field.encode_utf16())
        .fold(0u64, |hash, c| {
            hash.wrapping_mul(SEED_MULTIPLIER)
                .wrapping_add(u64::from(c))
        });
    let mut z = hash.wrapping_add(u64::from(tick)).wrapping_add(INCREMENT);
    z = (z ^ (z >> 30)).wrapping_mul(MIX_FIRST);
    z = (z ^ (z >> 27)).wrapping_mul(MIX_SECOND);
    z ^= z >> 31;
    Ok(min + (z % (u64::from(max - min) + 1)) as u32)
}

pub fn nlri_value(config: &Value, rule: &Value, index: u32) -> Result<Value> {
    if rule["mode"] != "random" {
        return value(rule, index);
    }
    let field = match string(&rule["type"]) {
        "addPath" => "pathId",
        key @ ("dqpn" | "label" | "label2" | "vni" | "vni2") => key,
        _ => return value(rule, index),
    };
    Ok(json!(sampled_number(config, field, rule, index)?))
}

pub fn value(rule: &Value, index: u32) -> Result<Value> {
    let ty = string(&rule["type"]);
    let mode = string(&rule["mode"]);
    let n = step_index(rule, index, 1)?;
    if ty == "addPath" && rule["count"].is_number() && rule["start"].is_null() {
        return Ok(json!(n % number(&rule["count"])?.max(1)));
    }
    if ty == "atomicAggregate" {
        return Ok(json!(true));
    }
    if ty == "aggregator" {
        return Ok(json!({"as": rule["as"], "ip": rule["ip"]}));
    }
    if mode == "auto" {
        return Ok(Value::Null);
    }
    if mode == "list" {
        return Ok(list_value(rule, n)?.clone());
    }
    if mode == "fixed" || mode.is_empty() {
        return Ok(rule["value"].clone());
    }
    ensure!(
        matches!(mode, "increment" | "random"),
        "规则模式无效: {mode}"
    );
    if matches!(
        ty,
        "nextHop" | "mpNextHop" | "srv6" | "srv6L2" | "srv6L3" | "bsid"
    ) {
        let ip = if mode == "random" {
            let min: IpAddr = string(&rule["min"]).parse()?;
            let max: IpAddr = string(&rule["max"]).parse()?;
            ensure!(
                min.is_ipv4() == max.is_ipv4() && raw(min) <= raw(max),
                "无效的下一跳范围"
            );
            from_raw(min, fastrand::u128(raw(min)..=raw(max)))?
        } else {
            let ip: IpAddr = string(&rule["start"]).parse()?;
            increment(ip, address_bits(ip), num_or(&rule["step"], 1)?, n)?
        };
        return Ok(json!(ip));
    }
    if ty == "asPath" && mode == "random" {
        let min = num_or(&rule["minLength"], 1)?;
        let max = num_or(&rule["maxLength"], 1)?;
        ensure!(min <= max && max <= u8::MAX.into(), "无效的 AS_PATH 长度");
        let values = (0..fastrand::u32(min..=max))
            .map(|_| numeric(rule, n).map(|v| v.to_string()))
            .collect::<Result<Vec<_>>>()?;
        return Ok(json!(values.join(" ")));
    }
    if matches!(ty, "communities" | "extendedCommunities" | "rd") {
        let base = if rule["base"].is_number() {
            rule["base"].to_string()
        } else {
            string(&rule["base"]).to_owned()
        };
        let prefix = if ty == "extendedCommunities" {
            format!("{}:", rule["subtype"].as_str().unwrap_or("rt"))
        } else {
            String::new()
        };
        let count = num_or(&rule["valueCount"], 1)?;
        ensure!((1..=MAX_COMMUNITIES).contains(&count), "团体属性数量无效");
        let mut result = Vec::new();
        for i in 0..count {
            let ordinal = n
                .checked_mul(count)
                .and_then(|x| x.checked_add(i))
                .context("属性值超出范围")?;
            let val = numeric(rule, ordinal)?;
            result.push(format!("{prefix}{base}:{val}"));
        }
        return Ok(json!(result.join(" ")));
    }
    Ok(json!(numeric(rule, n)?))
}

pub fn pattern(c: &Value, key: &str, index: u32, repeat: u32) -> Result<u32> {
    let p = &c["nlriPatterns"][key];
    if p["mode"] == "fixed" {
        return Ok(0);
    }
    step_index(p, index, repeat)
}

// The SR Policy editor advances the distinguisher by default. Each field
// has an independent repetition count and cycle, including IPv6-sized steps.
pub fn sr_policy_value(c: &Value, key: &str, start: u128, max: u128, index: u32) -> Result<u128> {
    let rule = &c["srPolicyPatterns"][key];
    let default = if key == "distinguisher" {
        "increment"
    } else {
        "fixed"
    };
    match rule["mode"].as_str().unwrap_or(default) {
        "fixed" => return Ok(start),
        "increment" => {}
        _ => anyhow::bail!("无效的 SR Policy {key} 模式"),
    }
    let bounded = |name: &str, default: u64| -> Result<u64> {
        let value = match &rule[name] {
            Value::Null => default,
            Value::String(text) => text.trim().parse()?,
            v => v.as_u64().context("无效的 SR Policy 序列参数")?,
        };
        ensure!(
            value <= u64::from(u32::MAX) + 1,
            "SR Policy {key} {name} 超出范围"
        );
        Ok(value)
    };
    let repeat = bounded("repeat", 1)?;
    let cycle = bounded("cycle", 0)?;
    ensure!(repeat > 0, "SR Policy {key} repeat 必须为正整数");
    let tick = u64::from(index) / repeat;
    let tick = if cycle == 0 { tick } else { tick % cycle };
    let step: u128 = match &rule["step"] {
        Value::Null => 1,
        Value::String(text) => text.trim().parse()?,
        v => v.as_u64().context("无效的 SR Policy 步长")?.into(),
    };
    ensure!((1..=max).contains(&step), "SR Policy {key} 步长超出范围");
    step.checked_mul(tick.into())
        .and_then(|delta| start.checked_add(delta))
        .filter(|v| *v <= max)
        .with_context(|| format!("SR Policy {key} 递增越界"))
}

pub fn sr_policy_endpoint(c: &Value, index: u32) -> Result<IpAddr> {
    let start: IpAddr = string(&c["endpoint"]).parse()?;
    let max = if start.is_ipv4() {
        u128::from(u32::MAX)
    } else {
        u128::MAX
    };
    let value = sr_policy_value(c, "endpoint", raw(start), max, index)?;
    let ip = from_raw(start, value)?;
    ensure!(!ip.is_multicast(), "SR Policy Endpoint 不能是组播地址");
    ensure!(
        ip != Ipv4Addr::BROADCAST,
        "SR Policy Endpoint 不能是广播地址"
    );
    Ok(ip)
}

pub fn prefix(c: &Value, index: u32) -> Result<(IpAddr, u8, u32)> {
    let add = c["nlriRules"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["type"] == "addPath");
    let count = match add {
        Some(v) => num_or(&v["count"], 1)?,
        None if c["addPathEnabled"] == true => num_or(&c["addPathCount"], DEFAULT_ADD_PATH_COUNT)?,
        None => 1,
    }
    .max(1);
    let path_id = if let Some(r) = add {
        number(&nlri_value(c, r, index)?)?
    } else {
        num_or(&c["pathId"], index % count)?
    };
    let pattern = &c["nlriPatterns"]["prefix"];
    let n = self::pattern(c, "prefix", index, count)?;
    let input = if pattern["mode"] == "list" {
        list_value(pattern, n)?
    } else {
        c
    };
    let text = if let Some(s) = input.as_str() {
        s
    } else if let Some(s) = input["ip"].as_str() {
        s
    } else {
        string(&input["prefix"])
    };
    let (addr, mask) = if let Some((addr, mask)) = text.split_once('/') {
        (addr.parse::<IpAddr>()?, mask.parse::<u8>()?)
    } else {
        let addr: IpAddr = text.parse().context("请输入有效的路由前缀")?;
        (
            addr,
            num_or(&input["mask"], address_bits(addr).into())?.try_into()?,
        )
    };
    let step = num_or(&pattern["step"], num_or(&c["ipStep"], 1)?)?;
    let ordinal = if pattern["mode"] == "list"
        || c["ipGenerationMode"] == "fixed"
        || c["routeGrowthMode"] == "dqpn"
    {
        0
    } else {
        n
    };
    Ok((increment(addr, mask, step, ordinal)?, mask, path_id))
}

// startBit is numbered from the most significant bit of a 128-bit QP DIP.
// The editor exposes these five suffix widths, including the 36-bit window.
const QP_RANGE_START_BITS: [u32; 5] = [64, 80, 92, 96, 112];
const JS_MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
pub struct QpRange {
    start: u128,
    step: u128,
}
impl QpRange {
    pub fn parse(c: &Value, ipv6: bool, count: u32) -> Result<Option<Self>> {
        match c.get("ipGenerationMode") {
            None => return Ok(None),
            Some(m) if m == "fixed" || m == "increment" => return Ok(None),
            Some(m) if m == "rangeIncrement" => {}
            _ => anyhow::bail!("QP IP生成方式不支持"),
        }
        // A snapshot already contains exact addresses. Its editable template
        // may no longer be valid and must never change the withdrawal keys.
        if c["routes"].is_array() {
            return Ok(None);
        }
        ensure!(ipv6, "QP指定范围递增仅支持IPv6地址族");
        ensure!(
            number(&c["mask"])? == Ipv6Addr::BITS,
            "QP指定范围递增IPv6主机路由掩码必须为128"
        );
        let bit = number(&c["ipRangeStartBit"])?;
        ensure!(QP_RANGE_START_BITS.contains(&bit), "无效的 QP 递增起始位");
        let start = u128::from(string(&c["prefix"]).parse::<Ipv6Addr>()?);
        let step = match &c["ipStep"] {
            Value::Null => 1,
            Value::String(value) => value.trim().parse()?,
            value => value.as_u64().context("QP指定范围递增IP步长必须为正整数")?,
        };
        ensure!(
            (1..=JS_MAX_SAFE_INTEGER).contains(&step),
            "QP指定范围递增IP步长必须为正整数"
        );
        let step = u128::from(step);
        let mask = u128::MAX >> bit;
        let remaining = (mask - (start & mask)) / step + 1;
        ensure!(
            u128::from(count) <= remaining,
            "QP指定范围递增超出低位地址范围，当前起点及步长最多生成{remaining}条路由"
        );
        ensure!(
            c["attributeRules"].is_array() || c["nlriRules"].is_array(),
            "指定范围递增QP路由请使用树属性和NLRI规则"
        );
        Ok(Some(Self { start, step }))
    }

    pub fn at(&self, index: u32) -> Ipv6Addr {
        // parse checked the final address before the first item could be yielded.
        Ipv6Addr::from(self.start + self.step * u128::from(index))
    }
}

pub fn legacy_qp(c: &Value, index: u32) -> Result<(u32, Option<Ipv6Addr>)> {
    let step = match string(&c["routeGrowthMode"]) {
        "ip" => 0,
        "dqpn" | "ip_dqpn" | "" => {
            let step = num_or(&c["dqpnStep"], 1)?;
            ensure!(step > 0, "DQPN步长必须为正整数");
            step
        }
        _ => anyhow::bail!("QP增长模式无效"),
    };
    let dqpn = number(&c["startDqpn"])?
        .checked_add(step.checked_mul(index).context("DQPN 超出范围")?)
        .context("DQPN 超出范围")?;
    if string(&c["bsid"]).is_empty() {
        return Ok((dqpn, None));
    }
    let start = string(&c["bsid"]).parse::<Ipv6Addr>()?;
    let bsid = match string(&c["bsidMode"]) {
        "fixed" | "" => start,
        "continuous" => {
            let step = num_or(&c["bsidStep"], 1)?;
            ensure!(step > 0, "BSID步长必须为正整数");
            Ipv6Addr::from(
                u128::from(start)
                    .checked_add(u128::from(step) * u128::from(index))
                    .context("BSID连续生成超出IPv6地址范围")?,
            )
        }
        _ => anyhow::bail!("无效的 BSID 生成方式"),
    };
    Ok((dqpn, Some(bsid)))
}
