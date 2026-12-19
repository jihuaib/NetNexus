use base64::{engine::general_purpose, Engine};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::oneshot;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    pub host: String,
    pub port: u16,
    pub local_port: Option<u16>,
    pub timeout: Option<u64>,
}

impl Options {
    pub fn parse(input: Value) -> Result<Self, String> {
        let mut options: Self = serde_json::from_value(input).map_err(|_| "地址或端口参数无效")?;
        options.host = host(&options.host)?;
        if options.port == 0 {
            return Err("端口范围为 1 ~ 65535".into());
        }
        if options.timeout.is_some_and(|t| t > 600_000) {
            return Err("超时时间不能超过 600000 毫秒".into());
        }
        Ok(options)
    }
}

fn host(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 255 || value.contains('\0') {
        return Err("请输入有效的目标地址".into());
    }
    Ok(value.to_owned())
}

pub struct Write {
    pub bytes: Vec<u8>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub reply: oneshot::Sender<Result<Value, String>>,
}

impl Write {
    pub fn parse(
        input: Value,
        reply: oneshot::Sender<Result<Value, String>>,
    ) -> Result<Self, String> {
        let data = input["data"].as_str().ok_or("缺少报文内容")?;
        let encoding = input["encoding"].as_str().unwrap_or("utf8");
        let bytes = match encoding.to_ascii_lowercase().as_str() {
            "hex" => {
                let digits: String = data
                    .chars()
                    .filter(|c| !c.is_whitespace() && !matches!(c, ':' | ',' | '-'))
                    .collect();
                hex::decode(digits).map_err(|_| "无效的十六进制报文")?
            }
            "base64" => {
                let text: String = data.chars().filter(|c| !c.is_whitespace()).collect();
                let text = text.replace('-', "+").replace('_', "/");
                general_purpose::STANDARD
                    .decode(&text)
                    .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(&text))
                    .map_err(|_| "无效的 Base64 报文")?
            }
            "utf8" => data.as_bytes().to_vec(),
            _ => return Err("不支持的报文编码".into()),
        };
        if bytes.is_empty() {
            return Err("报文内容为空".into());
        }
        let host = input["host"].as_str().map(host).transpose()?;
        let port = if input["port"].is_null() {
            None
        } else {
            Some(
                input["port"]
                    .as_u64()
                    .filter(|p| (1..=65535).contains(p))
                    .ok_or("端口范围为 1 ~ 65535")? as u16,
            )
        };
        Ok(Self {
            bytes,
            host,
            port,
            reply,
        })
    }
}
