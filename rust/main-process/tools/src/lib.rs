//! Stateless operations used by the desktop and headless tools workspace.
pub mod http;
pub mod tcp_ao;

use anyhow::{ensure, Context, Result};
use serde_json::Value;

const MAX_ROWS: u64 = 100_000;
const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

pub fn generate(input: &Value) -> Result<Vec<String>> {
    let template = input["template"].as_str().context("请输入字符串模板")?;
    let placeholder = input["placeholder"].as_str().context("请输入占位符")?;
    ensure!(
        !template.is_empty() && !placeholder.is_empty(),
        "模板和占位符不能为空"
    );
    let number = |field: &str| {
        let value = &input[field];
        value
            .as_i64()
            .or_else(|| value.as_str()?.trim().parse().ok())
            .context("起止值必须为整数")
    };
    let (start, end) = (number("start")?, number("end")?);
    ensure!(
        end >= start && end.abs_diff(start) < MAX_ROWS,
        "生成范围应为 1 至 100000 行"
    );

    // Bound repeated scans as well as the expanded output, including multi-byte placeholders.
    let count = (end - start + 1) as usize;
    let matches = template.matches(placeholder).count();
    let digits = start.to_string().len().max(end.to_string().len());
    let width = template.len() - matches * placeholder.len() + matches * digits;
    ensure!(
        template.len().max(width) <= MAX_OUTPUT_BYTES / count,
        "字符串生成内容过大"
    );
    if matches == 0 {
        return Ok(vec![template.to_owned(); count]);
    }
    Ok((start..=end)
        .map(|n| template.replace(placeholder, &n.to_string()))
        .collect())
}
