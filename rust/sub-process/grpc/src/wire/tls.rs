//! Only PEM contents selected by the user reach the worker. A display path
//! must never turn into an arbitrary file read on the server.
use super::*;
use tonic::transport::{Certificate, ClientTlsConfig, Identity, ServerTlsConfig};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

fn identity(input: &Value, required: bool) -> Result<Option<Identity>> {
    let cert = text(&input["tlsCertPem"]);
    let key = text(&input["tlsKeyPem"]);
    if !required
        && cert.is_empty()
        && key.is_empty()
        && text(&input["tlsCertPath"]).is_empty()
        && text(&input["tlsKeyPath"]).is_empty()
    {
        return Ok(None);
    }
    ensure!(!cert.is_empty(), "请选择 TLS 证书文件");
    ensure!(!key.is_empty(), "请选择 TLS 私钥文件");
    Ok(Some(Identity::from_pem(cert, key)))
}

fn ca(input: &Value) -> Result<Option<Certificate>> {
    let pem = text(&input["tlsCaPem"]);
    if pem.is_empty() {
        ensure!(text(&input["tlsCaPath"]).is_empty(), "请选择 TLS CA 文件");
        Ok(None)
    } else {
        Ok(Some(Certificate::from_pem(pem)))
    }
}

pub(super) fn server(input: &Value) -> Result<ServerTlsConfig> {
    let id = identity(input, true)?.ok_or_else(|| anyhow!("请选择服务端 TLS 证书和私钥"))?;
    let mut config = ServerTlsConfig::new()
        .identity(id)
        .timeout(HANDSHAKE_TIMEOUT);
    let required = input["tlsRequireClientCert"] == true;
    if let Some(cert) = ca(input)? {
        config = config.client_ca_root(cert).client_auth_optional(!required);
    } else {
        ensure!(!required, "双向 TLS 须选择验证客户端证书的 CA 文件");
    }
    Ok(config)
}

pub(super) fn client(input: &Value) -> Result<ClientTlsConfig> {
    let mut config = ClientTlsConfig::new().timeout(HANDSHAKE_TIMEOUT);
    config = if let Some(cert) = ca(input)? {
        config.ca_certificate(cert)
    } else {
        config.with_native_roots()
    };
    let override_name = text(&input["tlsServerName"]);
    if !override_name.is_empty() {
        config = config.domain_name(override_name);
    }
    if let Some(id) = identity(input, false)? {
        config = config.identity(id);
    }
    Ok(config)
}
