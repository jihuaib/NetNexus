//! TCP and UDP actions have a single path and protocol assignment on both sides.
use super::Kind;

pub(crate) const ACTIONS: [(Kind, &str, &str); 6] = [
    (Kind::Tcp, "/tools/tcp/connect", "tcpConnect"),
    (Kind::Tcp, "/tools/tcp/send", "tcpSend"),
    (Kind::Tcp, "/tools/tcp/close", "tcpClose"),
    (Kind::Udp, "/tools/udp/open", "udpOpen"),
    (Kind::Udp, "/tools/udp/send", "udpSend"),
    (Kind::Udp, "/tools/udp/close", "udpClose"),
];

pub(crate) const RUNNING: &str = "/api/v2/tools/sockets/running";

pub(crate) const SNAPSHOT: &str = "/api/v2/tools/sockets";

pub(crate) fn owner_path(path: &str, owner: impl std::fmt::Display) -> String {
    format!("/api/v2{path}/{owner}")
}
