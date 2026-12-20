//! Human-readable view of the validated catalog. Keep evidence in the TSVs.
use std::fmt::Write;

type Entry<'a> = (&'a str, &'a str, &'a str, &'a str);

fn target_link(target: &str) -> String {
    if target == "-" {
        return "沿用原脚本".to_owned();
    }
    let (path, label) = target
        .split_once('#')
        .unwrap_or_else(|| (target, target.rsplit('/').next().unwrap()));
    format!("[`{label}`](../../../{path})")
}

pub(super) fn render(entries: &mut [Entry<'_>]) -> String {
    entries.sort_unstable();
    let mut body = String::from("# 原 CI 与 Rust 验证清单\n\n");
    let total = entries.len();
    let closed = entries.iter().filter(|e| e.1 == "covered").count();
    writeln!(body,
        "共 {total} 个原脚本，{closed} 个已核对，{} 个仍待确认或保留在 Electron。按文件计数，单个文件可以包含多个场景。\n",
        total - closed
    ).unwrap();
    body.push_str("由 `npm run audit:rust-ci -- --report` 根据五份 TSV 生成。命令会核对文件和测试发现，行为等价性需要逐项审查。共享前端用例原样执行。点击原脚本和测试名称可查看源码。\n\n");
    let sections = [
        ("unverified", "需要外部环境"),
        ("blocked", "缺少产品测试"),
        ("peer", "仅验证模拟端"),
        ("electron", "保留在 Electron 的检查"),
        ("partial", "已有对应测试，仍有差异或断言待核对"),
        ("covered", "已核对原脚本预期"),
    ];
    for (status, title) in sections {
        let count = entries.iter().filter(|e| e.1 == status).count();
        if count == 0 {
            continue;
        }
        writeln!(body, "## {title}（{count}）\n").unwrap();
        body.push_str("| 原脚本 | 已验证的行为和待核对项 | 对应测试 |\n| --- | --- | --- |\n");
        for (name, _, targets, detail) in entries.iter().filter(|e| e.1 == status) {
            let links = targets
                .split('|')
                .map(target_link)
                .collect::<Vec<_>>()
                .join("<br>");
            let detail = detail.replace('|', "\\|").replace('<', "&lt;");
            writeln!(
                body,
                "| [`{name}`](../../../test/{name}) | {detail} | {links} |"
            )
            .unwrap();
        }
        body.push('\n');
    }
    body.pop();
    body
}
