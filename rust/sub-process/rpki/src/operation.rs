//! Only the host may issue an import with a path, or deliver a new key ring.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Clients,
    RouterKeys,
    AddRouterKey,
    DeleteRouterKey,
    Roas,
    AddRoa,
    DeleteRoa,
    DeleteAllRoa,
    ImportRoa,
    Aspas,
    AddAspa,
    DeleteAspa,
    DeleteAllAspa,
    ImportAspa,
    Reload,
}

impl Operation {
    pub const ALL: [Self; 15] = [
        Self::Clients,
        Self::RouterKeys,
        Self::AddRouterKey,
        Self::DeleteRouterKey,
        Self::Roas,
        Self::AddRoa,
        Self::DeleteRoa,
        Self::DeleteAllRoa,
        Self::ImportRoa,
        Self::Aspas,
        Self::AddAspa,
        Self::DeleteAspa,
        Self::DeleteAllAspa,
        Self::ImportAspa,
        Self::Reload,
    ];

    pub fn path(self) -> String {
        let resource = match self {
            Self::Clients => "clients",
            Self::RouterKeys => "router-keys",
            Self::AddRouterKey => "router-keys/add",
            Self::DeleteRouterKey => "router-keys/delete",
            Self::Roas => "roas/query",
            Self::AddRoa => "roas/add",
            Self::DeleteRoa => "roas/delete",
            Self::DeleteAllRoa => "roas/clear",
            Self::ImportRoa => "roas/import",
            Self::Aspas => "aspas/query",
            Self::AddAspa => "aspas/add",
            Self::DeleteAspa => "aspas/delete",
            Self::DeleteAllAspa => "aspas/clear",
            Self::ImportAspa => "aspas/import",
            Self::Reload => "tcp-ao/reload",
        };
        format!("/api/v2/rpki/{resource}")
    }

    pub fn topic(self) -> &'static str {
        match self {
            Self::RouterKeys | Self::AddRouterKey | Self::DeleteRouterKey => "router-keys",
            Self::Roas | Self::AddRoa | Self::DeleteRoa | Self::DeleteAllRoa | Self::ImportRoa => {
                "roas"
            }
            Self::Aspas
            | Self::AddAspa
            | Self::DeleteAspa
            | Self::DeleteAllAspa
            | Self::ImportAspa => "aspas",
            Self::Clients => "clients",
            Self::Reload => "runtime",
        }
    }

    pub fn is_import(self) -> bool {
        matches!(self, Self::ImportRoa | Self::ImportAspa)
    }

    pub(crate) fn is_query(self) -> bool {
        matches!(self, Self::Roas | Self::Aspas | Self::RouterKeys)
    }

    pub fn is_router_key(self) -> bool {
        matches!(
            self,
            Self::RouterKeys | Self::AddRouterKey | Self::DeleteRouterKey
        )
    }
}
