//! The BMP configuration contains references only. Never return key material
//! to a view, including when refreshing an existing profile without changing its key.
use anyhow::{ensure, Context, Result};
use netnexus_storage::Secrets;
use serde_json::{json, Value};
use std::collections::HashSet;

fn selected(config: &Value, ao: bool) -> &[Value] {
    let name = if ao {
        "tcpAoProfileIds"
    } else {
        "tcpMd5ProfileIds"
    };
    config[name]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn id(item: &Value) -> Result<&str> {
    let id = item["id"].as_str().context("缺少 Profile 或密钥标识")?;
    ensure!(
        !id.is_empty()
            && id.len() <= 64
            && id.as_bytes()[0].is_ascii_alphanumeric()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
        "标识无效"
    );
    Ok(id)
}

fn secret<'a>(item: &'a Value, previous: &'a Value) -> Result<&'a str> {
    let mut key = item["key"].as_str().unwrap_or_default();
    if key.is_empty() && item["hasSavedKey"] == true && item["algorithm"] == previous["algorithm"] {
        key = previous["key"].as_str().unwrap_or_default();
    }
    ensure!((1..=80).contains(&key.len()), "请提供 1 至 80 字节的密钥");
    Ok(key)
}

fn normalize(input: &Value, previous: &[Value], ao: bool) -> Result<Value> {
    let profiles = input["profiles"].as_array().context("Profile 列表无效")?;
    ensure!(profiles.len() <= 32, "最多保存 32 个 Profile");
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    let mut values = Vec::new();
    for profile in profiles {
        let pid = id(profile)?;
        let name = profile["name"].as_str().unwrap_or_default().trim();
        ensure!(
            ids.insert(pid)
                && names.insert(name.to_lowercase())
                && (1..=64).contains(&name.chars().count()),
            "Profile 名称或标识无效或重复"
        );
        let old = previous
            .iter()
            .find(|p| p["id"] == pid)
            .unwrap_or(&Value::Null);
        let mut next = json!({"name":name,"peer":profile["peer"],"id":pid});
        if ao {
            let keys = profile["keys"].as_array().context("密钥列表无效")?;
            ensure!(
                (1..=16).contains(&keys.len()),
                "每个 Profile 需要 1 至 16 把密钥"
            );
            let mut key_ids = HashSet::new();
            let mut saved = vec![];
            for key in keys {
                let kid = id(key)?;
                ensure!(key_ids.insert(kid), "密钥标识重复");
                let prior = old["keys"]
                    .as_array()
                    .and_then(|v| v.iter().find(|k| k["id"] == kid))
                    .unwrap_or(&Value::Null);
                let mut entry = json!({"id":kid,"key":secret(key,prior)?});
                for field in [
                    "algorithm",
                    "sndId",
                    "rcvId",
                    "macLength",
                    "acceptStart",
                    "sendStart",
                    "sendEnd",
                    "acceptEnd",
                ] {
                    entry[field] = key[field].clone();
                }
                saved.push(entry);
            }
            next["keys"] = Value::Array(saved);
        } else {
            next["key"] = secret(profile, old)?.into();
        }
        netnexus_tcp_auth::validate(
            &json!({"authType":if ao{"tcp-ao"}else{"tcp-md5"},"profiles":[next]}),
        )?;
        values.push(next);
    }
    Ok(Value::Array(values))
}

pub(crate) fn settings(
    secrets: &Secrets,
    config: &Value,
    ao: bool,
    update: Option<&Value>,
) -> Result<Value> {
    if !cfg!(target_os = "linux") {
        ensure!(update.is_none(), "此系统不支持 TCP 认证");
        return Ok(json!({"profiles":[],"version":1}));
    }
    let mut saved = secrets.load(ao)?;
    let used = selected(config, ao);
    if let Some(update) = update {
        saved = normalize(update, saved.as_array().context("凭据格式无效")?, ao)?;
        ensure!(
            used.iter()
                .all(|id| saved.as_array().unwrap().iter().any(|p| p["id"] == *id)),
            "BMP 正在引用该 Profile，不能删除"
        );
        secrets.save(ao, &saved)?;
    }
    for item in saved.as_array_mut().context("凭据格式无效")? {
        item["usedBy"] = if used.contains(&item["id"]) {
            json!(["BMP"])
        } else {
            json!([])
        };
        let redact = |v: &mut Value| {
            if let Some(map) = v.as_object_mut() {
                map.remove("key");
            }
            v["hasSavedKey"] = true.into();
            v["savedKeyStatus"] = "available".into();
        };
        if ao {
            for key in item["keys"].as_array_mut().context("无效的 TCP-AO 密钥")? {
                redact(key);
            }
        } else {
            redact(item);
        }
    }
    Ok(json!({"profiles":saved,"version":1}))
}

pub(crate) fn credentials(secrets: &Secrets, config: &Value) -> Result<Value> {
    let mode = config["authType"].as_str().unwrap_or("none");
    if mode == "none" {
        return Ok(json!({"authType":"none"}));
    }
    ensure!(
        cfg!(target_os = "linux") && matches!(mode, "tcp-ao" | "tcp-md5"),
        "此系统不支持该 TCP 认证方式"
    );
    let ao = mode == "tcp-ao";
    let saved = secrets.load(ao)?;
    let profiles = saved.as_array().context("凭据格式无效")?;
    let mut active = vec![];
    for id in selected(config, ao) {
        let item = profiles
            .iter()
            .find(|p| p["id"] == *id)
            .context("找不到指定的 TCP 认证 Profile")?;
        active.push(item);
    }
    ensure!(!active.is_empty(), "必须选择至少一个认证 Profile");
    let auth = json!({"authType":mode,"profiles":active});
    netnexus_tcp_auth::validate(&auth)?;
    Ok(auth)
}
