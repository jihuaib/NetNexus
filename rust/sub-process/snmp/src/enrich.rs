//! Apply the current MIB at read time so changes immediately affect historical Traps.
use crate::mib::Mib;
use serde_json::{json, Value};

// The inherited JSON transport also wraps each result in its own envelope.
pub const MAX_RESULT_BYTES: usize = 24 * 1024 * 1024;

pub fn varbind(mib: &Mib, binding: &mut Value, query: bool) {
    let Some(fields) = binding.as_object_mut() else {
        return;
    };
    if let Some(name) = fields.remove("typeName") {
        if let Some(raw) = fields.insert("type".into(), name) {
            fields.insert("rawType".into(), raw);
        }
    }
    // Query results retain numbers for editing; the Trap monitor displays text.
    if !query {
        match &binding["value"] {
            Value::Null => binding["value"] = json!(""),
            Value::String(_) => {}
            other => binding["value"] = json!(other.to_string()),
        }
    }
    mib.enrich_varbind(binding);
}

fn name(info: &Value) -> &str {
    info["moduleQualifiedName"]
        .as_str()
        .filter(|name| !name.is_empty())
        .or_else(|| info["objectName"].as_str())
        .unwrap_or_default()
}

pub fn trap(
    mib: &Mib,
    trap: &mut Value,
    remaining: &mut usize,
    summary_only: bool,
) -> Result<(), String> {
    let notification = mib.translate_oid(trap["trapOid"].as_str().unwrap_or_default());
    trap["trapName"] = json!(name(&notification));
    let oversized = "Trap 数据过大，请减小每页数量或查看单条详情";
    // Visible rows need the current notification name but not the potentially
    // large descriptions repeated across each binding. Details resolve on demand.
    if summary_only {
        if let Some(row) = trap.as_object_mut() {
            row.remove("varbinds");
        }
        *remaining = remaining
            .checked_sub(trap.to_string().len())
            .ok_or(oversized)?;
        return Ok(());
    }
    let enterprise = mib.translate_oid(trap["enterpriseOid"].as_str().unwrap_or_default());
    trap["trapPath"] = json!(notification["pathName"].as_str().unwrap_or_default());
    trap["trapDescription"] = json!(notification["description"].as_str().unwrap_or_default());
    trap["enterpriseName"] = json!(name(&enterprise));
    trap["enterprisePath"] = json!(enterprise["pathName"].as_str().unwrap_or_default());
    // Limit expansion from repeating a long MIB description across many bindings.
    let mut bindings = trap["varbinds"].take();
    *remaining = remaining
        .checked_sub(trap.to_string().len())
        .ok_or(oversized)?;
    if let Some(bindings) = bindings.as_array_mut() {
        for binding in bindings {
            varbind(mib, binding, false);
            *remaining = remaining
                .checked_sub(binding.to_string().len())
                .ok_or(oversized)?;
        }
    }
    trap["varbinds"] = bindings;
    Ok(())
}
