//! RPC envelopes, editable configuration extraction and bounded reply storage.
use super::*;
use std::fmt::Write;
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
};

const MAX_ARTIFACTS: usize = 32;
const MAX_ARTIFACT_BYTES: usize = 256 * 1024 * 1024;
const MAX_DISPLAY_DEPTH: usize = 64;
const WITH_DEFAULTS: &str = "urn:ietf:params:xml:ns:yang:ietf-netconf-with-defaults";

pub(super) struct Request {
    pub id: String,
    pub operation_id: String,
    pub xml: String,
    rpc: String,
    pub operation: String,
    pub subscription: Option<String>,
    pub parameters: Value,
    pub raw: bool,
}

impl Request {
    pub fn establishing(&self) -> bool {
        matches!(
            self.operation.as_str(),
            "create-subscription" | "establish-subscription"
        )
    }
}

fn named_fragment(xml: &str, wanted: &str) -> bool {
    Document::parse(xml).is_ok_and(|doc| doc.root_element().has_tag_name(wanted))
}

fn config(xml: &str) -> Result<String> {
    ensure!(!xml.trim().is_empty(), "缺少 config XML");
    Ok(if named_fragment(xml, "config") {
        xml.to_owned()
    } else {
        format!("<config>{xml}</config>")
    })
}

fn datastore(
    input: &Value,
    key: &str,
    default: &str,
    allow_url: bool,
    allow_config: bool,
) -> Result<String> {
    let value = &input[key];
    let name = value.as_str().unwrap_or(default);
    let content = if let Some(xml) = value["config"].as_str().filter(|_| allow_config) {
        config(xml)?
    } else if let Some(url) = value["url"].as_str().or_else(|| {
        name.split_once(':')
            .filter(|(scheme, _)| matches!(*scheme, "http" | "https" | "ftp" | "sftp" | "file"))
            .map(|_| name)
    }) {
        ensure!(allow_url && !url.is_empty(), "无效的 datastore URL");
        format!("<url>{}</url>", escape(url))
    } else {
        ensure!(
            (value.is_null() || value.is_string()) && identifier(name),
            "无效 datastore"
        );
        format!("<{name}/>")
    };
    Ok(format!("<{key}>{content}</{key}>"))
}

pub(super) fn identifier(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
pub(super) fn namespaces(value: &Value) -> Result<String> {
    let mut attrs = String::new();
    for (name, ns) in value.as_object().into_iter().flatten() {
        ensure!(
            (name.is_empty() || identifier(name)) && !matches!(name.as_str(), "xml" | "xmlns"),
            "无效的 XML 命名空间前缀"
        );
        let suffix = if name.is_empty() {
            String::new()
        } else {
            format!(":{name}")
        };
        let uri = ns
            .as_str()
            .filter(|s| !s.is_empty())
            .context("缺少命名空间 URI")?;
        write!(attrs, r#" xmlns{suffix}="{}""#, escape(uri))?;
    }
    Ok(attrs)
}

fn filter(value: &Value) -> Result<String> {
    if value.is_null() || value == "" {
        return Ok(String::new());
    }
    let attrs = namespaces(&value["namespaces"])?;
    match string(value, "type") {
        "xpath" => {
            let xpath = string(value, "select");
            ensure!(!xpath.is_empty(), "缺少 XPath");
            Ok(format!(
                r#"<filter type="xpath" select="{}"{attrs}/>"#,
                escape(xpath)
            ))
        }
        "subtree" | "" => {
            let xml = value
                .as_str()
                .or(value["xml"].as_str())
                .or(value["content"].as_str())
                .context("缺少 subtree XML")?;
            ensure!(!xml.trim().is_empty(), "缺少 subtree XML");
            if value.is_string() && named_fragment(xml, "filter") {
                Ok(xml.into())
            } else {
                Ok(format!(r#"<filter type="subtree"{attrs}>{xml}</filter>"#))
            }
        }
        _ => bail!("无效的 NETCONF filter 类型"),
    }
}

pub(super) fn element(name: &str, value: &Value) -> String {
    let s = scalar(value);
    if s.is_empty() {
        String::new()
    } else {
        format!("<{name}>{}</{name}>", escape(&s))
    }
}

fn build(state: &State, v: &Value) -> Result<String> {
    let op = string(v, "operation");
    let mut body = String::new();
    match op {
        "get" | "get-config" => {
            if op == "get-config" {
                body += &datastore(v, "source", "running", true, false)?;
            }
            body += &filter(&v["filter"])?;
            let d = string(v, "withDefaults");
            if !d.is_empty() {
                ensure!(
                    matches!(d, "report-all" | "report-all-tagged" | "trim" | "explicit"),
                    "无效的 with-defaults"
                );
                write!(
                    body,
                    r#"<with-defaults xmlns="{WITH_DEFAULTS}">{d}</with-defaults>"#
                )?;
            }
        }
        "edit-config" => {
            body += &datastore(v, "target", "running", false, false)?;
            for (key, tag, values) in [
                (
                    "defaultOperation",
                    "default-operation",
                    ["merge", "replace", "none"],
                ),
                (
                    "testOption",
                    "test-option",
                    ["test-then-set", "set", "test-only"],
                ),
                (
                    "errorOption",
                    "error-option",
                    ["stop-on-error", "continue-on-error", "rollback-on-error"],
                ),
            ] {
                let s = string(v, key);
                ensure!(s.is_empty() || values.contains(&s), "无效的 {tag}");
                body += &element(tag, &v[key]);
            }
            body += &config(string(v, "config"))?;
        }
        "copy-config" => {
            body += &datastore(v, "target", "running", true, false)?;
            body += &datastore(v, "source", "running", true, true)?;
        }
        "delete-config" => body += &datastore(v, "target", "startup", true, false)?,
        "lock" | "unlock" => body += &datastore(v, "target", "running", false, false)?,
        "validate" => body += &datastore(v, "source", "candidate", true, true)?,
        "commit" | "cancel-commit" => {
            if op == "commit" {
                if v["confirmed"] == true {
                    body += "<confirmed/>";
                }
                if !v["confirmTimeout"].is_null() {
                    ensure!(
                        scalar(&v["confirmTimeout"]).parse::<u32>()? > 0,
                        "confirm-timeout 必须为正数"
                    );
                    body += &element("confirm-timeout", &v["confirmTimeout"]);
                }
                body += &element("persist", &v["persist"]);
            }
            body += &element("persist-id", &v["persistId"]);
        }
        "discard-changes" => return Ok("<discard-changes/>".into()),
        "kill-session" => {
            ensure!(
                scalar(&v["sessionId"]).parse::<u32>()? > 0,
                "Session ID 无效"
            );
            body += &element("session-id", &v["sessionId"]);
        }
        "create-subscription" => {
            return Ok(format!(
                r#"<create-subscription xmlns="{NOTIFICATION}">{}{}{}{}</create-subscription>"#,
                element("stream", &v["stream"]),
                filter(&v["filter"])?,
                element("startTime", &v["startTime"]),
                element("stopTime", &v["stopTime"])
            ))
        }
        "establish-subscription"
        | "modify-subscription"
        | "delete-subscription"
        | "kill-subscription"
        | "resync-subscription" => return subscriptions::build(state, v),
        _ => {
            return Err(failure(
                "NETCONF_UNSUPPORTED_OPERATION",
                "不支持的 NETCONF 操作",
                Value::Null,
            ))
        }
    }
    Ok(format!("<{op}>{body}</{op}>"))
}

pub(super) fn prepare(
    state: &mut State,
    input: Value,
    internal: Option<String>,
) -> Result<Request> {
    let raw = internal.is_some();
    let rpc = match internal {
        Some(xml) => xml,
        None => build(state, &input)?,
    };
    if rpc.len() > MAX_RPC_BYTES {
        return Err(failure(
            "NETCONF_RPC_TOO_LARGE",
            "NETCONF RPC 超过大小限制",
            Value::Null,
        ));
    }
    ensure!(
        !rpc.is_empty() && !rpc.contains("]]>]]>"),
        "NETCONF RPC 为空或包含非法结束标记"
    );
    if rpc.contains("<!DOCTYPE") || rpc.contains("<!ENTITY") {
        return Err(failure(
            "NETCONF_UNSAFE_XML",
            "NETCONF XML 不允许 DTD 或实体声明",
            Value::Null,
        ));
    }
    let doc = Document::parse(&rpc).context("无效的 NETCONF RPC XML")?;
    let root = doc.root_element();
    let envelope = root.has_tag_name("rpc");
    let mut id = scalar(&input["messageId"]);
    if envelope {
        ensure!(
            root.tag_name().namespace() == Some(BASE),
            "RPC 命名空间无效"
        );
        if let Some(found) = root.attribute("message-id") {
            ensure!(
                !found.is_empty() && (id.is_empty() || id == found),
                "RPC message-id 不匹配"
            );
            id = found.to_owned();
        }
    }
    if id.is_empty() {
        loop {
            id = state.next_id.to_string();
            state.next_id = state.next_id.checked_add(1).context("RPC ID 耗尽")?;
            if !state.retired.contains(&id) && !state.pending.contains_key(&id) {
                break;
            }
        }
    }
    let xml = if envelope {
        let mut body = rpc.clone();
        if root.attribute("message-id").is_none() {
            let start = root.range().start;
            let index = rpc[start..]
                .find([' ', '\n', '\r', '\t', '>'])
                .context("无效的 RPC")?;
            body.insert_str(start + index, &format!(r#" message-id="{}""#, escape(&id)));
        }
        body
    } else {
        format!(
            r#"<rpc xmlns="{BASE}" message-id="{}">{rpc}</rpc>"#,
            escape(&id)
        )
    };
    let doc = Document::parse(&xml)?;
    let mut ops = doc.root_element().children().filter(Node::is_element);
    let op = ops.next().context("RPC 缺少操作")?;
    ensure!(
        ops.next().is_none() && !op.has_tag_name((BASE, "rpc")),
        "RPC 只能包含一个操作"
    );
    let (operation, subscription, parameters) = subscriptions::classify(state, op)?;
    Ok(Request {
        id,
        operation_id: string(&input, "operationId").to_owned(),
        xml,
        rpc,
        operation,
        subscription,
        parameters,
        raw,
    })
}

pub(super) fn require_success(root: Node<'_, '_>) -> Result<()> {
    if let Some(e) = child(root, "rpc-error") {
        bail!(
            "{}",
            text(e, "error-message")
                .or_else(|| text(e, "error-tag"))
                .unwrap_or("NETCONF rpc-error")
        );
    }
    Ok(())
}

// Keep the complete wire image for saving and model retrieval. Only the RPC
// envelope needs a DOM for correlation and rpc-error / subscription details.
// In particular a data tree may contain millions of nodes, arbitrary prefixes,
// and text resembling a closing tag inside CDATA or comments.
pub(super) fn compact_envelope(xml: &str) -> Result<Option<String>> {
    use quick_xml::{events::Event, Reader};
    let xml = xml.trim_start_matches('\u{feff}');
    let mut reader = Reader::from_str(xml);
    let mut depth = 0usize;
    let mut copied = 0;
    let mut envelope = String::new();
    loop {
        match reader.read_event()? {
            Event::Start(tag) => {
                let local = tag.local_name();
                if depth == 0 && local.as_ref() != "rpc-reply" {
                    return Ok(None);
                }
                if depth == 1 && local.as_ref() == "data" {
                    let span = reader.read_to_end(tag.name())?;
                    envelope.push_str(
                        xml.get(copied..span.start as usize)
                            .context("NETCONF data 起始位置无效")?,
                    );
                    copied = span.end as usize;
                } else {
                    depth += 1;
                }
            }
            Event::End(_) => depth = depth.checked_sub(1).context("NETCONF XML 无效")?,
            Event::DocType(_) => bail!("NETCONF XML 不允许 DTD"),
            Event::Eof => break,
            _ => {}
        }
    }
    ensure!(depth == 0, "NETCONF XML 不完整");
    if copied == 0 {
        return Ok(None);
    }
    envelope.push_str(xml.get(copied..).context("NETCONF data 结束位置无效")?);
    Ok(Some(envelope))
}

// Keep the editor's small-reply projection shallow even for deeply nested XML.
fn parsed(node: Node<'_, '_>, depth: usize) -> Value {
    if depth >= MAX_DISPLAY_DEPTH {
        return Value::Null;
    }
    let mut obj = json!({});
    for attr in node.attributes() {
        obj[format!("@_{}", attr.name())] = json!(attr.value());
    }
    for c in node.children().filter(Node::is_element) {
        let entry = &mut obj[c.tag_name().name()];
        let value = parsed(c, depth + 1);
        if let Some(items) = entry.as_array_mut() {
            items.push(value)
        } else if entry.is_null() {
            *entry = value
        } else {
            *entry = Value::Array(vec![entry.take(), value])
        }
    }
    let content: String = node
        .children()
        .filter(Node::is_text)
        .filter_map(|t| t.text())
        .collect();
    if obj.as_object().unwrap().is_empty() {
        return json!(content);
    }
    if !content.trim().is_empty() {
        obj["#text"] = json!(content);
    }
    obj
}

fn config_payload(root: Node<'_, '_>, out: &mut Value) -> Result<()> {
    ensure!(
        root.children()
            .all(|n| !n.is_text() || n.text().unwrap_or_default().trim().is_empty()),
        "get-config 响应含无效的文本"
    );
    let mut nodes = root.children().filter(|n| n.has_tag_name((BASE, "data")));
    let data = nodes.next().context("get-config 缺少 data")?;
    ensure!(nodes.next().is_none(), "get-config 含多个 data");
    for n in data.descendants().filter(Node::is_element) {
        if n.has_attribute((BASE, "operation")) || n.has_attribute("operation") {
            return Err(failure(
                "NETCONF_CONFIG_UNSAFE_OPERATION",
                "get-config 内容含 NETCONF 操作属性",
                Value::Null,
            ));
        }
    }
    let mut xml = format!(r#"<config xmlns="{BASE}""#);
    for ns in data.namespaces() {
        if let Some(name) = ns.name().filter(|n| *n != "xml") {
            write!(xml, r#" xmlns:{name}="{}""#, escape(ns.uri()))?;
        }
    }
    xml.push('>');
    let source = root.document().input_text();
    let mut empty = true;
    for n in data.children() {
        ensure!(
            !n.is_text() || n.text().unwrap_or_default().trim().is_empty(),
            "get-config 含无效的文本"
        );
        if n.is_element() {
            empty = false;
        }
        let raw = &source[n.range()];
        if n.is_element()
            && n.default_namespace() != Some(BASE)
            && !raw.split('>').next().unwrap_or_default().contains("xmlns=")
        {
            let idx = raw
                .find([' ', '\n', '\r', '\t', '/', '>'])
                .context("无效的配置 XML")?;
            write!(
                xml,
                r#"{} xmlns="{}"{}"#,
                &raw[..idx],
                escape(n.default_namespace().unwrap_or_default()),
                &raw[idx..]
            )?;
        } else {
            xml += raw;
        }
    }
    xml += "</config>";
    Document::parse(&xml)?;
    out["configXml"] = json!(xml);
    out["empty"] = json!(empty);
    out["sourceMessageId"] = out["messageId"].clone();
    Ok(())
}

impl Reply {
    pub(super) fn result(&self, extract: bool, elapsed: Duration) -> Result<Value> {
        let doc = Document::parse(self.envelope.as_deref().unwrap_or(&self.xml))?;
        let root = doc.root_element();
        let large = self.xml.len() > INLINE_REPLY_BYTES;
        let errors:Vec<_>=children(root,"rpc-error").map(|e|json!({
            "type":text(e,"error-type"),"tag":text(e,"error-tag"),"severity":text(e,"error-severity"),
            "appTag":text(e,"error-app-tag"),"path":text(e,"error-path"),"message":text(e,"error-message"),
            "messageLanguage":child(e,"error-message").and_then(|n|n.attribute(("http://www.w3.org/XML/1998/namespace","lang"))),
            "info":child(e,"error-info").filter(|n|n.range().len()<=INLINE_REPLY_BYTES).map(|n|parsed(n,0))
        })).collect();
        let mut out = json!({"rpc":self.request.rpc,"requestXml":self.request.xml,"messageId":self.request.id,
            "ok":child(root,"ok").is_some(),"duration":elapsed.as_millis(),"replyBytes":self.xml.len(),"replyTruncated":large,
            "errors":errors,"subscription":self.subscription});
        if !large {
            out["reply"] = json!(self.xml);
            out["xml"] = json!(self.xml);
            out["replyPreviewBytes"] = json!(self.xml.len());
            out["data"] = json!(child(root, "data").map(|n| parsed(n, 0)));
        }
        if extract && errors.is_empty() {
            if large {
                out["configTruncated"] = json!(true)
            } else {
                config_payload(root, &mut out)?
            }
        }
        Ok(out)
    }
}

#[derive(Default)]
pub(super) struct Artifacts {
    entries: VecDeque<(String, File, usize)>,
    bytes: usize,
}
impl Artifacts {
    pub async fn save(&mut self, xml: &str, out: &mut Value) {
        let marker = format!(
            "\n<!-- NetNexus：响应共 {} 字节，中间内容未载入；可另存完整响应 -->\n",
            xml.len()
        );
        let budget = INLINE_REPLY_BYTES - marker.len();
        let head = budget * 3 / 4;
        let tail = budget - head;
        let preview = format!(
            "{}{}{}",
            &xml[..xml.floor_char_boundary(head)],
            marker,
            &xml[xml.ceil_char_boundary(xml.len() - tail)..]
        );
        out["replyPreviewBytes"] = json!(preview.len());
        out["reply"] = json!(preview);
        let result = async {
            let mut file = File::from_std(tempfile::tempfile()?);
            file.write_all(xml.as_bytes()).await?;
            file.flush().await?;
            anyhow::Ok(file)
        }
        .await;
        match result {
            Ok(file) => {
                let token = Uuid::new_v4().to_string();
                out["replyFileToken"] = json!(token);
                self.entries.push_back((token, file, xml.len()));
                self.bytes += xml.len();
                while self.entries.len() > MAX_ARTIFACTS || self.bytes > MAX_ARTIFACT_BYTES {
                    self.bytes -= self.entries.pop_front().unwrap().2;
                }
            }
            Err(_) => {
                out["replyArtifactError"] = json!({"code":"NETCONF_RPC_REPLY_ARTIFACT_WRITE_FAILED","message":"保存完整响应失败"})
            }
        }
    }
    pub async fn load(&mut self, token: &str) -> Result<Value> {
        let (_, file, size) = self
            .entries
            .iter_mut()
            .find(|(id, _, _)| id == token)
            .context("响应文件已失效")?;
        file.rewind().await?;
        let mut content = String::with_capacity(*size);
        file.read_to_string(&mut content).await?;
        ensure!(content.len() == *size, "完整响应文件长度不正确");
        Ok(json!({"content": content}))
    }
}
