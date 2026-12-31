//! What coding agents do with a page, through its developer tools.

use std::collections::HashMap;
use std::fmt::Write;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use cef::{BrowserHost, ImplBrowser, ImplBrowserHost};
use knui_wire::{Act, Failure, Site};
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
/// The role of a whole document, whose name is its title.
const ROOT: &str = "RootWebArea";

/// Does something with a page that is at `site`. Takes its time, so not on a thread that others wait for.
pub(crate) fn act(
    page: &BrowserHost,
    tools: &DevTools,
    site: &Site,
    act: Act,
) -> Result<String, Failure> {
    let loads = || {
        page.browser()
            .is_some_and(|browser| browser.is_loading() == 1)
    };
    let begin = Instant::now();
    while loads() && begin.elapsed() < LOAD {
        thread::sleep(LOAD_CHECK);
    }
    let calls = Calls {
        tools,
        until: Instant::now() + ANSWER,
    };
    match act {
        Act::Read => calls.read(site),
    }
}

/// Calls that have to be answered in time.
struct Calls<'a> {
    tools: &'a DevTools,
    until: Instant,
}

impl Calls<'_> {
    fn ask<T: DeserializeOwned>(&self, method: &str, params: Value) -> Result<T, Failure> {
        let (to, answer) = mpsc::sync_channel(1);
        self.tools.call(method, &params, move |answer| {
            // It fails only if it came too late.
            let _ = to.try_send(answer.to_vec());
        });
        let left = self.until.saturating_duration_since(Instant::now());
        let answer = answer.recv_timeout(left).map_err(|_| Failure::NoAnswer)?;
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

    fn read(&self, site: &Site) -> Result<String, Failure> {
        let documents = self.documents(site)?;
        let mut outline = Outline::default();
        for Document { id, .. } in &documents {
            let tree: Tree = self.ask("Accessibility.getFullAXTree", json!({ "frameId": id }))?;
            outline.add(&tree.nodes);
        }
        // Else some of it can be from another site.
        let now = self.documents(site)?;
        if !documents.iter().all(|document| now.contains(document)) {
            return Err(Failure::Elsewhere);
        }
        Ok(outline.text)
    }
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
    fn line(&self, role: &str) -> Option<String> {
        let (name, value) = (self.name.text(), self.value.text());
        if role == "StaticText" {
            return Some(name).filter(|name| !name.is_empty());
        }
        if name.is_empty() && value.is_empty() && !self.can_be_used() {
            return None;
        }
        let mut line = if role == ROOT { "page" } else { role }.to_owned();
        for text in [&name, &value] {
            if !text.is_empty() {
                let _ = write!(line, " \"{text}\"");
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
    fn add(&mut self, nodes: &[Node]) {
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
            let line = node.line(&role).filter(|_| !node.ignored);
            let is_said = role == "StaticText"
                && said.is_some_and(|at: usize| {
                    line.as_ref().is_some_and(|line| lines[at].contains(line))
                });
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
        outline.add(&nodes);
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
            { "nodeId": "5", "role": { "value": "textbox" }, "value": { "value": 7 }, "properties": is_usable },
            { "nodeId": "6", "role": { "value": "generic" }, "childIds": ["9"] },
            { "nodeId": "9", "role": { "value": "StaticText" }, "name": { "value": "Hi" } },
            { "nodeId": "7", "role": { "value": "link" }, "name": { "value": "More" }, "properties": link },
            { "nodeId": "8", "role": { "value": "region" }, "name": { "value": "Hi all" }, "childIds": ["10"] },
            { "nodeId": "10", "role": { "value": "StaticText" }, "name": { "value": "Hi" } },
        ]));
        let wanted = "page \"Title\"\nheading \"Hi you\"\ntextbox \"7\"\nHi\nlink \"More\" https://a.example/\nregion \"Hi all\"\n  Hi\n";
        assert_eq!(text, wanted);
    }

    #[test]
    fn an_outline_ends_before_it_gets_too_long() {
        let deep = |at: usize| json!({ "nodeId": at.to_string(), "role": { "value": "StaticText" }, "name": { "value": "x".repeat(99) }, "childIds": [(at + 1).to_string()] });
        let text = outline((0..100_000).map(deep).collect());
        assert!(text.len() < MOST_TEXT + 100 && text.ends_with("all that fits.\n"));
    }
}
