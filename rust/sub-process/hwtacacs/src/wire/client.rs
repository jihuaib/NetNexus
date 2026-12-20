//! Client side of the same ASCII authentication, authorization and accounting wire format.
use super::*;
const AUTH_METHOD_LOCAL: u8 = 1;
const SERVICE_LOGIN: u8 = 1;
const CONTINUE_FLAGS: u8 = 0;
const AUTHOR_PASS_REPLACE: u8 = 2;
const AUTHOR_ERROR: u8 = 0x11;
const FOLLOW: u8 = 0x21;
const GET_DATA: u8 = 3;
const RESTART: u8 = 6;
const ACCOUNT_STATUS_OFFSET: usize = 2 * size_of::<u16>();

pub fn packet(
    kind: PacketType,
    session: u32,
    sequence: u8,
    mut body: Vec<u8>,
    secret: &[u8],
) -> Vec<u8> {
    let header = Header {
        version: VERSION_DEFAULT,
        kind,
        sequence,
        flags: SINGLE_CONNECT,
        session,
        length: body.len(),
    };
    header.crypt(&mut body, secret);
    let mut bytes = Vec::with_capacity(HEADER_BYTES + body.len());
    bytes.extend([header.version, kind as u8, sequence, header.flags]);
    bytes.extend(session.to_be_bytes());
    bytes.extend((body.len() as u32).to_be_bytes());
    bytes.extend(body);
    bytes
}

pub fn start_body(user: &str, port: &str, remote: &str) -> Result<Vec<u8>, &'static str> {
    let mut body = vec![LOGIN, MAX_PRIVILEGE, ASCII, SERVICE_LOGIN];
    fields(&mut body, user, port, remote, &[])?;
    Ok(body)
}

pub fn password_body(password: &str) -> Result<Vec<u8>, &'static str> {
    let mut body = u16::try_from(password.len())
        .map_err(|_| "password too long")?
        .to_be_bytes()
        .to_vec();
    body.extend(0_u16.to_be_bytes());
    body.push(CONTINUE_FLAGS);
    body.extend(password.as_bytes());
    Ok(body)
}

fn fields(
    body: &mut Vec<u8>,
    user: &str,
    port: &str,
    remote: &str,
    args: &[String],
) -> Result<(), &'static str> {
    if !valid_authorization_args(args) {
        return Err("invalid HWTACACS+ command arguments");
    }
    for field in [user, port, remote] {
        body.push(u8::try_from(field.len()).map_err(|_| "HWTACACS+ field too long")?);
    }
    body.push(args.len() as u8);
    body.extend(args.iter().map(|a| a.len() as u8));
    for field in [user, port, remote]
        .into_iter()
        .chain(args.iter().map(String::as_str))
    {
        body.extend(field.as_bytes());
    }
    Ok(())
}

pub fn arguments_body(
    user: &str,
    port: &str,
    remote: &str,
    args: &[String],
    account: Option<Accounting>,
) -> Result<Vec<u8>, &'static str> {
    let mut body = Vec::new();
    if let Some(phase) = account {
        body.push(match phase {
            Accounting::Start => ACCOUNT_START,
            Accounting::Stop => ACCOUNT_STOP,
            Accounting::Watchdog => ACCOUNT_WATCHDOG,
            Accounting::Invalid => return Err("invalid HWTACACS+ accounting flags"),
        });
    }
    body.extend([AUTH_METHOD_LOCAL, MAX_PRIVILEGE, ASCII, SERVICE_LOGIN]);
    fields(&mut body, user, port, remote, args)?;
    Ok(body)
}

pub fn status(kind: PacketType, body: &[u8]) -> Result<String, &'static str> {
    use PacketType::*;
    let offset = if kind == Accounting {
        ACCOUNT_STATUS_OFFSET
    } else {
        0
    };
    let code = *body.get(offset).ok_or("HWTACACS+ reply too short")?;
    Ok(match (kind, code) {
        (Authentication, n) if n == AuthStatus::Pass as u8 => "PASS",
        (Authentication, n) if n == AuthStatus::Fail as u8 => "FAIL",
        (Authentication, n) if n == AuthStatus::GetUser as u8 => "GETUSER",
        (Authentication, n) if n == AuthStatus::GetPass as u8 => "GETPASS",
        (Authentication, n) if n == AuthStatus::Error as u8 => "ERROR",
        (Authentication, GET_DATA) => "GETDATA",
        (Authentication, RESTART) => "RESTART",
        (Authorization, AUTHOR_PASS_ADD) => "PASS_ADD",
        (Authorization, AUTHOR_PASS_REPLACE) => "PASS_REPL",
        (Authorization, AUTHOR_FAIL) => "FAIL",
        (Authorization, AUTHOR_ERROR) | (Accounting, ACCOUNT_ERROR) => "ERROR",
        (Accounting, ACCOUNT_SUCCESS) => "SUCCESS",
        (_, FOLLOW) => "FOLLOW",
        _ => return Ok(code.to_string()),
    }
    .to_owned())
}
