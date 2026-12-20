//! Resolve imports exclusively within the selected sources. In particular,
//! never give a client-supplied import or include path to a filesystem resolver.
use super::{basename, Registry, Snapshot};
use anyhow::{ensure, Result};
use chrono::{SecondsFormat, Utc};
use miette::Diagnostic;
use prost_reflect::DescriptorPool;
use prost_types::FileDescriptorProto;
use protox::file::{File, FileResolver, GoogleFileResolver};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
};

#[derive(Debug)]
pub struct CompileError {
    pub file: String,
    pub line: usize,
    message: String,
}

impl CompileError {
    fn new(file: &str, line: usize, message: impl ToString) -> Self {
        Self {
            file: file.into(),
            line,
            message: message.to_string(),
        }
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.file.is_empty() {
            write!(f, "{}: ", basename(&self.file))?;
        }
        f.write_str(&self.message)
    }
}
impl std::error::Error for CompileError {}

pub fn builtin_source(name: &str) -> Option<&'static str> {
    macro_rules! templates {
        ($($file:literal),*) => {
            match name {
                $($file => Some(include_str!(concat!("../../../../../resources/grpc/protos/", $file))),)*
                _ => None
            }
        }
    }
    templates!(
        "huawei-grpc-dialout.proto",
        "huawei-telemetry.proto",
        "cisco-mdt-grpc-dialout.proto",
        "cisco-telemetry.proto",
        "h3c-grpc-dialout.proto",
        "h3c-grpc-dialout-v3.proto",
        "gnmi.proto",
        "gnmi_ext.proto"
    )
}

fn normalized(dir: &str, name: &str) -> Option<String> {
    if name.starts_with('/') || name.contains([':', '\0']) {
        return None;
    }
    let mut path = Vec::new();
    for part in dir.split('/').chain(name.split('/')) {
        match part {
            "" | "." => (),
            ".." => {
                path.pop()?;
            }
            _ => path.push(part),
        }
    }
    Some(path.join("/"))
}

fn unique(values: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .iter()
        .filter(|name| !name.is_empty() && seen.insert(*name))
        .cloned()
        .collect()
}

struct Sources<'a> {
    files: &'a BTreeMap<String, String>,
    dirs: &'a [String],
    suffixes: HashMap<&'a str, Option<&'a str>>,
    google: GoogleFileResolver,
}

impl<'a> Sources<'a> {
    fn new(
        files: &'a BTreeMap<String, String>,
        requested: &'a [String],
        dirs: &'a [String],
    ) -> Self {
        let mut suffixes = HashMap::new();
        for full in requested {
            let mut suffix = full.as_str();
            loop {
                suffixes
                    .entry(suffix)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(full.as_str()));
                match suffix.split_once('/') {
                    Some((_, tail)) => suffix = tail,
                    None => break,
                }
            }
        }
        Self {
            files,
            dirs,
            suffixes,
            google: GoogleFileResolver::new(),
        }
    }

    fn resolve(&self, origin: &str, import: &str) -> Option<String> {
        let target = import.replace('\\', "/");
        let parent = origin.rsplit_once('/').map_or("", |(dir, _)| dir);
        for dir in std::iter::once(parent).chain(self.dirs.iter().map(String::as_str)) {
            if let Some(path) = normalized(dir, &target).filter(|p| self.files.contains_key(p)) {
                return Some(path);
            }
        }
        let target = normalized("", &target)?;
        if let Some(Some(path)) = self.suffixes.get(target.as_str()) {
            return Some((*path).into());
        }
        if builtin_source(&target).is_some() || self.google.open_file(&target).is_ok() {
            Some(target)
        } else {
            None
        }
    }

    fn parse(&self, path: &str) -> Result<FileDescriptorProto, CompileError> {
        let source = self
            .files
            .get(path)
            .map(String::as_str)
            .or_else(|| builtin_source(path));
        let Some(source) = source else {
            return self
                .google
                .open_file(path)
                .map(Into::into)
                .map_err(|_| CompileError::new(path, 0, "文件不存在"));
        };
        let source = source.trim_start_matches('\u{feff}');
        let file = File::from_source(path, source).map_err(|e| {
            let line = e
                .labels()
                .and_then(|mut labels| labels.next())
                .map(|span| {
                    source.as_bytes()[..span.offset().min(source.len())]
                        .iter()
                        .filter(|&&c| c == b'\n')
                        .count()
                        + 1
                })
                .unwrap_or_default();
            CompileError::new(path, line, e)
        })?;
        let mut fd: FileDescriptorProto = file.into();
        // Descriptor path for an import is FileDescriptorProto.dependency[ i ].
        const DEPENDENCY_FIELD: i32 = 3;
        let mut seen = HashSet::new();
        for (i, dependency) in fd.dependency.iter_mut().enumerate() {
            let failure = |message: String| {
                let line = fd
                    .source_code_info
                    .as_ref()
                    .and_then(|s| {
                        s.location
                            .iter()
                            .find(|loc| loc.path == [DEPENDENCY_FIELD, i as i32])
                    })
                    .and_then(|loc| loc.span.first())
                    .map_or(0, |v| *v as usize + 1);
                CompileError::new(path, line, message)
            };
            let resolved = self
                .resolve(path, dependency)
                .ok_or_else(|| failure(format!("找不到 import 文件 {dependency}")))?;
            if !seen.insert(resolved.clone()) {
                return Err(failure(format!("重复 import 文件 {dependency}")));
            }
            *dependency = resolved;
        }
        Ok(fd)
    }

    fn build(&self, requested: &[String]) -> Result<DescriptorPool, CompileError> {
        // A directory may contain thousands of chained imports. Visit each
        // once, iteratively, adding descriptors only after their dependencies.
        let mut pool = DescriptorPool::new();
        let mut visiting = HashSet::new();
        let mut stack: Vec<(String, Option<FileDescriptorProto>)> =
            requested.iter().rev().map(|p| (p.clone(), None)).collect();
        while let Some((path, parsed)) = stack.pop() {
            if let Some(fd) = parsed {
                pool.add_file_descriptor_proto(fd).map_err(|e| {
                    CompileError::new(
                        e.file().unwrap_or(&path),
                        e.line().map_or(0, |n| n + 1),
                        e.to_string(),
                    )
                })?;
                visiting.remove(&path);
            } else if pool.get_file_by_name(&path).is_none() {
                if !visiting.insert(path.clone()) {
                    return Err(CompileError::new(&path, 0, "循环 import"));
                }
                let fd = self.parse(&path)?;
                let imports = fd.dependency.clone();
                stack.push((path, Some(fd)));
                stack.extend(imports.into_iter().rev().map(|p| (p, None)));
            }
        }
        Ok(pool)
    }
}

impl Registry {
    pub fn compile(
        files: &BTreeMap<String, String>,
        file_paths: &[String],
        include_dirs: &[String],
    ) -> Result<Self> {
        let requested_files = unique(file_paths);
        let include_dirs = unique(include_dirs);
        ensure!(
            !requested_files.is_empty(),
            CompileError::new("", 0, "请至少选择一个 .proto 文件")
        );
        let sources = Sources::new(files, &requested_files, &include_dirs);
        let pool = sources.build(&requested_files)?;
        let builtins = pool
            .files()
            .filter(|f| !files.contains_key(f.name()))
            .map(|f| f.name().to_owned())
            .collect();
        Ok(Self::from_parts(
            pool,
            Snapshot {
                requested_files,
                include_dirs,
                builtins,
                compiled_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                ..Default::default()
            },
        ))
    }
}
