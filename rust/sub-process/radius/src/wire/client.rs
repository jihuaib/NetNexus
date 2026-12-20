//! Client-side encoding shares the server's packet bounds and attribute dictionary.
use super::*;

pub type Authenticator = [u8; AUTHENTICATOR_BYTES];

pub fn pap(
    password: &[u8],
    secret: &[u8],
    authenticator: &Authenticator,
) -> Result<Vec<u8>, &'static str> {
    if password.len() > MAX_PASSWORD_BYTES {
        return Err("RADIUS PAP password exceeds 128 octets");
    }
    let mut bytes = password.to_vec();
    bytes.resize(
        password.len().max(1).next_multiple_of(AUTHENTICATOR_BYTES),
        0,
    );
    let mut previous = *authenticator;
    for block in bytes.as_chunks_mut::<AUTHENTICATOR_BYTES>().0 {
        let mask = Md5::new()
            .chain_update(secret)
            .chain_update(previous)
            .finalize();
        for (byte, pad) in block.iter_mut().zip(mask) {
            *byte ^= pad;
        }
        previous.copy_from_slice(block);
    }
    Ok(bytes)
}

pub fn request(
    code: u8,
    id: u8,
    mut attrs: Attributes,
    secret: &[u8],
    access_auth: Option<Authenticator>,
    sign: bool,
) -> Result<Vec<u8>, &'static str> {
    if sign {
        attrs.push(MESSAGE_AUTHENTICATOR, &EMPTY_AUTHENTICATOR)?;
    }
    let size = HEADER_BYTES + attrs.0.len();
    let mut raw = Vec::with_capacity(size);
    raw.extend([code, id]);
    raw.extend((size as u16).to_be_bytes());
    raw.extend(access_auth.unwrap_or_default());
    raw.extend(attrs.0);
    if sign {
        let tag = mac(secret, &raw).finalize().into_bytes();
        raw[size - AUTHENTICATOR_BYTES..].copy_from_slice(&tag);
    }
    if access_auth.is_none() {
        let digest = Md5::new()
            .chain_update(&raw)
            .chain_update(secret)
            .finalize();
        raw[HEADER_PREFIX_BYTES..HEADER_BYTES].copy_from_slice(&digest);
    }
    Ok(raw)
}

pub fn authentic_response(request: &Packet<'_>, response: &Packet<'_>, secret: &[u8]) -> bool {
    let expected = Md5::new()
        .chain_update(&response.raw[..HEADER_PREFIX_BYTES])
        .chain_update(request.authenticator())
        .chain_update(&response.raw[HEADER_BYTES..])
        .chain_update(secret)
        .finalize();
    bool::from(response.authenticator().ct_eq(&expected))
}
