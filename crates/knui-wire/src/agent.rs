//! What coding agents do with pages: what `knui-mcp` asks the app, and the app its web engine.

use std::fmt;

use serde::{Deserialize, Serialize};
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
    Read(PageId),
}

/// For the agent to read.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    Done(String),
    Refused(String),
}

/// What the engine does with a page for an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Act {
    /// Its text and what can be used in it, as an outline.
    Read,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failure {
    /// The page isn't at the site that the agent may use, or left it meanwhile.
    Elsewhere,
    /// The page shows nothing of a site, as when that can't be reached.
    NotLoaded,
    /// The page hangs, crashed or closed.
    NoAnswer,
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
