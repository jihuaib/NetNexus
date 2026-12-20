//! SNMP worker operations. Never let a request supply a worker method or file path to open.
const SNMP_REPLY_BYTES: usize = 32 * 1024 * 1024;
const MIB_REPLY_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy)]
pub struct SnmpAction {
    resource: &'static str,
    name: &'static str,
}

impl SnmpAction {
    const fn new(resource: &'static str, name: &'static str) -> Self {
        Self { resource, name }
    }

    pub fn resource(self) -> &'static str {
        self.resource
    }

    pub(super) fn name(self) -> &'static str {
        self.name
    }

    pub const START_TRAP: Self = Self::new("trap/start", "startTrap");
    pub const STOP_TRAP: Self = Self::new("trap/stop", "stopTrap");

    pub const READ: &'static [Self] = &[
        Self::new("mibs/status", "getMibStatus"),
        Self::new("mibs/projects", "listMibProjects"),
    ];
    pub const CLEAR: &'static [Self] = &[
        Self::new("traps", "clearTrapHistory"),
        Self::new("mibs", "clearMibs"),
    ];
    pub const SUBMIT: &'static [Self] = &[
        Self::new("traps/search", "getTrapList"),
        Self::new("traps/detail", "getTrapDetail"),
        Self::new("query/get", "sendGetRequest"),
        Self::new("query/get-next", "sendGetNextRequest"),
        Self::new("query/walk", "sendWalkRequest"),
        Self::new("query/set", "sendSetRequest"),
        Self::new("query/instances", "listOidInstances"),
        Self::new("mibs/upload", "uploadMibs"),
        Self::new("mibs/compile", "compileMibs"),
        Self::new("mibs/children", "getMibTreeChildren"),
        Self::new("mibs/source", "getMibSource"),
        Self::new("mibs/translate", "translateOid"),
        Self::new("mibs/projects/save", "saveMibProject"),
        Self::new("mibs/projects/import", "importMibProject"),
    ];

    // Allow for JSON escaping when uploading a source file or a large selection.
    pub fn body_limit(self) -> usize {
        match self.resource {
            "mibs/upload" | "mibs/compile" => 32 * 1024 * 1024,
            _ => 128 * 1024,
        }
    }

    pub fn reply_limit(self) -> usize {
        match self.resource {
            // The default Trap page includes both a page of translated rows
            // and the same workspace report as mibs/status.
            "traps/search" => SNMP_REPLY_BYTES + MIB_REPLY_BYTES,
            path if path.starts_with("mibs/") => MIB_REPLY_BYTES,
            _ => SNMP_REPLY_BYTES,
        }
    }

    pub fn is_long_operation(self) -> bool {
        self.resource.starts_with("mibs") || self.resource.starts_with("query/")
    }

    pub fn worker_actions() -> impl Iterator<Item = Self> {
        Self::READ
            .iter()
            .chain(Self::CLEAR)
            .chain(Self::SUBMIT)
            .copied()
            .chain([Self::START_TRAP, Self::STOP_TRAP])
    }
}
