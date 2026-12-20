//! Window grants and service sessions. Transport policy belongs to the API.
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use uuid::Uuid;

const CODE_LIFETIME: Duration = Duration::from_secs(60);
const SESSION_IDLE: Duration = Duration::from_secs(12 * 60 * 60);
const LIMIT: usize = 128;

pub fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

#[derive(Clone, PartialEq)]
pub enum Role {
    Operator,
    Monitor,
    BmpMonitor(String),
    ProcessMonitor,
    SnmpMonitor,
    GrpcMonitor,
    YangNotifications,
    YangEdit(String),
}

struct Grant {
    id: Uuid,
    role: Role,
    expires: Instant,
}

#[derive(Default)]
pub struct Access {
    server_code: Option<String>,
    codes: HashMap<String, Grant>,
    sessions: HashMap<String, Grant>,
}

impl Access {
    pub fn new(server_code: Option<String>) -> Self {
        Self {
            server_code,
            ..Self::default()
        }
    }

    pub fn issue(&mut self, role: Role) -> String {
        let code = secret();
        let now = Instant::now();
        // Only one desktop window is active per role. Drop stale launch attempts.
        self.codes
            .retain(|_, grant| grant.role != role && grant.expires > now);
        self.codes.insert(
            code.clone(),
            Grant {
                id: Uuid::new_v4(),
                role,
                expires: now + CODE_LIFETIME,
            },
        );
        code
    }

    pub fn exchange(&mut self, code: &str) -> Option<String> {
        let now = Instant::now();
        let role = if self.server_code.as_deref() == Some(code) {
            Role::Operator
        } else {
            self.codes.remove(code).filter(|g| g.expires > now)?.role
        };
        if self.server_code.is_none() {
            // A replacement WebView must not grant access to the previous window's session.
            self.sessions.retain(|_, grant| grant.role != role);
        } else {
            self.sessions.retain(|_, grant| grant.expires > now);
        }
        if self.sessions.len() >= LIMIT {
            return None;
        }
        let token = secret();
        self.sessions.insert(
            token.clone(),
            Grant {
                id: Uuid::new_v4(),
                role,
                expires: now + SESSION_IDLE,
            },
        );
        Some(token)
    }

    pub fn revoke(&mut self, role: &Role) {
        self.codes.retain(|_, grant| &grant.role != role);
        self.sessions.retain(|_, grant| &grant.role != role);
    }

    pub fn authorize(&mut self, token: &str) -> Option<Role> {
        self.authorize_session(token).map(|(role, _)| role)
    }

    // Protocol runtimes identify the session without retaining its bearer credential.
    pub fn authorize_session(&mut self, token: &str) -> Option<(Role, Uuid)> {
        let now = Instant::now();
        let grant = self.sessions.get_mut(token)?;
        if self.server_code.is_some() && grant.expires <= now {
            return None;
        }
        grant.expires = now + SESSION_IDLE;
        Some((grant.role.clone(), grant.id))
    }
}
