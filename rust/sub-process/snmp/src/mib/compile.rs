//! Schedule selected modules in dependency order. Source text and the mib-rs
//! arena are retained only for the current batch and its transitive imports.
use super::{
    index::Index,
    parser::{self, STANDARD_MODULES},
    progress::Progress,
    Mib, Result,
};
use mib_rs::source::{SourceOrigin, SourceSet};
use rusqlite::Connection;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

const MAX_BATCH_FILES: usize = 128;
const MAX_BATCH_BYTES: usize = 8 * 1024 * 1024;
const MAX_DEPENDENCY_BYTES: usize = 128 * 1024 * 1024;

struct File {
    path: String,
    name: String,
    imports: Vec<String>,
    bytes: usize,
}

impl File {
    fn scan(path: &str, text: &str) -> Option<Self> {
        // Keep only the module name and import graph from this first pass.
        // The resolver later loads the chosen sources, one batch at a time.
        let mut sources = SourceSet::new();
        let id = sources
            .insert(SourceOrigin::memory(path), path, Arc::from(text.as_bytes()))
            .ok()?;
        let module = mib_rs::parser::parse(sources.get(id)?, &Default::default())
            .into_iter()
            .next()?;
        let mut imports: Vec<_> = module
            .imports
            .into_iter()
            .map(|i| i.from_module.name)
            .collect();
        imports.sort_unstable();
        imports.dedup();
        Some(Self {
            path: path.to_owned(),
            name: module.name?.name,
            imports,
            bytes: text.len(),
        })
    }
}

pub(super) fn module_name(path: &str, source: &str) -> Option<String> {
    File::scan(path, source).map(|file| file.name)
}

fn standard(name: &str) -> bool {
    STANDARD_MODULES.contains(&name) || name == "RFC1065-SMI"
}

struct Plan {
    files: Vec<File>,
    modules: HashMap<String, usize>,
}

impl Plan {
    fn prepare(
        db: &Connection,
        index: &mut Index,
        progress: &mut Progress,
        service: &Mib,
    ) -> Result<Self> {
        let mut plan = Self {
            files: Vec::new(),
            modules: HashMap::new(),
        };
        let requested: HashSet<_> = index.report.requested_files.iter().cloned().collect();
        progress.total =
            db.query_row("SELECT count(*) FROM sources WHERE scope=''", [], |row| {
                row.get(0)
            })?;
        let mut statement =
            db.prepare("SELECT path,content FROM sources WHERE scope='' ORDER BY rowid")?;
        let mut rows = statement.query([])?;
        progress.phase("scanning", "正在扫描 MIB 文件");
        while let Some(row) = rows.next()? {
            service.check()?;
            let path = row.get_ref(0)?.as_str()?;
            let text = row.get_ref(1)?.as_str()?;
            progress.scan(path);
            let Some(mut file) = File::scan(path, text) else {
                progress.record(
                    &mut index.report,
                    path,
                    "skipped",
                    "未识别到MIB模块定义，已跳过",
                );
                continue;
            };
            if standard(&file.name) {
                progress.record(
                    &mut index.report,
                    path,
                    "skipped",
                    &format!("模块 {} 已使用内置版本", file.name),
                );
            } else if let Some(&slot) = plan.modules.get(&file.name) {
                let winner = &mut plan.files[slot];
                if requested.contains(&file.path) && !requested.contains(&winner.path) {
                    std::mem::swap(winner, &mut file);
                }
                progress.record(
                    &mut index.report,
                    &file.path,
                    "skipped",
                    &format!("重复模块 {}，已优先选择 {}", file.name, winner.path),
                );
            } else {
                plan.modules.insert(file.name.clone(), plan.files.len());
                plan.files.push(file);
            }
        }
        Ok(plan)
    }

    fn schedule(&self, index: &mut Index, progress: &mut Progress) -> Vec<usize> {
        let mut edges = vec![Vec::new(); self.files.len()];
        let mut counts = vec![0usize; self.files.len()];
        let mut ready = Vec::new();
        for (i, file) in self.files.iter().enumerate() {
            for name in file.imports.iter().filter(|s| !standard(s)) {
                counts[i] += 1;
                if let Some(&id) = self.modules.get(name) {
                    edges[id].push(i);
                }
            }
            if counts[i] == 0 {
                ready.push(i);
            }
        }
        let mut order = Vec::new();
        while let Some(i) = ready.pop() {
            order.push(i);
            for &child in &edges[i] {
                counts[child] -= 1;
                if counts[child] == 0 {
                    ready.push(child);
                }
            }
        }
        for (i, file) in self.files.iter().enumerate() {
            if counts[i] == 0 {
                continue;
            }
            let missing = file
                .imports
                .iter()
                .filter(|s| {
                    !standard(s) && self.modules.get(*s).is_none_or(|slot| counts[*slot] > 0)
                })
                .cloned()
                .collect::<Vec<_>>();
            progress.record(
                &mut index.report,
                &file.path,
                "failed",
                &format!("缺少依赖MIB或循环引用: {}", missing.join(", ")),
            );
        }
        order
    }

    fn resolve(&self, db: &Connection, batch: &[usize], service: &Mib) -> Result<mib_rs::Mib> {
        let mut dependencies = HashSet::new();
        let mut pending = batch.to_vec();
        let mut sources = Vec::new();
        let mut selected = HashSet::new();
        let mut bytes = 0;
        let mut read =
            db.prepare_cached("SELECT content FROM sources WHERE scope='' AND path=?1")?;
        while let Some(i) = pending.pop() {
            if !selected.insert(i) {
                continue;
            }
            service.check()?;
            let file = &self.files[i];
            bytes += file.bytes;
            if bytes > MAX_DEPENDENCY_BYTES {
                return Err("单批 MIB 依赖源文件过大".into());
            }
            let source: String = read.query_row([&file.path], |row| row.get(0))?;
            sources.push((file.name.clone(), source.into_bytes()));
            for module in &file.imports {
                if let Some(&slot) = self.modules.get(module) {
                    pending.push(slot);
                } else {
                    dependencies.insert(module.as_str());
                }
            }
        }
        Ok(parser::load(sources, dependencies.into_iter())?)
    }
}

pub fn build(
    db: &Connection,
    requested: Vec<String>,
    progress: &mut Progress,
    service: &Mib,
) -> Result<Index> {
    let mut index = Index::initial();
    index.report.requested_files = requested;
    let plan = Plan::prepare(db, &mut index, progress, service)?;
    progress.phase("planning", "正在分析 MIB 模块和依赖关系");
    let order = plan.schedule(&mut index, progress);
    let mut loaded = HashSet::new();
    let mut remaining = order.as_slice();
    while !remaining.is_empty() {
        service.check()?;
        let mut bytes = 0;
        let count = remaining
            .iter()
            .take(MAX_BATCH_FILES)
            .take_while(|&&i| {
                let next = plan.files[i].bytes;
                if bytes > 0 && bytes + next > MAX_BATCH_BYTES {
                    return false;
                }
                bytes += next;
                true
            })
            .count();
        let batch;
        (batch, remaining) = remaining.split_at(count);
        let last = &plan.files[batch[batch.len() - 1]];
        progress.batch(batch.len(), &last.path);
        let resolved = plan.resolve(db, batch, service);
        for &i in batch {
            service.check()?;
            let file = &plan.files[i];
            let result = if let Some(dep) = file
                .imports
                .iter()
                .find(|s| !standard(s) && !loaded.contains(s.as_str()))
            {
                Err(format!("MIB依赖编译失败: {dep}"))
            } else {
                match &resolved {
                    Ok(mib) => parser::install(mib, &file.name, &mut index),
                    Err(_) => plan
                        .resolve(db, &[i], service)
                        .map_err(|e| e.to_string())
                        .and_then(|mib| parser::install(&mib, &file.name, &mut index)),
                }
            };
            match result {
                Ok(()) => {
                    loaded.insert(file.name.as_str());
                    index.report.modules.push(file.name.clone());
                    progress.record(&mut index.report, &file.path, "compiled", "");
                }
                Err(error) => progress.record(&mut index.report, &file.path, "failed", &error),
            }
        }
    }
    progress.phase("indexing", "正在生成 OID 索引");
    index.rebuild();
    Ok(index)
}
