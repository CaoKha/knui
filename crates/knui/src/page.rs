//! What is around a page: its bar with the address, what it asks, and the file it saves last.

use std::net::Ipv4Addr;

use knui_core::PaneId;
use knui_wire::{Answer, Profile, Progress, Question, Scheme, Site, Use};
use rune::{Color, El, TextEdit, Tx, col, row, text, text_input};

use crate::agents::Asker;
use crate::icons;
use crate::look::{Look, SAID, SMALL};
use crate::shell::{self, Part, State};
use crate::view::{LINE, button, word};
use crate::web::{Asked, Download, Page};

const BAR: f32 = 36.0;
/// Where the address goes that is typed, unless it is one.
const SEARCH: &str = "https://duckduckgo.com/?q=";
/// How an address starts that is opened as it was typed. Others could run as a script.
const SCHEMES: [&str; 4] = ["https://", "http://", "file://", "about:"];
/// How many lines of what a page says are shown.
const LINES: usize = 6;

/// The address that a user means.
pub(crate) fn address(typed: &str) -> String {
    let typed = typed.trim();
    let is_one = !typed.contains(char::is_whitespace);
    let starts = |scheme: &&str| {
        let start = typed.get(..scheme.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    };
    if is_one && SCHEMES.iter().any(starts) {
        return typed.to_owned();
    }
    let server = typed.split(['/', '?', '#']).next().unwrap_or(typed);
    let (host, port) = match server.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().is_ok()),
        None => (server, false),
    };
    let is_host = is_one && !host.is_empty();
    let is_name = host.contains('.');
    let is_near = (port && !is_name) || host == "localhost" || host.parse::<Ipv4Addr>().is_ok();
    if is_host && is_near {
        format!("http://{typed}")
    } else if is_host && is_name {
        format!("https://{typed}")
    } else {
        let mut url = SEARCH.to_owned();
        for byte in typed.bytes() {
            if byte.is_ascii_alphanumeric() {
                url.push(byte.into());
            } else {
                url.push_str(&format!("%{byte:02X}"));
            }
        }
        url
    }
}

/// The page's bar, and under it what the page asks.
pub(crate) fn head(s: &State, pane: PaneId, page: &Page) -> El {
    let sign = |sign, label, usable, press: fn(&mut State, PaneId, &mut Tx)| {
        let button = button(s.look(), sign, label, move |s, tx| press(s, pane, tx));
        if usable {
            button
        } else {
            button.opacity(0.4).disabled(true)
        }
    };
    let load = if page.nav.loading {
        sign(&icons::X, "Stop loading", true, State::stop)
    } else {
        sign(&icons::RELOAD, "Reload", true, State::reload)
    };
    let scheme = page.scheme().map(|scheme| {
        let (icon, label) = match scheme {
            Scheme::Light => (&icons::SUN, "Show this page dark"),
            Scheme::Dark => (&icons::MOON, "Show this page light"),
        };
        sign(icon, label, true, State::toggle_scheme)
    });
    let ads = s.web.allows_ads(&page.url).map(|allowed| {
        let (icon, label) = if allowed {
            (&icons::SHIELD_OFF, "Block ads on this site")
        } else {
            (&icons::SHIELD, "Allow ads on this site")
        };
        sign(icon, label, true, State::toggle_ads)
    });
    let can_be_lent = page.profile == Profile::User && Site::of(&page.url).is_some();
    let agents = can_be_lent.then(|| {
        let (icon, label, fill) = if s.agents.is_lent(pane) {
            (
                &icons::BOT,
                "Stop agents from using this page",
                s.look().on(),
            )
        } else {
            (
                &icons::BOT_OFF,
                "Let agents use this page",
                Color::TRANSPARENT,
            )
        };
        sign(icon, label, page.is_open(), State::toggle_lent).fill(fill)
    });
    let bar = row()
        .w_full()
        .h(BAR)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .child(sign(
            &icons::BACK,
            "Back",
            page.nav.can_go_back,
            State::back,
        ))
        .child(sign(
            &icons::FORWARD,
            "Forward",
            page.nav.can_go_forward,
            State::forward,
        ))
        .child(load)
        .child(match s.typed(pane) {
            Some(typed) => address_field(s.look(), pane, typed),
            None => address_text(s.look(), pane, &page.url),
        })
        .children(scheme)
        .children(agents)
        .children(ads)
        .children(
            page.download()
                .map(|download| file(s.look(), pane, download)),
        );
    let asked = page.question().map(|asked| question(s.look(), pane, asked));
    let asked = asked.or_else(|| {
        let (asker, said) = s.agents.question(pane)?;
        Some(agent_question(s.look(), asker, said))
    });
    col().w_full().child(bar).children(asked)
}

fn address_text(look: &Look, pane: PaneId, url: &str) -> El {
    let address = if url == shell::NEW_PAGE {
        "Search or type an address"
    } else {
        url
    };
    row()
        .key(format!("address-{}", pane.0))
        .grow(1.0)
        .min_w(0.0)
        .h(24.0)
        .px(8.0)
        .center_y()
        .radius(6.0)
        .fill(look.chrome)
        .label("Address")
        .hover(look.hovered())
        .child(
            text(address.to_owned())
                .font(SMALL)
                .color(look.text)
                .truncate(),
        )
        .on_press(move |s: &mut State, tx: &mut Tx| s.type_address(pane, tx))
}

fn address_field(look: &Look, pane: PaneId, typed: &TextEdit) -> El {
    field(look, typed)
        .key(Part::Typed.key(pane))
        .label("Address")
        .grow(1.0)
        .min_w(0.0)
        .mx(8.0)
        .placeholder("Search or type an address", look.dim)
        .on_edit_opt(|s: &mut State| s.typed_edit())
        .on_submit(State::visit)
        .on_escape(State::leave_typed)
        .on_focus_change(move |s: &mut State, focused, tx| {
            if !focused {
                s.forget_address(pane, tx);
            }
        })
}

pub(crate) fn field(look: &Look, edit: &TextEdit) -> El {
    text_input(edit, SMALL)
        .single_line()
        .color(look.text)
        .caret(look.text, look.accent.alpha(0.4))
}

/// The file that the page saves, or saved.
fn file(look: &Look, pane: PaneId, download: &Download) -> El {
    let (said, does) = match &download.progress {
        Progress::Running {
            percent: Some(percent),
        } => (format!("{} {percent}%", download.name), "Cancel"),
        Progress::Running { percent: None } => (format!("{} …", download.name), "Cancel"),
        Progress::Saved(_) => (download.name.clone(), "Show"),
        Progress::Failed => (format!("{} was not saved", download.name), "Hide"),
    };
    let said = text(said)
        .font(SAID)
        .color(look.text)
        .max_w(240.0)
        .truncate_middle();
    row()
        .center_y()
        .pl(12.0)
        .child(said)
        .child(word(look, does, move |s: &mut State, tx| {
            s.end_download(pane, tx)
        }))
}

/// The line under the bar with what the user is asked.
fn line(look: &Look, said: El) -> El {
    row()
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .fill(look.raised.alpha(0.5))
        .border_sides([0.0, 0.0, LINE, 0.0], look.border)
        .child(said.font(SAID).color(look.text).grow(1.0).min_w(0.0))
}

/// A way to answer in that line.
fn way(look: &Look, sign: &str, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    word(look, sign, press)
        .focusable(true)
        .press_on_return()
        .on_focus_change(left)
}

fn left(s: &mut State, focused: bool, tx: &mut Tx) {
    if !focused {
        s.left(tx);
    }
}

/// What decides whether agents may use the page. The keyboard stays where it is, so that nobody agrees by accident.
fn agent_question(look: &Look, asker: Asker, said: String) -> El {
    let answer = move |allows| move |s: &mut State, tx: &mut Tx| s.answer_agent(asker, allows, tx);
    // All of it, as the end of a long host is what tells whose it is.
    line(look, text(said).wrap_anywhere())
        .child(way(look, "Allow", answer(true)))
        .child(way(look, "Not now", answer(false)))
        .on_escape(answer(false))
}

/// What the page asks, with the ways to answer.
fn question(look: &Look, pane: PaneId, asked: &Asked) -> El {
    let id = asked.id;
    let answer = move |answer: fn(&Asked) -> Answer| {
        move |s: &mut State, tx: &mut Tx| s.answer(pane, id, answer, tx)
    };
    let (said, yes, no) = match &asked.question {
        Question::Use(uses) => (
            format!("{} wants to use {}.", asked.site, names(uses)),
            "Allow",
            Some("Not now"),
        ),
        Question::Alert(said) => (format!("{} says: {said}", asked.site), "OK", None),
        Question::Confirm(said) | Question::Prompt { text: said, .. } => {
            (format!("{} asks: {said}", asked.site), "OK", Some("Cancel"))
        }
    };
    let takes_answer = Part::Answer(id).key(pane);
    let field = asked.field.as_ref().map(|edit| {
        field(look, edit)
            .key(takes_answer.clone())
            .label("Answer")
            .w(200.0)
            .px(8.0)
            .py(4.0)
            .fill(look.raised)
            .on_edit_opt(move |s: &mut State| s.web.field(shell::page(pane), id))
            .on_submit(answer(Asked::yes))
            .on_focus_change(left)
    });
    let yes = way(look, yes, answer(Asked::yes));
    // A permission leaves the keyboard with the page, so that nobody agrees by accident.
    let yes = if field.is_none() && asked.is_dialog() {
        yes.key(takes_answer)
    } else {
        yes
    };
    let strip = line(look, text(said).wrap().max_lines(LINES))
        .children(field)
        .child(yes)
        .children(no.map(|no| way(look, no, answer(|_| Answer::No))));
    match no {
        Some(_) => strip.on_escape(answer(|_| Answer::No)),
        None => strip.on_escape(answer(Asked::yes)),
    }
}

fn names(uses: &[Use]) -> String {
    let names: Vec<&str> = uses.iter().map(|wanted| name(*wanted)).collect();
    names.join(" and ")
}

fn name(wanted: Use) -> &'static str {
    match wanted {
        Use::Camera => "the camera",
        Use::Microphone => "the microphone",
        Use::Screen => "what is on the screen",
        Use::Sound => "the sound of this computer",
        Use::Location => "where you are",
        Use::Clipboard => "what you copied",
        Use::ManyDownloads => "more than one download",
        Use::LocalNetwork => "devices on your network",
        Use::Files => "files on this computer",
        Use::OwnDataInOtherSites => "its cookies inside another site",
    }
}

#[cfg(test)]
mod tests {
    use super::address;

    #[test]
    fn a_typed_address_is_opened_and_anything_else_is_searched() {
        for (typed, meant) in [
            (
                " example.com/a?b=c d ",
                "https://duckduckgo.com/?q=example%2Ecom%2Fa%3Fb%3Dc%20d",
            ),
            ("example.com/a?b", "https://example.com/a?b"),
            ("localhost:3000/x", "http://localhost:3000/x"),
            ("localhost", "http://localhost"),
            ("127.0.0.1", "http://127.0.0.1"),
            ("devbox:8080", "http://devbox:8080"),
            ("HTTP://a", "HTTP://a"),
            (
                "is http://a up",
                "https://duckduckgo.com/?q=is%20http%3A%2F%2Fa%20up",
            ),
            ("about:blank", "about:blank"),
            ("rust", "https://duckduckgo.com/?q=rust"),
            ("what is 1:2", "https://duckduckgo.com/?q=what%20is%201%3A2"),
            (
                "javascript:alert(1)",
                "https://duckduckgo.com/?q=javascript%3Aalert%281%29",
            ),
            (
                "javascript://%0aalert(1)",
                "https://duckduckgo.com/?q=javascript%3A%2F%2F%250aalert%281%29",
            ),
        ] {
            assert_eq!(address(typed), meant);
        }
    }
}
