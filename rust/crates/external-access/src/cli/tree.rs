//! Compile the Electron command declarations into a shared, ordered prefix tree.
use super::handlers::{self, BmpSession};
use anyhow::{bail, ensure, Context, Result};
use netnexus_core::BmpReader;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::OnceLock};

const SPEC: &str = include_str!("../../../../../electron/app/cli/commands.xml");

#[derive(Deserialize)]
struct Spec {
    views: Views,
    command_groups: Groups,
}
#[derive(Deserialize)]
struct Views {
    view: Vec<View>,
}
#[derive(Deserialize)]
struct View {
    #[serde(rename = "@name")]
    name: String,
    prompt: String,
}
#[derive(Deserialize)]
struct Groups {
    group: Vec<Group>,
}
#[derive(Deserialize)]
struct Group {
    #[serde(rename = "@group-id")]
    id: String,
    elements: Elements,
    commands: Commands,
}
#[derive(Deserialize)]
struct Elements {
    element: Vec<Element>,
}
#[derive(Deserialize)]
struct Element {
    #[serde(rename = "@id")]
    id: String,
    #[serde(rename = "@type")]
    kind: String,
    #[serde(rename = "@cfg-id")]
    cfg: Option<String>,
    #[serde(rename = "@completion-provider")]
    provider: Option<String>,
    #[serde(rename = "@input-mode")]
    mode: Option<String>,
    name: String,
    description: String,
    #[serde(rename = "type")]
    parameter: Option<String>,
}
#[derive(Deserialize)]
struct Commands {
    command: Vec<Declaration>,
}
#[derive(Deserialize)]
struct Declaration {
    expression: String,
    views: String,
}

#[derive(Clone, Default, PartialEq)]
enum Kind {
    #[default]
    Keyword,
    Number(usize, usize),
    Text(usize, usize),
    Choice(Vec<String>),
}

#[derive(Clone, Default)]
struct Node {
    name: String,
    description: String,
    kind: Kind,
    capture: bool,
    provider: Option<String>,
    opaque: bool,
    children: Vec<Node>,
    command: Option<String>,
}

impl Node {
    fn element(element: Element) -> Result<Self> {
        let kind = match element.kind.as_str() {
            "keyword" => Kind::Keyword,
            "parameter" => {
                ensure!(element.cfg.is_some(), "Missing parameter ID");
                let spec = element.parameter.context("Missing parameter type")?;
                let (name, range) = spec
                    .trim()
                    .strip_suffix(')')
                    .and_then(|s| s.split_once('('))
                    .context("Invalid parameter type")?;
                if name == "enum" {
                    Kind::Choice(
                        range
                            .split(',')
                            .map(|s| s.trim().to_ascii_lowercase())
                            .collect(),
                    )
                } else {
                    let (min, max) = range.split_once('-').context("Invalid parameter bounds")?;
                    let (min, max) = (min.parse()?, max.parse()?);
                    ensure!(min <= max, "Reversed parameter bounds");
                    match name {
                        "string" => Kind::Text(min, max),
                        "uint" => Kind::Number(min, max),
                        _ => bail!("Unknown parameter type {name}"),
                    }
                }
            }
            _ => bail!("Invalid CLI element type"),
        };
        ensure!(
            matches!(element.mode.as_deref(), None | Some("normal" | "opaque")),
            "Invalid CLI input mode"
        );
        Ok(Self {
            name: element.name.trim_matches(['<', '>']).to_string(),
            description: element.description,
            kind,
            capture: element.cfg.is_some(),
            provider: element.provider,
            opaque: element.mode.as_deref() == Some("opaque"),
            ..Self::default()
        })
    }

    fn display(&self) -> String {
        match &self.kind {
            Kind::Keyword => self.name.clone(),
            Kind::Number(min, max) => format!("<uint({min}-{max})>"),
            Kind::Text(min, max) => format!("<string({min}-{max})>"),
            Kind::Choice(options) => format!("<{}>", options.join("|")),
        }
    }

    fn matches(&self, word: &str) -> bool {
        match &self.kind {
            Kind::Keyword => self.name.starts_with(&word.to_ascii_lowercase()),
            Kind::Text(min, max) => (*min..=*max).contains(&word.len()),
            Kind::Number(min, max) => {
                word.bytes().all(|c| c.is_ascii_digit())
                    && word
                        .parse::<usize>()
                        .is_ok_and(|v| (*min..=*max).contains(&v))
            }
            Kind::Choice(values) => values.iter().any(|v| v.eq_ignore_ascii_case(word)),
        }
    }

    fn child(&self, word: &str) -> Option<&Self> {
        self.children
            .iter()
            .find(|c| c.kind == Kind::Keyword && c.matches(word))
            .or_else(|| self.children.iter().find(|c| c.matches(word)))
    }

    fn register(&mut self, token: &Node) -> Result<&mut Node> {
        if let Some(index) = self.children.iter().position(|n| n.name == token.name) {
            let child = &mut self.children[index];
            ensure!(
                child.kind == token.kind
                    && child.opaque == token.opaque
                    && child.provider == token.provider,
                "Conflicting CLI declaration for {}",
                token.name
            );
            return Ok(child);
        }
        self.children.push(token.clone());
        Ok(self.children.last_mut().unwrap())
    }

    fn collect(&self, view: &str, prefix: &str, rows: &mut Vec<Vec<String>>) {
        if let Some(command) = &self.command {
            rows.push(vec![view.to_string(), command.clone(), prefix.to_string()]);
        }
        for child in &self.children {
            let next = format!("{prefix} {}", child.display());
            child.collect(view, next.trim_start(), rows);
        }
    }
}

pub(super) struct Tree {
    prompts: HashMap<String, String>,
    roots: HashMap<String, Node>,
}

pub(super) fn commands() -> Result<&'static Tree> {
    static TREE: OnceLock<Result<Tree, String>> = OnceLock::new();
    TREE.get_or_init(|| Tree::load().map_err(|err| err.to_string()))
        .as_ref()
        .map_err(|err| anyhow::anyhow!("Invalid commands.xml: {err}"))
}

impl Tree {
    fn load() -> Result<Self> {
        let spec: Spec = quick_xml::de::from_str(SPEC)?;
        let mut roots = HashMap::from([("global".into(), Node::default())]);
        let mut prompts = HashMap::new();
        for view in spec.views.view {
            roots.insert(view.name.clone(), Node::default());
            prompts.insert(view.name, view.prompt);
        }
        ensure!(
            prompts.contains_key("user") && prompts.contains_key("config"),
            "Missing CLI views"
        );
        for group in spec.command_groups.group {
            let mut tokens = HashMap::new();
            for element in group.elements.element {
                let id = element.id.clone();
                ensure!(
                    tokens.insert(id, Node::element(element)?).is_none(),
                    "Duplicate CLI element"
                );
            }
            for command in group.commands.command {
                for view in command.views.split(',') {
                    let mut current = roots.get_mut(view.trim()).context("Unknown CLI view")?;
                    let mut opaque = false;
                    ensure!(
                        !command.expression.trim().is_empty(),
                        "Missing CLI expression"
                    );
                    for id in command.expression.split_whitespace() {
                        let token = tokens.get(id).context("Unknown CLI element")?;
                        ensure!(
                            !opaque || token.kind == Kind::Keyword,
                            "Invalid opaque suffix"
                        );
                        opaque |= token.opaque;
                        current = current.register(token)?;
                    }
                    ensure!(
                        current.command.replace(group.id.clone()).is_none(),
                        "Duplicate CLI command"
                    );
                }
            }
        }
        Ok(Self { prompts, roots })
    }

    pub(super) fn prompt(&self, view: &str) -> &str {
        &self.prompts[view]
    }

    pub(super) fn rows(&self) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        for view in ["user", "config", "global"] {
            self.roots[view].collect(view, "", &mut rows);
        }
        rows
    }
}

pub(super) struct Command {
    pub group: &'static str,
    pub args: Value,
}

struct Contexts {
    nodes: Vec<&'static Node>,
    args: Value,
    prefix: String,
    start: usize,
}

pub(super) struct Suggestions {
    pub candidates: Vec<String>,
    pub text: String,
    pub start: usize,
}

// Ordinary shell-style quotes may concatenate within a token. Backslashes are literal.
fn word(text: &str) -> Result<(String, usize), &'static str> {
    let mut quote = None;
    let mut value = String::new();
    for (at, c) in text.char_indices() {
        match quote {
            Some(q) if q == c => quote = None,
            Some(_) => value.push(c),
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c.is_whitespace() => return Ok((value, at)),
            None => value.push(c),
        }
    }
    if quote.is_some() {
        return Err("Unclosed quote.");
    }
    Ok((value, text.len()))
}

// Route keys may themselves contain JSON, spaces, quotes and backslashes.
// Only strip a matching outer pair and the optional declared keyword suffix.
fn opaque(text: &str, node: &Node) -> Result<(String, usize), &'static str> {
    let raw = text.trim_end();
    let value = match raw.rsplit_once(char::is_whitespace) {
        Some((key, suffix)) if node.child(suffix).is_some() => key.trim_end(),
        _ => raw,
    };
    let inner = match value.as_bytes().first() {
        Some(c @ (b'"' | b'\'')) if value.len() >= 2 && value.as_bytes().last() == Some(c) => {
            &value[1..value.len() - 1]
        }
        Some(b'"' | b'\'') => return Err("Unclosed quote."),
        _ => value,
    };
    Ok((inner.to_owned(), value.len()))
}

pub(super) fn token_end(line: &str, start: usize) -> usize {
    word(&line[start..]).map_or(line.len(), |(_, len)| start + len)
}

impl Tree {
    fn parse(
        &'static self,
        view: &str,
        line: &str,
        partial: bool,
    ) -> Result<Contexts, &'static str> {
        let mut ctx = Contexts {
            nodes: vec![&self.roots[view], &self.roots["global"]],
            args: json!({}),
            prefix: String::new(),
            start: line.len(),
        };
        let mut remaining = line.trim_start();
        while !remaining.is_empty() {
            let (token, len) = match ctx
                .nodes
                .iter()
                .flat_map(|n| &n.children)
                .find(|n| n.opaque)
            {
                Some(node) => opaque(remaining, node)?,
                None => word(remaining)?,
            };
            if partial && remaining.len() == len {
                ctx.start = line.len() - len;
                ctx.prefix = token.to_ascii_lowercase();
                break;
            }
            ctx.nodes = ctx
                .nodes
                .iter()
                .filter_map(|node| node.child(&token))
                .collect();
            let node = ctx.nodes.first().ok_or("Invalid command.")?;
            if node.capture {
                ctx.args[&node.name] = if node.kind == Kind::Keyword {
                    Value::Bool(true)
                } else {
                    Value::String(token)
                };
            }
            remaining = remaining[len..].trim_start();
        }
        Ok(ctx)
    }

    pub(super) fn parse_command(
        &'static self,
        view: &str,
        line: &str,
    ) -> Result<Command, &'static str> {
        let ctx = self.parse(view, line, false)?;
        let group = ctx.nodes[0]
            .command
            .as_deref()
            .ok_or("Incomplete command.")?;
        Ok(Command {
            group,
            args: ctx.args,
        })
    }

    pub(super) async fn suggestions(
        &'static self,
        view: &str,
        line: &str,
        tab: bool,
        reader: &BmpReader,
        bmp: &mut BmpSession,
    ) -> Suggestions {
        let ctx = match self.parse(view, line, true) {
            Ok(ctx) => ctx,
            Err(error) => {
                return Suggestions {
                    candidates: vec![],
                    text: if tab {
                        String::new()
                    } else {
                        format!("Error: {error}\r\n")
                    },
                    start: line.len(),
                }
            }
        };
        let mut rows = Vec::new();
        let mut candidates = Vec::new();
        let prefix = &ctx.prefix;
        let mut dynamic = false;
        if prefix.is_empty() && ctx.nodes.iter().any(|n| n.command.is_some()) {
            rows.push(vec!["<cr>".into(), "Execute command".into()]);
        }
        for child in ctx.nodes.iter().flat_map(|n| &n.children) {
            if let Some(provider) = &child.provider {
                dynamic = true;
                rows.push(vec![child.display(), child.description.clone()]);
                let values = bmp
                    .candidates(reader, provider, &ctx.args)
                    .await
                    .unwrap_or_default();
                for (value, description) in values {
                    if value.starts_with(prefix) && child.matches(&value) {
                        candidates.push(value.clone());
                        rows.push(vec![value, description]);
                    }
                }
                continue;
            }
            let choices = match &child.kind {
                Kind::Choice(options) => options.as_slice(),
                Kind::Keyword => std::slice::from_ref(&child.name),
                _ => {
                    if prefix.is_empty() || child.matches(prefix) {
                        rows.push(vec![child.display(), child.description.clone()]);
                    }
                    continue;
                }
            };
            for choice in choices.iter().filter(|v| v.starts_with(prefix)) {
                rows.push(vec![choice.clone(), child.description.clone()]);
                if !line.trim().is_empty() && !line.ends_with(char::is_whitespace) {
                    candidates.push(choice.clone());
                }
            }
        }
        let text = if tab && !dynamic {
            String::new()
        } else if rows.is_empty() {
            "Error: Invalid command.\r\n".into()
        } else {
            handlers::table(&["Token", "Description"], rows)
        };
        Suggestions {
            candidates,
            text,
            start: ctx.start,
        }
    }
}
