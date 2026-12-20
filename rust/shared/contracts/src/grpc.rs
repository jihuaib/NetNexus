//! Common operations on the loopback management service and the inherited
//! worker pipe. Only startRuntime is allowed to create a process.
pub const UPLOAD_BYTES: usize = 64 * 1024 * 1024;
pub const RESPONSE_BYTES: usize = 128 * 1024 * 1024;
pub const EVENT_MESSAGE: u64 = 1;
pub const EVENT_SERVER: u64 = 2;
pub const EVENT_CLEARED: u64 = 3;
pub const EVENT_STATS: u64 = 4;
pub const EVENT: &str = "grpc:event";
pub const RUNTIME: &str = "grpc:runtimeChanged";

#[derive(Clone, Copy, PartialEq)]
pub enum Verb {
    Get,
    Put,
    Post,
    Delete,
}

#[derive(Clone, Copy)]
pub struct Resource {
    pub path: &'static str,
    pub op: &'static str,
    pub verb: Verb,
}

impl Resource {
    pub fn worker_path(self) -> String {
        format!("/api/v2/grpc/{}", self.op)
    }
}

const fn resource(verb: Verb, path: &'static str, op: &'static str) -> Resource {
    Resource { verb, path, op }
}
use Verb::*;
pub const RESOURCES: &[Resource] = &[
    resource(Get, "/grpc/runtime", "getRuntimeState"),
    resource(Put, "/grpc/runtime", "startRuntime"),
    resource(Delete, "/grpc/runtime", "stopRuntime"),
    resource(Get, "/grpc/proto/config", "getProtoConfig"),
    resource(Get, "/grpc/proto/catalog", "getProtoCatalog"),
    resource(Post, "/grpc/proto/compile", "compileProtos"),
    resource(Post, "/grpc/proto/clear", "clearProtos"),
    resource(Post, "/grpc/proto/tree/children", "getProtoTreeChildren"),
    resource(Post, "/grpc/proto/tree/node", "getProtoNode"),
    resource(Post, "/grpc/proto/template", "getMessageTemplate"),
    resource(Get, "/grpc/proto/projects", "listProtoProjects"),
    resource(Post, "/grpc/proto/projects/save", "saveProtoProject"),
    resource(Post, "/grpc/proto/projects/import", "importProtoProject"),
    resource(Post, "/grpc/proto/projects/export", "exportProtoProject"),
    resource(Post, "/grpc/proto/projects/remove", "removeProtoProject"),
    resource(Get, "/grpc/server/config", "getServerConfig"),
    resource(Put, "/grpc/server/config", "saveServerConfig"),
    resource(Get, "/grpc/server/status", "getServerStatus"),
    resource(Post, "/grpc/server/start", "startServer"),
    resource(Post, "/grpc/server/stop", "stopServer"),
    resource(Get, "/grpc/streams", "getStreamList"),
    resource(Post, "/grpc/streams/send", "sendStreamMessage"),
    resource(Post, "/grpc/streams/close", "closeStream"),
    resource(Get, "/grpc/client/config", "getClientConfig"),
    resource(Put, "/grpc/client/config", "saveClientConfig"),
    resource(Get, "/grpc/client/calls", "getClientCallList"),
    resource(Post, "/grpc/client/calls/start", "clientStartCall"),
    resource(Post, "/grpc/client/calls/send", "clientSendMessage"),
    resource(Post, "/grpc/client/calls/end", "clientEndCall"),
    resource(Post, "/grpc/client/calls/cancel", "clientCancelCall"),
    resource(Post, "/grpc/messages/list", "getMessageList"),
    resource(Post, "/grpc/messages/detail", "getMessageDetail"),
    resource(Post, "/grpc/messages/clear", "clearMessageHistory"),
];
