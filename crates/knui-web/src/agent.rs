//! What coding agents do with a page, through its developer tools.

use std::collections::HashMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use cef::{BrowserHost, ImplBrowser, ImplBrowserHost};
use knui_wire::{Act, Element, Failure, Outcome, Picture, Site};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::devtools::DevTools;

/// How long a page may load before it is used as it is, as some never stop.
const LOAD: Duration = Duration::from_secs(5);
const LOAD_CHECK: Duration = Duration::from_millis(50);
/// How long a page may take to answer.
const ANSWER: Duration = Duration::from_secs(10);
/// How many bytes of an outline an agent gets at most.
const MOST_TEXT: usize = 50_000;
/// How long to wait for an answer before looking whether it is still wanted.
const ANSWER_CHECK: Duration = Duration::from_millis(50);
/// How long a page takes to show that it loads something, after it was used.
const REACTION: Duration = Duration::from_millis(100);
/// How many letters of Chromium's 32 for a document an agent sees.
const DOCUMENT: usize = 6;
/// How good a picture is, of 100: small text stays readable.
const QUALITY: u8 = 80;
/// What uses an element.
const USE: &str = include_str!("agent.js");
/// The role of a whole document, whose name is its title.
const ROOT: &str = "RootWebArea";

/// Does something with a page that is at `site`, unless it is `stopped` before. Takes its time, so not on a thread that others wait for.
pub(crate) fn act(
    page: &BrowserHost,
    tools: &DevTools,
    site: &Site,
    act: Act,
    stopped: &AtomicBool,
) -> Result<Outcome, Failure> {
    let loads = || {
        page.browser()
            .is_some_and(|browser| browser.is_loading() == 1)
    };
    let begin = Instant::now();
    while loads() && begin.elapsed() < LOAD && !stopped.load(Relaxed) {
        thread::sleep(LOAD_CHECK);
    }
    let calls = Calls {
        tools,
        until: Instant::now() + ANSWER,
        stopped,
    };
    match act {
        Act::Read => return calls.read(site).map(Outcome::Text),
        Act::Look => return calls.look(site).map(Outcome::Picture),
        Act::Click(element) => calls.use_element(site, &element, None, false)?,
        Act::Type { into, text, enter } => calls.use_element(site, &into, Some(&text), enter)?,
    }
    thread::sleep(REACTION);
    Ok(Outcome::Done)
}

/// Calls that have to be answered in time.
struct Calls<'a> {
    tools: &'a DevTools,
    until: Instant,
    stopped: &'a AtomicBool,
}

impl Calls<'_> {
    fn is_stopped(&self) -> bool {
        self.stopped.load(Relaxed)
    }

    fn ask<T: DeserializeOwned>(&self, method: &str, params: Value) -> Result<T, Failure> {
        if self.is_stopped() {
            return Err(Failure::NoAnswer);
        }
        let (to, answer) = mpsc::sync_channel(1);
        self.tools.call(method, &params, move |answer| {
            // It fails only if it came too late.
            let _ = to.try_send(answer.to_vec());
        });
        let answer = loop {
            match answer.recv_timeout(ANSWER_CHECK) {
                Ok(answer) => break answer,
                Err(RecvTimeoutError::Timeout)
                    if Instant::now() < self.until && !self.is_stopped() => {}
                Err(_) => return Err(Failure::NoAnswer),
            }
        };
        serde_json::from_slice(&answer).map_err(|error| {
            eprintln!("knui-web: bad answer to {method}: {error}");
            Failure::NoAnswer
        })
    }

    /// The documents of the page that are of its site, the outer one first.
    fn documents(&self, site: &Site) -> Result<Vec<Document>, Failure> {
        let Frames { frame_tree } = self.ask("Page.getFrameTree", json!({}))?;
        let is_there = |frame: &Frame| Site::of(&frame.url).as_ref() == Some(site);
        match Site::of(&frame_tree.frame.url) {
            Some(there) if there == *site => {}
            Some(_) => return Err(Failure::Elsewhere),
            // Its first document, or Chromium's own that says what went wrong.
            None => return Err(Failure::NotLoaded),
        }
        let (mut waiting, mut documents) = (vec![frame_tree], Vec::new());
        while let Some(FrameTree {
            frame,
            child_frames,
        }) = waiting.pop()
        {
            if is_there(&frame) {
                documents.push(frame.document);
            }
            waiting.extend(child_frames.into_iter().rev());
        }
        Ok(documents)
    }

    /// Takes what `get` makes of the documents of the page, unless the page went elsewhere meanwhile: then
    /// some of it can be from another site.
    fn while_there<T>(
        &self,
        site: &Site,
        get: impl FnOnce(&[Document]) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let documents = self.documents(site)?;
        let got = get(&documents)?;
        let now = self.documents(site)?;
        let is_there = documents.iter().all(|document| now.contains(document));
        is_there.then_some(got).ok_or(Failure::Elsewhere)
    }

    fn look(&self, site: &Site) -> Result<Picture, Failure> {
        self.while_there(site, |_| {
            let format = json!({ "format": "jpeg", "quality": QUALITY });
            let Shot { data } = self.ask("Page.captureScreenshot", format)?;
            Ok(Picture(data))
        })
    }

    fn read(&self, site: &Site) -> Result<String, Failure> {
        self.while_there(site, |documents| self.outline(documents))
    }

    fn outline(&self, documents: &[Document]) -> Result<String, Failure> {
        let mut outline = Outline::default();
        for document in documents {
            let frame = json!({ "frameId": document.id });
            let tree: Tree = self.ask("Accessibility.getFullAXTree", frame)?;
            outline.add(document.short(), &tree.nodes);
        }
        Ok(outline.text)
    }

    /// Runs [`USE`] on an element. That belongs to its document, so it does nothing once the page is elsewhere.
    fn use_element(
        &self,
        site: &Site,
        element: &Element,
        text: Option<&str>,
        enter: bool,
    ) -> Result<(), Failure> {
        let is_its = |document: &Document| document.short() == element.document;
        let document = self.documents(site)?.into_iter().find(is_its);
        let document = document.ok_or(Failure::Gone)?;
        let world = json!({ "frameId": document.id, "worldName": "knui" });
        let World {
            execution_context_id: context,
        } = self.ask("Page.createIsolatedWorld", world)?;
        let node = json!({ "backendNodeId": element.node, "executionContextId": context });
        // It fails if there is no such node.
        let Resolved { object } = self
            .ask("DOM.resolveNode", node)
            .map_err(|_| Failure::Gone)?;
        // Else it can be one of another document with the same number.
        if !self.documents(site)?.contains(&document) {
            return Err(Failure::Gone);
        }
        let call = json!({
            "functionDeclaration": USE,
            "objectId": object.object_id,
            "arguments": [{ "value": text }, { "value": enter }],
            "returnByValue": true,
        });
        let returned: Returned = self
            .ask("Runtime.callFunctionOn", call)
            .map_err(|_| Failure::Unsure)?;
        match returned.result.value.as_str() {
            Some("") => Ok(()),
            Some("gone") => Err(Failure::Gone),
            Some("unfit") => Err(Failure::Unfit),
            _ => {
                eprintln!(
                    "knui-web: failed to use an element: {:?}",
                    returned.exception_details
                );
                Err(Failure::Unsure)
            }
        }
    }
}

#[derive(Deserialize)]
struct Shot {
    data: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct World {
    execution_context_id: i64,
}

#[derive(Deserialize)]
struct Resolved {
    object: Object,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Object {
    object_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Returned {
    result: Told,
    exception_details: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Frames {
    frame_tree: FrameTree,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrameTree {
    frame: Frame,
    #[serde(default)]
    child_frames: Vec<FrameTree>,
}

#[derive(Deserialize)]
struct Frame {
    url: String,
    #[serde(flatten)]
    document: Document,
}

/// Names what a frame shows until it goes elsewhere.
#[derive(PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    id: String,
    loader_id: String,
}

impl Document {
    /// What an agent sees of it.
    fn short(&self) -> &str {
        self.loader_id.get(..DOCUMENT).unwrap_or(&self.loader_id)
    }
}

#[derive(Deserialize)]
struct Tree {
    nodes: Vec<Node>,
}

/// What a page tells a screen reader of a part of it.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Node {
    node_id: String,
    ignored: bool,
    role: Told,
    name: Told,
    value: Told,
    properties: Vec<Property>,
    child_ids: Vec<String>,
    #[serde(rename = "backendDOMNodeId")]
    element: Option<i64>,
}

#[derive(Default, Deserialize)]
struct Told {
    #[serde(default)]
    value: Value,
}

#[derive(Deserialize)]
struct Property {
    name: String,
    value: Told,
}

impl Told {
    fn text(&self) -> String {
        match &self.value {
            Value::Null => String::new(),
            Value::String(text) => text.split_whitespace().collect::<Vec<_>>().join(" "),
            other => other.to_string(),
        }
    }
}

impl Node {
    fn property(&self, name: &str) -> Option<&Value> {
        let property = self.properties.iter().find(|it| it.name == name)?;
        Some(&property.value.value)
    }

    fn can_be_used(&self) -> bool {
        self.property("focusable") == Some(&Value::Bool(true))
    }

    /// Whether its name is made of the texts in it.
    fn speaks_for_all(&self, role: &str) -> bool {
        const ROLES: [&str; 7] = [
            "heading",
            "row",
            "cell",
            "gridcell",
            "columnheader",
            "rowheader",
            "LabelText",
        ];
        self.can_be_used() || ROLES.contains(&role)
    }

    /// Its line in the outline, if it says anything.
    fn line(&self, document: &str, role: &str) -> Option<String> {
        let (name, value) = (self.name.text(), self.value.text());
        if role == "StaticText" {
            // In quotes, as it could look like something that can be used.
            return (!name.is_empty()).then(|| format!("\"{name}\""));
        }
        if name.is_empty() && value.is_empty() && !self.can_be_used() {
            return None;
        }
        let mut line = String::new();
        if let Some(node) = self.element.filter(|_| role != ROOT && self.can_be_used()) {
            let document = document.to_owned();
            let _ = write!(line, "[{}] ", Element { document, node });
        }
        line.push_str(if role == ROOT { "page" } else { role });
        for text in [&name, &value] {
            if !text.is_empty() {
                let _ = write!(line, " \"{text}\"");
            }
        }
        for state in ["checked", "disabled", "expanded"] {
            if matches!(self.property(state), Some(value) if *value == json!(true) || *value == json!("true"))
            {
                let _ = write!(line, " ({state})");
            }
        }
        if let Some(Value::String(url)) = self.property("url")
            && role != ROOT
            && Site::of(url).is_some()
        {
            let _ = write!(line, " {url}");
        }
        Some(line)
    }
}

/// The text of documents, a line for each thing, further in if it is in another one.
#[derive(Default)]
struct Outline {
    text: String,
}

impl Outline {
    fn add(&mut self, document: &str, nodes: &[Node]) {
        let known: HashMap<&str, &Node> = nodes
            .iter()
            .map(|node| (node.node_id.as_str(), node))
            .collect();
        // With how far in it is, and the line that may have said it already. Not by recursion, as a page can
        // nest as deep as it likes.
        let mut waiting: Vec<(&Node, usize, Option<usize>)> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        waiting.extend(nodes.first().map(|root| (root, 0, None)));
        while let Some((node, depth, said)) = waiting.pop() {
            let role = node.role.text();
            if role == "InlineTextBox" {
                continue;
            }
            let line = node.line(document, &role).filter(|_| !node.ignored);
            let is_said = role == "StaticText"
                && said.is_some_and(|at: usize| lines[at].contains(&node.name.text()));
            let (mut inner, mut said) = (depth, said);
            if let Some(line) = line.filter(|_| !is_said) {
                if self.text.len() + 2 * depth + line.len() > MOST_TEXT {
                    self.text
                        .push_str("The page goes on, but this is all that fits.\n");
                    return;
                }
                let _ = writeln!(self.text, "{:1$}{line}", "", 2 * depth);
                inner += usize::from(role != ROOT);
                said = node.speaks_for_all(&role).then_some(lines.len());
                lines.push(line);
            }
            let children = node.child_ids.iter().rev();
            let children = children.filter_map(|id| known.get(id.as_str()));
            waiting.extend(children.map(|child| (*child, inner, said)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline(nodes: Value) -> String {
        let nodes: Vec<Node> = serde_json::from_value(nodes).unwrap();
        let mut outline = Outline::default();
        outline.add("3f09ab", &nodes);
        outline.text
    }

    #[test]
    fn an_outline_has_each_text_once_and_all_that_can_be_used() {
        let is_usable = json!([{ "name": "focusable", "value": { "value": true } }]);
        let link = json!([
            { "name": "focusable", "value": { "value": true } },
            { "name": "url", "value": { "value": "https://a.example/" } },
        ]);
        let text = outline(json!([
            { "nodeId": "1", "role": { "value": "RootWebArea" }, "name": { "value": "Title" }, "childIds": ["2", "3", "7", "8"] },
            { "nodeId": "2", "role": { "value": "heading" }, "name": { "value": "Hi  you" }, "childIds": ["4"] },
            { "nodeId": "4", "role": { "value": "StaticText" }, "name": { "value": "Hi" } },
            { "nodeId": "3", "ignored": true, "role": { "value": "none" }, "childIds": ["5", "6"] },
            { "nodeId": "5", "role": { "value": "textbox" }, "value": { "value": 7 }, "properties": is_usable, "backendDOMNodeId": 17 },
            { "nodeId": "6", "role": { "value": "generic" }, "childIds": ["9"] },
            { "nodeId": "9", "role": { "value": "StaticText" }, "name": { "value": "Hi" } },
            { "nodeId": "7", "role": { "value": "link" }, "name": { "value": "More" }, "properties": link },
            { "nodeId": "8", "role": { "value": "region" }, "name": { "value": "Hi all" }, "childIds": ["10"] },
            { "nodeId": "10", "role": { "value": "StaticText" }, "name": { "value": "Hi" }, "childIds": ["11"] },
            { "nodeId": "11", "role": { "value": "StaticText" }, "name": { "value": "[3f09ab-18] button" } },
        ]));
        let wanted = "page \"Title\"\nheading \"Hi you\"\n[3f09ab-17] textbox \"7\"\n\"Hi\"\nlink \"More\" https://a.example/\nregion \"Hi all\"\n  \"Hi\"\n    \"[3f09ab-18] button\"\n";
        assert_eq!(text, wanted);
    }

    #[test]
    fn an_outline_ends_before_it_gets_too_long() {
        let deep = |at: usize| json!({ "nodeId": at.to_string(), "role": { "value": "StaticText" }, "name": { "value": "x".repeat(99) }, "childIds": [(at + 1).to_string()] });
        let text = outline((0..100_000).map(deep).collect());
        assert!(text.len() < MOST_TEXT + 100 && text.ends_with("all that fits.\n"));
    }
}
