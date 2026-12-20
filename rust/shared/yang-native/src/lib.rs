//! Safe, synchronous interface to the pinned libyang parser and NetNexus
//! exporter. Each invocation owns its context, diagnostics and search paths.
//! Call from a blocking worker, never on the async I/O threads.
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    ffi::{c_char, c_int, CStr, CString},
    fs,
    path::{Path, PathBuf},
    ptr, slice,
};
use tempfile::TempDir;

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

#[repr(C)]
#[derive(Default)]
struct Output {
    json: *mut u8,
    json_len: usize,
    diagnostics: *mut u8,
    diagnostics_len: usize,
}

unsafe extern "C" {
    fn nn_yang_execute(
        argc: c_int,
        argv: *const *const c_char,
        kind: *const c_char,
        xml: *const c_char,
        output: *mut Output,
    ) -> c_int;
    fn nn_yang_free(output: *mut Output);
    fn nn_yang_contract() -> c_int;
    fn ly_version_proj_str() -> *const c_char;
}

impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: Only nn_yang_execute populates these fields; their allocator
        // is paired with nn_yang_free even when JSON decoding returns early.
        unsafe { nn_yang_free(self) }
    }
}

/// Third-party license text from the same verified archives and model files
/// used to build this target. Available without creating a libyang context.
pub fn notices() -> &'static str {
    include_str!(concat!(env!("OUT_DIR"), "/notices.txt"))
}

pub fn status() -> Value {
    // SAFETY: The project version is a static, NUL-terminated libyang string.
    let version = unsafe { CStr::from_ptr(ly_version_proj_str()) }.to_string_lossy();
    let contract = unsafe { nn_yang_contract() };
    json!({
        "available": true,
        "required": true,
        "engine": "libyang",
        "source": "bundled",
        "executable": "libyang",
        "version": version,
        "schemaVersion": version,
        "schemaContractVersion": contract,
        "schemaExecutable": "netnexus-libyang-schema",
        "schemaSource": "bundled",
        "buildMode": "static",
        "capabilities": {
            "schemaValidation": true,
            "schemaExport": true,
            "coreSchemaExport": true,
            "extensionSchemaExport": false,
            "dataValidation": true,
            "yang10": true,
            "yang11": true,
            "extensionsPlugins": false,
            "builtinExtensionPlugins": true,
            "bundledModules": true
        }
    })
}

fn name(path: &Path) -> Result<&str> {
    path.to_str().context("YANG 路径必须是有效的 UTF-8")
}

fn schema_path(path: &Path) -> Result<&str> {
    let path = name(path)?;
    ensure!(!path.starts_with('-'), "不支持以 - 开头的相对模型路径");
    Ok(path)
}

fn module_name(file: &str) -> &str {
    file.split_once('@')
        .map_or_else(|| file.trim_end_matches(".yang"), |(n, _)| n)
}

// libyang 5 loads its internal models during context creation. Supply them
// even when an older revision is selected, but hide same-named IANA fallbacks
// so that an unversioned import cannot pick up a newer revision by accident.
// Metadata parsing needs only the internal models and never loads imports.
fn bundled(search: Option<&[PathBuf]>) -> Result<TempDir> {
    let mut local = HashSet::new();
    for path in search.unwrap_or_default() {
        for entry in fs::read_dir(path)? {
            let file = entry?.file_name();
            if let Some(file) = file.to_str().filter(|name| name.ends_with(".yang")) {
                local.insert(module_name(file).to_owned());
            }
        }
    }
    let directory = tempfile::tempdir()?;
    for &(file, source, internal) in BUILTINS {
        if internal || (search.is_some() && !local.contains(module_name(file))) {
            fs::write(directory.path().join(file), source)?;
        }
    }
    Ok(directory)
}

fn invoke(args: &[&str], validation: Option<(&str, &str)>) -> Result<Value> {
    let strings: Vec<CString> = args
        .iter()
        .copied()
        .map(CString::new)
        .collect::<Result<_, _>>()?;
    let argv: Vec<_> = strings.iter().map(|arg| arg.as_ptr()).collect();
    let kind = validation.map(|(kind, _)| CString::new(kind)).transpose()?;
    let xml = validation.map(|(_, xml)| CString::new(xml)).transpose()?;
    let mut out = Output::default();
    // SAFETY: All C strings and the pointer array live until the synchronous
    // call returns. No argument is retained. Output buffers belong to out.
    let valid = unsafe {
        nn_yang_execute(
            argv.len().try_into()?,
            argv.as_ptr(),
            kind.as_ref().map_or(ptr::null(), |kind| kind.as_ptr()),
            xml.as_ref().map_or(ptr::null(), |xml| xml.as_ptr()),
            &mut out,
        )
    } == 0;
    ensure!(!out.diagnostics.is_null(), "无法分配 libyang 诊断缓冲区");
    // SAFETY: The C adapter supplies lengths of initialized bytes, excludes
    // the trailing NUL and does not mutate them until Output::drop.
    let diagnostics = unsafe { slice::from_raw_parts(out.diagnostics, out.diagnostics_len) };
    let mut diagnostics: Vec<Value> = serde_json::from_str(&String::from_utf8_lossy(diagnostics))?;
    let mut result = if out.json.is_null() {
        json!({})
    } else {
        // SAFETY: See the diagnostic buffer above.
        let raw = unsafe { slice::from_raw_parts(out.json, out.json_len) };
        serde_json::from_slice(raw).context("libyang 返回的 JSON 无效")?
    };
    if !valid && diagnostics.is_empty() {
        diagnostics.push(json!({"severity":"error","code":"LIBYANG","message":"libyang 处理失败","authoritative":true}));
    }
    if let Some(items) = result["diagnostics"].as_array_mut() {
        items.append(&mut diagnostics);
    } else {
        result["diagnostics"] = Value::Array(diagnostics);
    }
    result["valid"] = json!(
        valid
            && !result["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["severity"] == "error")
    );
    Ok(result)
}

pub fn metadata(path: &Path) -> Result<Value> {
    let modules = bundled(None)?;
    let output = invoke(
        &[
            "libyang",
            "--metadata",
            "-p",
            name(modules.path())?,
            schema_path(path)?,
        ],
        None,
    )?;
    if output["metadataVersion"] != 1 {
        bail!("libyang 元数据解析失败: {}", output["diagnostics"]);
    }
    Ok(output)
}

fn schema(
    schemas: &[PathBuf],
    search: &[PathBuf],
    features: &[String],
    deviations: &[PathBuf],
    validation: Option<(&str, &str)>,
) -> Result<Value> {
    let modules = bundled(Some(search))?;
    let mut args = vec!["libyang", "-p", name(modules.path())?];
    for path in search {
        args.extend(["-p", name(path)?]);
    }
    for feature in features {
        args.extend(["-F", feature.as_str()]);
    }
    for path in deviations {
        args.extend(["-D", name(path)?]);
    }
    for path in schemas {
        args.push(schema_path(path)?);
    }
    invoke(&args, validation)
}

/// All paths must come from the materialized workspace, never HTTP parameters.
pub fn compile(
    schemas: &[PathBuf],
    search: &[PathBuf],
    features: &[String],
    deviations: &[PathBuf],
) -> Result<Value> {
    schema(schemas, search, features, deviations, None)
}

pub fn validate(
    schemas: &[PathBuf],
    search: &[PathBuf],
    features: &[String],
    deviations: &[PathBuf],
    kind: &str,
    xml: &str,
) -> Result<Value> {
    schema(schemas, search, features, deviations, Some((kind, xml)))
}
