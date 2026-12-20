use crate::{
    config::{AuthType, Config, User},
    engine::Reply,
    wire::*,
};
use std::{
    collections::HashMap,
    net::IpAddr,
    time::{Duration, Instant},
};

const CHALLENGE_TTL: Duration = Duration::from_secs(5 * 60);
const STATE_BYTES: usize = 16;
const MAX_PENDING: usize = 4096;
type Token = [u8; STATE_BYTES];

struct Pending {
    username: String,
    client: IpAddr,
    expires: Instant,
}

#[derive(Default)]
pub struct Challenges(HashMap<Token, Pending>);

pub fn method(packet: &Packet<'_>) -> &'static str {
    if packet.value(CHAP_PASSWORD).is_some() {
        "CHAP"
    } else if packet.value(USER_PASSWORD).is_some() {
        "PAP"
    } else if packet.value(STATE).is_some() {
        "CHALLENGE"
    } else {
        "UNKNOWN"
    }
}

fn reject(message: &'static str) -> Reply {
    let mut reply = Reply::new(ACCESS_REJECT, message);
    reply
        .attrs
        .push(REPLY_MESSAGE, b"Access rejected")
        .expect("fixed reject message fits");
    reply
}

fn accept(user: &User, message: &'static str) -> Reply {
    let mut reply = Reply::new(ACCESS_ACCEPT, message);
    reply.attrs = user.accept.clone();
    reply
}

impl Challenges {
    pub fn expire(&mut self, now: Instant) {
        self.0.retain(|_, pending| pending.expires > now);
    }

    pub fn access(
        &mut self,
        config: &Config,
        packet: &Packet<'_>,
        secret: &[u8],
        client: IpAddr,
    ) -> Reply {
        let pap = packet.value(USER_PASSWORD).is_some();
        let chap = packet.value(CHAP_PASSWORD).is_some();
        if pap && chap {
            return reject("Access-Request 不能同时包含 User-Password 和 CHAP-Password");
        }
        if !pap && !chap && packet.value(STATE).is_none() {
            return reject("Access-Request 缺少 User-Password、CHAP-Password 或 State");
        }
        if [USER_NAME, USER_PASSWORD, CHAP_PASSWORD, STATE, SERVICE_TYPE]
            .iter()
            .any(|&kind| packet.all(kind).count() > 1)
        {
            return reject("Access-Request 重复携带认证属性");
        }
        if [NAS_IP_ADDRESS, NAS_IPV6_ADDRESS, NAS_IDENTIFIER]
            .iter()
            .all(|&kind| packet.value(kind).is_none())
        {
            return reject(
                "Access-Request 缺少 NAS-IP-Address、NAS-IPv6-Address 或 NAS-Identifier",
            );
        }

        let Some(user) = config
            .users
            .get(&packet.text(USER_NAME))
            .filter(|u| u.enabled)
        else {
            return reject("用户不存在或已禁用");
        };
        if packet.integer(SERVICE_TYPE) == Some(SERVICE_AUTHORIZE_ONLY) {
            // No password check on an authorization-only request: authenticate
            // the NAS itself before issuing any authorization attributes.
            if packet.value(MESSAGE_AUTHENTICATOR).is_none() {
                return reject("Authorize-Only 需要 Message-Authenticator");
            }
            return accept(user, "Authorize-Only 请求已接受");
        }
        let verified = match user.auth_type {
            AuthType::Pap => packet.verify_pap(secret, &user.password),
            AuthType::Chap => packet.verify_chap(&user.password),
            AuthType::Challenge => return self.challenge(user, packet, secret, client),
        };
        if verified {
            accept(user, "Access accepted")
        } else {
            reject("用户认证失败")
        }
    }

    fn challenge(
        &mut self,
        user: &User,
        packet: &Packet<'_>,
        secret: &[u8],
        client: IpAddr,
    ) -> Reply {
        if let Some(state) = packet.value(STATE) {
            let valid = self.0.get(state).is_some_and(|p| {
                p.expires > Instant::now() && p.client == client && p.username == user.username
            });
            if !valid {
                return reject("State 不存在或已过期");
            }
            self.0.remove(state);
            return if packet.verify_pap(secret, user.challenge_answer()) {
                accept(user, "Challenge 认证通过")
            } else {
                reject("Challenge 响应错误")
            };
        }

        let mut token = Token::default();
        if self.0.len() >= MAX_PENDING || getrandom::fill(&mut token).is_err() {
            return reject("暂时无法创建 Challenge");
        }
        let mut reply = Reply::new(ACCESS_CHALLENGE, "Access-Challenge 已发送");
        let prompt = user
            .challenge_prompt
            .as_deref()
            .unwrap_or("Enter challenge response");
        reply
            .attrs
            .push(REPLY_MESSAGE, prompt.as_bytes())
            .expect("validated prompt");
        reply.attrs.push(STATE, &token).expect("fixed state size");
        self.0.insert(
            token,
            Pending {
                client,
                username: user.username.clone(),
                expires: Instant::now() + CHALLENGE_TTL,
            },
        );
        reply
    }
}
