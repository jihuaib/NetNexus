//! Authentication sessions live for at most one TCP connection. A client may
//! interleave independent exchanges using distinct session IDs.
use crate::{
    config::Access,
    wire::{
        self, AuthStatus, Header, Method, Request, FIRST_REQUEST, REQUEST_INTERVAL,
        VERSION_DEFAULT, VERSION_PAP_CHAP,
    },
};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub const MAX_PENDING: usize = 4096;
const MAX_PER_CONNECTION: usize = 64;
const MAX_USERNAME_RETRIES: u8 = 3;

struct Pending {
    request: Request,
    expected_sequence: u8,
    last_activity: Instant,
    retries: u8,
    _permit: OwnedSemaphorePermit,
}

#[derive(Default)]
pub struct Conversation {
    pending: HashMap<u32, Pending>,
}

type Result = std::result::Result<(Request, AuthStatus, &'static str), &'static str>;

fn finish(request: Request, passed: bool) -> Result {
    if passed {
        Ok((request, AuthStatus::Pass, "Authentication passed"))
    } else {
        Ok((request, AuthStatus::Fail, "Authentication failed"))
    }
}

fn verify(access: &Access, name: &str, password: &[u8]) -> bool {
    access
        .users
        .get(name)
        .is_some_and(|user| user.password.as_bytes().ct_eq(password).into())
}

impl Conversation {
    pub fn expire(&mut self, idle: Duration) {
        self.pending
            .retain(|_, state| state.last_activity.elapsed() < idle);
    }

    pub fn contains(&self, session: u32) -> bool {
        self.pending.contains_key(&session)
    }

    pub fn authenticate(
        &mut self,
        header: Header,
        body: &[u8],
        access: &Access,
        slots: &Arc<Semaphore>,
    ) -> Result {
        if header.sequence != FIRST_REQUEST {
            return self.resume(header, body, access);
        }
        if self.contains(header.session) {
            return Err("HWTACACS+ 认证会话已存在");
        }
        let start = wire::start(body).map_err(|_| "认证 START 报文格式错误")?;
        let request = start.request;
        let version = match start.method {
            Method::Ascii => VERSION_DEFAULT,
            Method::Pap | Method::Chap => VERSION_PAP_CHAP,
            Method::Unsupported => {
                return Ok((request, AuthStatus::Fail, "不支持的认证操作或类型"))
            }
        };
        if header.version != version {
            return Ok((request, AuthStatus::Error, "认证版本与认证类型不匹配"));
        }
        if self.pending.len() >= MAX_PER_CONNECTION {
            return Ok((request, AuthStatus::Error, "待处理认证会话数量已达上限"));
        }
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            return Ok((request, AuthStatus::Error, "待处理认证会话数量已达上限"));
        };
        if matches!(start.method, Method::Ascii) {
            return self.prompt(
                header,
                Pending {
                    request,
                    expected_sequence: FIRST_REQUEST + REQUEST_INTERVAL,
                    last_activity: Instant::now(),
                    retries: 0,
                    _permit: permit,
                },
            );
        }
        if request.user.is_empty() {
            return Ok((request, AuthStatus::Fail, "认证 START 必须包含用户名"));
        }
        let passed = if matches!(start.method, Method::Chap) {
            access
                .users
                .get(&request.user)
                .is_some_and(|u| wire::verify_chap(start.data, u.password.as_bytes()))
        } else {
            verify(access, &request.user, start.data)
        };
        finish(request, passed)
    }

    fn prompt(&mut self, header: Header, state: Pending) -> Result {
        let request = state.request.clone();
        self.pending.insert(header.session, state);
        if request.user.is_empty() {
            Ok((request, AuthStatus::GetUser, "Username: "))
        } else {
            Ok((request, AuthStatus::GetPass, "Password: "))
        }
    }

    fn resume(&mut self, header: Header, body: &[u8], access: &Access) -> Result {
        let Some(mut state) = self.pending.remove(&header.session) else {
            return Ok((Request::default(), AuthStatus::Error, "认证会话不存在"));
        };
        if header.version != VERSION_DEFAULT || header.sequence != state.expected_sequence {
            return Err("HWTACACS+ 认证会话版本或序列号不连续");
        }
        let (aborted, message) =
            wire::continuation(body).map_err(|_| "认证 CONTINUE 报文格式错误")?;
        if aborted {
            return Ok((state.request, AuthStatus::Fail, "认证已取消"));
        }
        if !state.request.user.is_empty() {
            let passed = verify(access, &state.request.user, message);
            return finish(state.request, passed);
        }
        if message.is_empty() {
            state.retries += 1;
            if state.retries >= MAX_USERNAME_RETRIES {
                return Ok((state.request, AuthStatus::Fail, "用户名重试次数已达上限"));
            }
        } else {
            state.request.user = std::str::from_utf8(message)
                .map_err(|_| "用户名编码错误")?
                .to_owned();
        }
        state.expected_sequence = header.sequence + REQUEST_INTERVAL;
        state.last_activity = Instant::now();
        self.prompt(header, state)
    }
}
