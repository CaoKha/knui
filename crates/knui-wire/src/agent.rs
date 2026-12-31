//! What coding agents do with pages: what `knui-mcp` asks the app, and the app its web engine.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

use crate::PageId;

/// From `knui-mcp` to the app, which gives one [`Reply`] before it reads the next.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// What the agent calls itself.
    pub agent: String,
    pub ask: Ask,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ask {
    /// Which pages it may use.
    List,
    Open {
        url: String,
    },
    /// Only a page that it opened.
    Close {
        page: PageId,
    },
    Act {
        page: PageId,
        act: Act,
    },
}

/// For the agent to read.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    Done(String),
    Picture { said: String, picture: Picture },
    Refused(String),
}

/// What the engine does with a page for an agent.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Act {
    /// Its text and what can be used in it, as an outline.
    Read,
    /// A picture of the part that shows, or would if the page were in sight.
    Look,
    Click(Element),
    /// Puts text into a field in place of what is there, or picks what a list calls so.
    Type {
        into: Element,
        text: String,
        /// Whether to press Enter then.
        enter: bool,
    },
}

/// What came of an [`Act`].
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// From the page.
    Text(String),
    Picture(Picture),
    Done,
}

/// A JPEG in Base64.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture(pub String);

/// Something that can be used in a page, as long as the page shows the same document. An agent sees it as
/// text such as `3f09ab-17`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Element {
    /// The start of what Chromium calls the document.
    pub document: String,
    pub node: i64,
}

#[derive(Debug, Error)]
#[error("This is no number of an element. \"read\" shows them, such as 3f09ab-17.")]
pub struct NoElement;

impl fmt::Display for Element {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.document, self.node)
    }
}

impl FromStr for Element {
    type Err = NoElement;

    fn from_str(said: &str) -> Result<Self, Self::Err> {
        let (document, node) = said.split_once('-').ok_or(NoElement)?;
        Ok(Self {
            document: document.to_owned(),
            node: node.parse().map_err(|_| NoElement)?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failure {
    /// The page isn't at the site that the agent may use, or left it meanwhile.
    Elsewhere,
    /// The page shows nothing of a site, as when that can't be reached.
    NotLoaded,
    /// The page hangs, crashed or closed.
    NoAnswer,
    /// The page was told, but not heard of again.
    Unsure,
    /// The element is of an earlier document, or was removed.
    Gone,
    /// The element can't be used so.
    Unfit,
}

/// What a user allows an agent: the host of a web address, with its port if that isn't the usual one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Site(String);

impl Site {
    /// None if it isn't an address of the web.
    pub fn of(address: &str) -> Option<Self> {
        let url = Url::parse(address).ok()?;
        let host = url
            .host_str()
            .filter(|_| matches!(url.scheme(), "http" | "https"))?;
        Some(Self(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        }))
    }
}

impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_is_what_the_browser_connects_to() {
        for (address, site) in [
            ("https://Example.com/a?b", Some("example.com")),
            ("http://example.com:80", Some("example.com")),
            ("http://localhost:3000/", Some("localhost:3000")),
            ("https://bank.example@evil.example/", Some("evil.example")),
            ("https://bank.example\\@evil.example/", Some("bank.example")),
            ("https://bаnk.example/", Some("xn--bnk-6cd.example")), // With a Cyrillic letter.
            ("file:///etc/passwd", None),
            ("javascript:alert(1)", None),
            ("view-source:https://example.com", None),
            ("about:blank", None),
            ("example.com", None),
        ] {
            let read = Site::of(address).map(|site| site.to_string());
            assert_eq!(read.as_deref(), site, "{address}");
        }
    }
}
