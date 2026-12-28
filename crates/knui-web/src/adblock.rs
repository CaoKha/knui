//! Keeps ads and trackers out of pages: which requests are some, and what else pages hide and run against them.
//! `scripts/adblock.sh` gets the rules.

use std::env;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use adblock::Engine;
use adblock::cosmetic_filter_cache::ProceduralOrActionFilter;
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

/// The rules of these types, or none if they can't be read.
fn rules(rule_types: RuleTypes) -> Engine {
    // Chromium's other processes have it too, but not the engine's arguments.
    let Some(folder) = env::var_os(knui_wire::ADBLOCK).map(PathBuf::from) else {
        return Engine::default();
    };
    read(&folder, rule_types).unwrap_or_else(|error| {
        eprintln!("knui-web: blocks no ads until scripts/adblock.sh has run: {error:#}");
        Engine::default()
    })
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
        self.0.get_or_init(|| rules(RuleTypes::NetworkOnly))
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

/// The rules for what pages hide and run.
pub(crate) struct Hiding(Engine);

impl Hiding {
    /// In the process that Chromium copies for each page, which can still read files then. So the pages share them.
    pub(crate) fn for_pages() -> Option<Self> {
        let has = |argument| env::args_os().any(|given| given == argument);
        let copied = has("--type=zygote") && !has("--no-zygote-sandbox");
        copied.then(|| Self(rules(RuleTypes::CosmeticOnly)))
    }

    /// What a document at this address runs before its own scripts. It leaves out the rules for all sites that name a
    /// class or an id: there are 13,000, and to pick those that a page needs, it has to be watched.
    pub(crate) fn script(&self, url: &str) -> Option<String> {
        if !url.starts_with("http") {
            return None;
        }
        let found = self.0.url_cosmetic_resources(url);
        let mut css = String::new();
        // A rule each: Chromium drops a whole rule for one selector that it doesn't know.
        for selector in &found.hide_selectors {
            css.extend([selector, "{display:none!important}\n"]);
        }
        let styles = found.procedural_actions.iter().filter_map(|action| {
            let action: ProceduralOrActionFilter = serde_json::from_str(action).ok()?;
            action.as_css()
        });
        for (selector, style) in styles {
            css.extend([&selector, "{", &style, "}\n"]);
        }
        if css.is_empty() && found.injected_script.is_empty() {
            return None;
        }
        let css = serde_json::Value::from(css);
        // uBlock Origin's scripts expect `scriptletGlobals`. A sheet made like this isn't stopped by a site's own rules
        // for styles.
        Some(format!(
            "(() => {{\nconst scriptletGlobals = {{}};\n{}\nconst sheet = new CSSStyleSheet();\n\
             sheet.replaceSync({css});\ndocument.adoptedStyleSheets.push(sheet);\n}})();",
            found.injected_script
        ))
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
    fn a_page_hides_what_the_rules_for_its_site_say() {
        let mut set = FilterSet::new(false);
        let rules = "news.example##.sponsored\nnews.example##.ad:style(height: 0)\nshop.example##.banner\n\
             news.example##.open:not(\nnews.example##.spy:style(background: url(//spy.example))";
        set.add_filter_list(rules.into(), ParseOptions::default());
        let hiding = Hiding(Engine::new_with_filter_set(set));
        let script = hiding.script("https://www.news.example/today").unwrap();
        assert!(
            script.contains(".sponsored{display:none!important}"),
            "{script}"
        );
        assert!(script.contains(".ad{height: 0}"), "{script}");
        // Nor what would break the rules after it, or tell another site what the page has.
        for left_out in [".banner", ".open", "spy"] {
            assert!(!script.contains(left_out), "{script}");
        }
        assert_eq!(hiding.script("https://other.example/"), None);
        assert_eq!(hiding.script("chrome-error://chromewebdata/"), None);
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
