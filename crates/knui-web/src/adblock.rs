//! Which requests of pages are ads and trackers. `scripts/adblock.sh` gets the rules.

use std::env;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use adblock::Engine;
use adblock::lists::{FilterSet, ParseOptions, RuleTypes};
use adblock::request::Request;
use adblock::resources::{PermissionMask, Resource};
use anyhow::Context;
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;

/// The lists, and what page scripts their rules may use besides the harmless ones.
const LISTS: [(&str, PermissionMask); 2] = [
    // uBlock Origin's own. With this it may also change what a site answers.
    ("ublock.txt", PermissionMask::from_bits(1)),
    ("easylist.txt", PermissionMask::from_bits(0)),
];

/// The folder with the rules. Chromium's other processes get it too, but not the engine's arguments.
fn folder() -> Option<PathBuf> {
    env::var_os(knui_wire::ADBLOCK).map(PathBuf::from)
}

fn read(folder: &Path, rule_types: RuleTypes) -> anyhow::Result<Engine> {
    let mut rules = FilterSet::new(false);
    for (list, permissions) in LISTS {
        let text = fs::read_to_string(folder.join(list)).context(list)?;
        let options = ParseOptions {
            rule_types,
            permissions,
            ..ParseOptions::default()
        };
        rules.add_filter_list(text, options);
    }
    let resources = File::open(folder.join("resources.json")).context("resources.json")?;
    let resources: Vec<Resource> = serde_json::from_reader(BufReader::new(resources))?;
    let mut engine = Engine::new_with_filter_set(rules);
    engine.use_resources(resources);
    Ok(engine)
}

/// What to do with a request.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Load,
    Block,
    Replace(Harmless),
}

/// A file that a page gets in place of a blocked one that it can't do without.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Harmless {
    pub(crate) mime: String,
    pub(crate) content: Vec<u8>,
}

impl Harmless {
    /// From `data:<type>;base64,<content>`.
    fn from_address(address: &str) -> Option<Self> {
        let (mime, content) = address.strip_prefix("data:")?.split_once(";base64,")?;
        Some(Self {
            mime: mime.into(),
            content: BASE64_STANDARD.decode(content).ok()?,
        })
    }
}

/// The rules for requests. It blocks nothing if there are none.
#[derive(Default)]
pub(crate) struct Requests(OnceLock<Engine>);

impl Requests {
    /// Reads the rules, unless another thread has or does: then it waits for that.
    pub(crate) fn rules(&self) -> &Engine {
        self.0.get_or_init(|| {
            let Some(folder) = folder() else {
                return Engine::default();
            };
            read(&folder, RuleTypes::NetworkOnly).unwrap_or_else(|error| {
                eprintln!("knui-web: blocks no ads until scripts/adblock.sh has run: {error:#}");
                Engine::default()
            })
        })
    }

    /// `kind` is what filter lists call it, `from` the address of what asks for it.
    pub(crate) fn judge(&self, url: &str, from: &str, kind: &str, method: &str) -> Verdict {
        let Ok(request) = Request::new(url, from, kind, method) else {
            return Verdict::Load;
        };
        let result = self.rules().check_network_request(&request);
        if !result.should_block() {
            return Verdict::Load;
        }
        let harmless = result.redirect.as_deref().and_then(Harmless::from_address);
        harmless.map_or(Verdict::Block, Verdict::Replace)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn requests(rules: &str) -> Requests {
        let mut set = FilterSet::new(false);
        set.add_filter_list(rules.into(), ParseOptions::default());
        Requests(Engine::new_with_filter_set(set).into())
    }

    #[test]
    fn only_requests_that_a_rule_names_are_blocked() {
        let requests =
            requests("||ads.example^\n||tracker.example^$third-party\n@@||ads.example/ok^");
        for (url, verdict) in [
            ("https://ads.example/a.js", Verdict::Block),
            ("https://ads.example/ok/a.js", Verdict::Load),
            ("https://tracker.example/a.js", Verdict::Block),
            ("https://cdn.example/a.js", Verdict::Load),
            ("blob:https://ads.example/1", Verdict::Load),
        ] {
            assert_eq!(
                requests.judge(url, "https://news.example", "script", "GET"),
                verdict,
                "{url}"
            );
        }
        let own = requests.judge(
            "https://tracker.example/a.js",
            "https://tracker.example",
            "script",
            "GET",
        );
        assert_eq!(own, Verdict::Load);
    }

    #[test]
    fn a_harmless_file_takes_the_place_of_a_blocked_one() {
        let mut set = FilterSet::new(false);
        set.add_filter_list(
            "||ads.example^$script,redirect=noop.js".into(),
            ParseOptions::default(),
        );
        let mut engine = Engine::new_with_filter_set(set);
        let noop = serde_json::json!({
            "name": "noop.js",
            "kind": { "mime": "application/javascript" },
            "content": BASE64_STANDARD.encode("(() => {})();"),
        });
        engine.use_resources([serde_json::from_value::<Resource>(noop).unwrap()]);
        let verdict = Requests(engine.into()).judge(
            "https://ads.example/a.js",
            "https://news.example",
            "script",
            "GET",
        );
        let harmless = Harmless {
            mime: "application/javascript".into(),
            content: b"(() => {})();".into(),
        };
        assert_eq!(verdict, Verdict::Replace(harmless));
    }

    #[test]
    fn a_popup_needs_a_rule_for_popups() {
        let requests = requests("||ads.example^\n||popup.example^$popup");
        let judge = |url| requests.judge(url, "https://news.example", "popup", "GET");
        assert_eq!(judge("https://ads.example/"), Verdict::Load);
        assert_eq!(judge("https://popup.example/"), Verdict::Block);
    }

    #[test]
    fn without_rules_everything_loads() {
        let error = read(Path::new("/nonexistent"), RuleTypes::All)
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains("ublock.txt"));
        let verdict = Requests(Engine::default().into()).judge(
            "https://ads.example/a.js",
            "",
            "script",
            "GET",
        );
        assert_eq!(verdict, Verdict::Load);
    }
}
