//! Expand form rules by row. Prefix, path ID and attribute repetitions are
//! independent. Checked address arithmetic rejects wrapping batch ranges.
use crate::config::{num_or, number, string};
use anyhow::{ensure, Context as _, Result};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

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
    let bits = if ip.is_ipv4() { 32 } else { 128 };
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
            increment(
                ip,
                if ip.is_ipv4() { 32 } else { 128 },
                num_or(&rule["step"], 1)?,
                n,
            )?
        };
        return Ok(json!(ip));
    }
    if ty == "asPath" && mode == "random" {
        let min = num_or(&rule["minLength"], 1)?;
        let max = num_or(&rule["maxLength"], 1)?;
        ensure!(min <= max && max <= 255, "无效的 AS_PATH 长度");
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
        ensure!((1..=1024).contains(&count), "团体属性数量无效");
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

pub fn prefix(c: &Value, index: u32) -> Result<(IpAddr, u8, u32)> {
    let add = c["nlriRules"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["type"] == "addPath");
    let count = match add {
        Some(v) => num_or(&v["count"], 1)?,
        None if c["addPathEnabled"] == true => num_or(&c["addPathCount"], 2)?,
        None => 1,
    }
    .max(1);
    let path_id = if let Some(r) = add {
        number(&value(r, index)?)?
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
            num_or(&input["mask"], if addr.is_ipv4() { 32 } else { 128 })?.try_into()?,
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
