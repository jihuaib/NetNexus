//! Process selection, startup parameters and private HTTP resources.
pub const WORKER_FLAG: &str = "--protocol-worker";
pub const GENERATION: &str = "NETNEXUS_WORKER_GENERATION";
pub const DATA_DIR: &str = "NETNEXUS_WORKER_DATA";
pub const LOOPBACK: &str = "NETNEXUS_WORKER_LOOPBACK";
pub const EVENTS: &str = "/api/v2/events";
pub const ROUTING_RUNTIME: &str = "/api/v2/runtime";
pub const FTP_CLIENTS: &str = "/api/v2/ftp/clients";
pub const TFTP_TRANSFERS: &str = "/api/v2/tftp/transfers";
pub const SYSLOG_MESSAGES: &str = "/api/v2/syslog/messages";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ftp,
    Tftp,
    Syslog,
    Bgp,
    Bmp,
    Tcp,
    Udp,
}

pub const KINDS: [Kind; 7] = [
    Kind::Ftp,
    Kind::Tftp,
    Kind::Syslog,
    Kind::Bgp,
    Kind::Bmp,
    Kind::Tcp,
    Kind::Udp,
];

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ftp => "ftp",
            Self::Tftp => "tftp",
            Self::Syslog => "syslog",
            Self::Bgp => "bgp",
            Self::Bmp => "bmp",
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Syslog => "Syslog".into(),
            Self::Tcp => "TCP 工具".into(),
            Self::Udp => "UDP 工具".into(),
            _ => self.name().to_uppercase(),
        }
    }

    pub fn runtime_path(self) -> String {
        format!("/api/v2/{}/runtime", self.name())
    }
}
