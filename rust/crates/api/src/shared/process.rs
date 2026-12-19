//! Process selection, startup parameters and private HTTP resources.
pub(crate) const WORKER_FLAG: &str = "--protocol-worker";
pub(crate) const GENERATION: &str = "NETNEXUS_WORKER_GENERATION";
pub(crate) const DATA_DIR: &str = "NETNEXUS_WORKER_DATA";
pub(crate) const LOOPBACK: &str = "NETNEXUS_WORKER_LOOPBACK";
pub(crate) const EVENTS: &str = "/api/v2/events";
pub(crate) const ROUTING_RUNTIME: &str = "/api/v2/runtime";
pub(crate) const FTP_CLIENTS: &str = "/api/v2/ftp/clients";
pub(crate) const TFTP_TRANSFERS: &str = "/api/v2/tftp/transfers";
pub(crate) const SYSLOG_MESSAGES: &str = "/api/v2/syslog/messages";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Ftp,
    Tftp,
    Syslog,
    Bgp,
    Bmp,
    Tcp,
    Udp,
}

pub(crate) const KINDS: [Kind; 7] = [
    Kind::Ftp,
    Kind::Tftp,
    Kind::Syslog,
    Kind::Bgp,
    Kind::Bmp,
    Kind::Tcp,
    Kind::Udp,
];

impl Kind {
    pub(crate) fn name(self) -> &'static str {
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

    pub(crate) fn label(self) -> String {
        match self {
            Self::Syslog => "Syslog".into(),
            Self::Tcp => "TCP 工具".into(),
            Self::Udp => "UDP 工具".into(),
            _ => self.name().to_uppercase(),
        }
    }

    pub(crate) fn runtime_path(self) -> String {
        format!("/api/v2/{}/runtime", self.name())
    }
}
