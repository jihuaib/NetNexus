//! mib-rs resolves SMIv1/v2 types, imported symbols, table indexes and OIDs.
//! Only in-memory sources are registered. No environment search paths are used.
use super::index::{Definition, Index};
use mib_rs::{source, DiagCode, DiagnosticConfig, Kind, Loader, Mib, Node, Severity};
use std::{collections::HashMap, sync::LazyLock};

const PARSER_THREADS: usize = 2;
const MAX_DIAGNOSTIC_CHARS: usize = 300;

pub const STANDARD_MODULES: &[&str] = &[
    "RFC1155-SMI",
    "RFC1158-MIB",
    "RFC-1212",
    "RFC1213-MIB",
    "RFC-1215",
    "SNMPv2-SMI",
    "SNMPv2-CONF",
    "SNMPv2-TC",
    "SNMPv2-MIB",
];

// The RFC MIBs shipped with Electron's net-snmp 3.26.3 complete mib-rs's
// embedded SMI modules. RFC1158 and RFC1213 register the same MIB-II tree.
// Prefer the newer definitions unless an import explicitly requires RFC1158.
pub static BASE: LazyLock<HashMap<String, Definition>> = LazyLock::new(|| {
    let mut base = HashMap::new();
    for modules in [&["RFC1158-MIB"][..], &["RFC1213-MIB", "SNMPv2-MIB"][..]] {
        let standard = load(Vec::new(), modules.iter().copied()).expect("bundled IETF MIBs");
        for node in standard.modules().flat_map(|m| m.nodes()) {
            let oid = node.oid().to_string();
            if oid.contains('.') {
                base.insert(oid, definition(node));
            }
        }
    }
    base
});

pub fn load<'a>(
    mut files: Vec<(String, Vec<u8>)>,
    dependencies: impl Iterator<Item = &'a str>,
) -> Result<Mib, String> {
    for name in dependencies {
        let source: &[u8] = match name {
            "RFC1213-MIB" => include_bytes!("standard/RFC1213-MIB.mib"),
            "RFC1158-MIB" => include_bytes!("standard/RFC1158-MIB.mib"),
            "SNMPv2-MIB" => include_bytes!("standard/SNMPv2-MIB.mib"),
            _ => continue,
        };
        files.push((name.to_owned(), source.to_vec()));
    }
    let config = DiagnosticConfig {
        fail_at: Severity::Fatal,
        ..DiagnosticConfig::default()
    };
    Loader::new()
        .source(source::memory_modules(files))
        .parallelism(PARSER_THREADS)
        .diagnostic_config(config)
        .load()
        .map_err(|err| err.to_string())
}

fn definition(node: Node<'_>) -> Definition {
    let kind = match node.kind() {
        Kind::Scalar | Kind::Table | Kind::Row | Kind::Column => "OBJECT-TYPE",
        Kind::ModuleIdentity => "MODULE-IDENTITY",
        Kind::ObjectIdentity => "OBJECT-IDENTITY",
        Kind::Notification if node.notification().is_some_and(|n| n.trap_info().is_some()) => {
            "TRAP-TYPE"
        }
        Kind::Notification => "NOTIFICATION-TYPE",
        Kind::Group if node.group().is_some_and(|g| g.is_notification_group()) => {
            "NOTIFICATION-GROUP"
        }
        Kind::Group => "OBJECT-GROUP",
        Kind::Compliance => "MODULE-COMPLIANCE",
        Kind::Capability => "AGENT-CAPABILITIES",
        _ => "",
    };
    let mut def = Definition {
        module: node.module().map_or("", |m| m.name()).to_owned(),
        name: node.name().to_owned(),
        kind: kind.to_owned(),
        status: node.status().map(|s| s.to_string()).unwrap_or_default(),
        description: node.description().to_owned(),
        ..Definition::default()
    };
    if let Some(object) = node.object() {
        def.access = object.access().to_string();
        def.column = object.is_column();
        def.description = object.description().to_owned();
        def.status = object.status().to_string();
        def.syntax = if object.is_table() {
            format!("SEQUENCE OF {}", object.sequence_type_name())
        } else if object.is_row() {
            object
                .table()
                .map_or("", |table| table.sequence_type_name())
                .to_owned()
        } else {
            object.ty().map_or("", |ty| ty.name()).to_owned()
        };
        def.enums = object
            .effective_enums()
            .iter()
            .map(|e| (e.value.to_string(), e.label.clone()))
            .collect();
    } else if let Some(note) = node.notification() {
        def.description = note.description().to_owned();
        def.status = note.status().to_string();
    } else if let Some(group) = node.group() {
        def.description = group.description().to_owned();
        def.status = group.status().to_string();
    } else if let Some(cap) = node.capability() {
        def.description = cap.description().to_owned();
        def.status = cap.status().to_string();
    } else if let Some(compliance) = node.compliance() {
        def.description = compliance.description().to_owned();
        def.status = compliance.status().to_string();
    } else if node.kind() == Kind::ModuleIdentity {
        def.description = node.module().map_or("", |m| m.description()).to_owned();
    }
    def
}

pub fn install(mib: &Mib, name: &str, index: &mut Index) -> Result<(), String> {
    let module = mib.module(name).ok_or("MIB 解析后未生成模块")?;
    if let Some(ty) = module.types().find(|t| module.node(t.name()).is_some()) {
        return Err(format!("重复定义 {}", ty.name()));
    }
    if let Some(diag) = mib.diagnostics().iter().find(|d| {
        d.module.as_deref() == Some(name)
            && (matches!(
                d.code,
                DiagCode::ParseError
                    | DiagCode::UnterminatedString
                    | DiagCode::OidOrphan
                    | DiagCode::TypeCycle
                    | DiagCode::ParentNode
                    | DiagCode::InvalidU32
            ) || d.severity.at_least(Severity::Severe) && d.code != DiagCode::OidRegistered)
    }) {
        return Err(diag.message.chars().take(MAX_DIAGNOSTIC_CHARS).collect());
    }
    for node in module.nodes().filter(|n| !n.name().is_empty()) {
        let def = definition(node);
        if def.module == name {
            index.definitions.insert(node.oid().to_string(), def);
        }
    }
    Ok(())
}
