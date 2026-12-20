//! Public resources shared with the inherited YANG worker transport. Paths are
//! selected here, never constructed from a method name sent by a browser.
pub const MODEL_BATCH_BYTES: usize = 64 * 1024 * 1024;
pub const XML_REQUEST_BYTES: usize = 32 * 1024 * 1024;
// A profile may include a 1 MiB PEM key, escaped line endings and metadata.
pub const PROFILE_BYTES: usize = 2 * 1024 * 1024;
pub const REPLY_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
pub struct Resource {
    pub path: &'static str,
    pub operation: &'static str,
    pub limit: usize,
}

impl Resource {
    const fn new(path: &'static str, operation: &'static str, limit: usize) -> Self {
        Self {
            path,
            operation,
            limit,
        }
    }

    pub fn worker_path(self) -> String {
        format!("/api/v2{}", self.path)
    }

    pub fn starts_worker(self) -> bool {
        matches!(self.operation, "connect" | "testConnection")
    }

    pub fn read(self) -> bool {
        matches!(
            self.operation,
            "getRuntimeState" | "getCompilerStatus" | "getNotificationSummary" | "listProfiles"
        )
    }
}

pub const RESOURCES: &[Resource] = &[
    Resource::new("/netconf/profiles", "listProfiles", PROFILE_BYTES),
    Resource::new("/netconf/profiles/save", "saveProfile", PROFILE_BYTES),
    Resource::new("/netconf/profiles/delete", "deleteProfile", PROFILE_BYTES),
    Resource::new("/netconf/test", "testConnection", PROFILE_BYTES),
    Resource::new("/netconf/connect", "connect", PROFILE_BYTES),
    Resource::new("/netconf/disconnect", "disconnect", PROFILE_BYTES),
    Resource::new("/netconf/session", "getSessionState", PROFILE_BYTES),
    Resource::new("/netconf/subscriptions", "getSubscriptions", PROFILE_BYTES),
    Resource::new(
        "/netconf/modules/discover",
        "discoverModules",
        PROFILE_BYTES,
    ),
    Resource::new(
        "/netconf/modules/download",
        "downloadModules",
        XML_REQUEST_BYTES,
    ),
    Resource::new("/netconf/operations", "executeOperation", XML_REQUEST_BYTES),
    Resource::new("/netconf/rpc", "sendRpc", XML_REQUEST_BYTES),
    Resource::new(
        "/netconf/operations/cancel",
        "cancelOperation",
        PROFILE_BYTES,
    ),
    Resource::new("/netconf/replies/download", "saveRpcReply", PROFILE_BYTES),
    Resource::new(
        "/netconf/notifications/history",
        "getNotificationHistory",
        PROFILE_BYTES,
    ),
    Resource::new(
        "/netconf/notifications/summary",
        "getNotificationSummary",
        PROFILE_BYTES,
    ),
    Resource::new(
        "/netconf/notifications/read",
        "markNotificationRead",
        PROFILE_BYTES,
    ),
    Resource::new(
        "/netconf/notifications/delete",
        "deleteNotificationHistory",
        PROFILE_BYTES,
    ),
    Resource::new(
        "/netconf/notifications/clear",
        "clearNotificationHistory",
        PROFILE_BYTES,
    ),
    Resource::new(
        "/netconf/notifications/action",
        "requestNotificationAction",
        PROFILE_BYTES,
    ),
    Resource::new("/yang/runtime", "getRuntimeState", PROFILE_BYTES),
    Resource::new("/yang/compiler", "getCompilerStatus", PROFILE_BYTES),
    Resource::new("/yang/modules", "listModules", PROFILE_BYTES),
    Resource::new("/yang/modules/import", "importFiles", MODEL_BATCH_BYTES),
    Resource::new(
        "/yang/modules/directory",
        "importDirectory",
        MODEL_BATCH_BYTES,
    ),
    Resource::new("/yang/modules/source", "getModuleSource", PROFILE_BYTES),
    Resource::new("/yang/compile", "compile", XML_REQUEST_BYTES),
    Resource::new("/yang/workspace", "getWorkspace", PROFILE_BYTES),
    Resource::new("/yang/workspace/clear", "clearWorkspace", PROFILE_BYTES),
    Resource::new("/yang/schema/roots", "getSchemaRoots", PROFILE_BYTES),
    Resource::new("/yang/schema/children", "getSchemaChildren", PROFILE_BYTES),
    Resource::new("/yang/schema/node", "getSchemaNode", PROFILE_BYTES),
    Resource::new("/yang/rpc/validate", "validateRpc", XML_REQUEST_BYTES),
    Resource::new("/yang/diagnostics", "getDiagnostics", PROFILE_BYTES),
];
