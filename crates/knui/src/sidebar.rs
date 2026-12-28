//! The left side of the window: the spaces, and what their agents do.

use std::time::{Duration, Instant};

use knui_core::{Activity, Layout, PaneId, Space};
use rune::{El, ScrollSpec, Tx, col, el, icon, row, text};

use crate::branches::Branches;
use crate::icons;
use crate::look::{self, BADGE, HEADING, LETTER, LOOK, NAME, PLAIN, SMALL};
use crate::shell::{self, State};
use crate::view::{LINE, TOP, button, closer, word};

pub(crate) const WIDTH: f32 = 256.0;
/// The heights of a heading, a space and an agent.
const HEAD: f32 = 32.0;
const SPACE: f32 = 32.0;
const AGENT: f32 = 36.0;
/// How much of a space's name shows beside its branch.
const LONGEST_NAME: f32 = 150.0;
/// The same for the space beside an agent.
const LONGEST_SPACE: f32 = 80.0;
/// The key of the question whether to close a space.
pub(crate) const QUESTION: &str = "close-space";
/// How often the times of the agents are drawn again.
const MINUTE: Duration = Duration::from_secs(60);

/// How the user has the sidebar, and what it shows that nothing else knows.
#[derive(Default)]
pub(crate) struct Sidebar {
    pub(crate) hidden: bool,
    /// The groups that are not as they are at first.
    turned: Vec<Group>,
    pub(crate) branches: Branches,
    pub(crate) closing: Option<Closing>,
    /// When the times of the agents were drawn.
    drawn: Option<Instant>,
}

/// Asks whether to close a space, as that ends these programs.
pub(crate) struct Closing {
    /// One of the space.
    pub(crate) pane: PaneId,
    pub(crate) programs: Vec<String>,
}

impl Sidebar {
    fn is_open(&self, group: Group) -> bool {
        // Idle agents don't need anybody.
        (group != Group::Idle) != self.turned.contains(&group)
    }

    /// How long the times of the agents stay as they are, and whether they have to be drawn again.
    pub(crate) fn times(&mut self) -> (Duration, bool) {
        let left = self
            .drawn
            .and_then(|drawn| MINUTE.checked_sub(drawn.elapsed()));
        if left.is_none() {
            self.drawn = Some(Instant::now());
        }
        (left.unwrap_or(MINUTE), left.is_none())
    }

    fn turn(&mut self, group: Group) {
        match self.turned.iter().position(|turned| *turned == group) {
            Some(at) => drop(self.turned.swap_remove(at)),
            None => self.turned.push(group),
        }
    }
}

/// The groups of the agents list, the most urgent first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    NeedsYou,
    Done,
    Working,
    Idle,
}

impl Group {
    const ALL: [Self; 4] = [Self::NeedsYou, Self::Done, Self::Working, Self::Idle];

    fn of(activity: Activity) -> Self {
        match activity {
            Activity::Blocked | Activity::Error => Self::NeedsYou,
            Activity::Done => Self::Done,
            Activity::Working => Self::Working,
            Activity::Idle => Self::Idle,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Done => "Done",
            Self::Working => "Working",
            Self::Idle => "Idle",
        }
    }
}

/// A terminal whose program says what it is doing.
pub(crate) struct Agent<'a> {
    pub(crate) pane: PaneId,
    /// The name that the user gave its tab, or else its own.
    pub(crate) title: &'a str,
    pub(crate) space: &'a str,
    pub(crate) activity: Activity,
    pub(crate) since: Option<Instant>,
}

pub(crate) fn agents<'a>(s: &'a State, layout: &'a Layout) -> impl Iterator<Item = Agent<'a>> {
    let panes = layout.spaces().iter().flat_map(|space| {
        space.tabs().iter().flat_map(move |tab| {
            let panes = tab.root().panes();
            panes.map(move |pane| (space, tab, pane.id))
        })
    });
    panes.filter_map(|(space, tab, pane)| {
        let terminal = s.terminal(pane)?;
        Some(Agent {
            pane,
            title: tab.name().unwrap_or_else(|| s.pane_title(pane)),
            space: &space.name,
            activity: terminal.activity()?,
            since: terminal.since,
        })
    })
}

/// What a tab with these agents says.
pub(crate) fn most_urgent(agents: impl Iterator<Item = Activity>) -> Option<Activity> {
    agents.min_by_key(|activity| Group::of(*activity))
}

/// Whether an agent waits for the user.
pub(crate) fn wants_user(activity: Activity) -> bool {
    Group::of(activity) <= Group::Done
}

pub(crate) fn says(activity: Activity) -> &'static str {
    match activity {
        Activity::Blocked => "Needs an answer",
        Activity::Error => "Failed",
        Activity::Done => "Done",
        Activity::Working => "Working",
        Activity::Idle => "Idle",
    }
}

/// What an agent does, as a mark at the end of its line or tab.
pub(crate) fn mark(activity: Activity) -> El {
    let look = &*LOOK;
    let badge = |colour: rune::Color| {
        row()
            .size(14.0, 14.0)
            .center()
            .radius(4.0)
            .fill(colour.alpha(0.15))
            .child(text("!").font(BADGE).color(colour))
    };
    let dot = el().size(6.0, 6.0).radius(3.0);
    let mark = match activity {
        Activity::Blocked => badge(look.blocked),
        Activity::Error => badge(look.error),
        Activity::Done => dot.fill(look.done),
        Activity::Working => icon(&icons::DASHED, 12.0).color(look.accent),
        Activity::Idle => dot.border(1.5, look.dim),
    };
    let mark = row().size(16.0, 16.0).center().child(mark);
    mark.label(says(activity))
}

/// `buttons` is the room that the window's own buttons take at the left, on desktops that have them there.
pub(crate) fn sidebar(s: &State, layout: &Layout, buttons: f32) -> El {
    let look = &*LOOK;
    let agents: Vec<Agent> = agents(s, layout).collect();
    let shown = layout.shown_space();
    let shown = shown.map(|space| space.shown_tab().focused());
    let spaces = layout.spaces().iter().enumerate();
    let closing = s.sidebar.closing.as_ref();
    let asked = closing.and_then(|closing| layout.space_of(closing.pane));
    let spaces = spaces.flat_map(|(at, space)| {
        let asks = asked.is_some_and(|asked| std::ptr::eq(asked, space));
        let question = closing.filter(|_| asks).map(question);
        [space_line(s, space, at == layout.shown())]
            .into_iter()
            .chain(question)
    });
    let groups = Group::ALL.into_iter().flat_map(|group| {
        let members = agents
            .iter()
            .filter(move |agent| Group::of(agent.activity) == group);
        let count = members.clone().count();
        let open = s.sidebar.is_open(group);
        // The one on screen shows also in a closed group.
        let lines = members
            .filter(move |agent| open || shown == Some(agent.pane))
            .map(move |agent| agent_line(s, agent, shown == Some(agent.pane)));
        let head = (count > 0).then(|| group_line(group, count, open));
        head.into_iter().chain(lines)
    });
    let none = agents.is_empty().then(|| {
        text("Agents show here once they say what they do.")
            .font(SMALL)
            .color(look.dim)
            .wrap()
            .px(8.0)
            .py(8.0)
    });
    let brand = row()
        .w_full()
        .h(TOP)
        .pl(8.0 + buttons)
        .gap(8.0)
        .center_y()
        .window_drag()
        .child(toggle())
        .child(text("Knui").font(NAME).color(look.text));
    let add = button(&icons::FOLDER_PLUS, "Open a folder as a space", |_, tx| {
        shell::pick_folder(tx)
    });
    col()
        .w(WIDTH)
        .h_full()
        .border_sides([0.0, LINE, 0.0, 0.0], look.border)
        .child(brand)
        .child(heading("Spaces").child(add))
        .child(list("spaces").children(spaces))
        .child(heading("Agents").border_sides([LINE, 0.0, 0.0, 0.0], look.border))
        .child(list("agents").children(none).children(groups))
}

/// Hides the sidebar, or shows it again.
pub(crate) fn toggle() -> El {
    button(
        &icons::PANEL_LEFT,
        "Show or hide the sidebar",
        |s: &mut State, _: &mut Tx| s.sidebar.hidden = !s.sidebar.hidden,
    )
}

fn heading(name: &'static str) -> El {
    let name = text(name).font(HEADING).color(LOOK.muted).grow(1.0);
    row()
        .w_full()
        .h(HEAD)
        .pl(18.0)
        .pr(8.0)
        .center_y()
        .child(name)
}

/// Both lists share the height.
fn list(key: &'static str) -> El {
    col()
        .key(key)
        .w_full()
        .flex_basis(0.0)
        .grow(1.0)
        .min_h(0.0)
        .px(8.0)
        .pt(4.0)
        .pb(8.0)
        .gap(1.0)
        .scroll(ScrollSpec::default())
}

fn line(key: String, height: f32, chosen: bool) -> El {
    let line = row()
        .key(key)
        .w_full()
        .h(height)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(8.0);
    if chosen {
        line.fill(LOOK.raised)
    } else {
        line.hover_fill(LOOK.surface)
    }
}

fn space_line(s: &State, space: &Space, chosen: bool) -> El {
    let look = &*LOOK;
    let (name, tabs) = (&space.name, space.tabs());
    let first = tabs[0].root().panes().next().map_or(0, |pane| pane.id.0);
    let focused = space.focused();
    let close = move |s: &mut State, tx: &mut Tx| s.close_space(focused, &[], tx);
    // Nearly every space is on one of these, and a worktree has the name of its branch.
    let usual = |branch: &&str| !["main", "master", name].contains(branch);
    let branch = s.sidebar.branches.of(space.folder()).filter(usual);
    let branch = branch.map(|branch| {
        text(branch.to_owned())
            .font(SMALL)
            .color(look.dim)
            .truncate()
            .min_w(0.0)
    });
    line(format!("space-{first}"), SPACE, chosen)
        .hover_group()
        .child(closer(monogram(name), name, close))
        .child(
            text(name.clone())
                .font(NAME)
                .color(look.text.alpha(0.9))
                .truncate()
                .max_w(LONGEST_NAME),
        )
        .child(row().grow(1.0).min_w(0.0).justify_end().children(branch))
        .on_press(move |s: &mut State, tx: &mut Tx| s.go(focused, tx))
        .on_secondary_press(move |s: &mut State, at, tx| s.offer_deeds(focused, at, tx))
}

fn question(Closing { pane, programs }: &Closing) -> El {
    let pane = *pane;
    let said = format!("Still running: {}", programs.join(", "));
    let close = word("Close", move |s, tx| {
        let agreed = s.sidebar.closing.take();
        let agreed = agreed.map_or_else(Vec::new, |closing| closing.programs);
        s.close_space(pane, &agreed, tx);
    });
    let cancel = word("Cancel", |s, _| s.sidebar.closing = None);
    col()
        .key(QUESTION)
        .w_full()
        .padding(8.0)
        .gap(8.0)
        .child(text(said).font(SMALL).color(LOOK.text).wrap())
        .child(
            row()
                .w_full()
                .gap(4.0)
                .justify_end()
                .children([cancel, close]),
        )
}

/// The first letter of a name, in the colour of the name.
fn monogram(name: &str) -> El {
    let letter = name.chars().find(|letter| letter.is_alphanumeric());
    let letter = letter.map(|letter| letter.to_uppercase().collect::<String>());
    let colour = look::of_name(name);
    let letter = text(letter.unwrap_or_default()).font(LETTER).color(colour);
    row()
        .size(16.0, 16.0)
        .center()
        .radius(4.0)
        .fill(colour.alpha(0.14))
        .child(letter)
}

fn group_line(group: Group, count: usize, open: bool) -> El {
    let look = &*LOOK;
    let said = |said: String| text(said).font(HEADING).color(look.dim);
    let arrow = if open {
        &icons::CHEVRON_DOWN
    } else {
        &icons::CHEVRON_RIGHT
    };
    let arrow = icon(arrow, 12.0).color(look.dim).group_color(look.text);
    row()
        .key(format!("group-{}", group.name()))
        .hover_group()
        .w_full()
        .h(HEAD)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .child(said(group.name().to_owned()).grow(1.0))
        .child(said(count.to_string()))
        .child(arrow)
        .on_press(move |s: &mut State, _: &mut Tx| s.sidebar.turn(group))
}

fn agent_line(s: &State, agent: &Agent, chosen: bool) -> El {
    let look = &*LOOK;
    let pane = agent.pane;
    let group = Group::of(agent.activity);
    let leads = chosen || matches!(group, Group::NeedsYou | Group::Done);
    let name = text(agent.title.to_owned())
        .font(if leads { NAME } else { PLAIN })
        .color(if leads { look.text } else { look.muted })
        .group_color(look.text)
        .truncate()
        .grow(1.0)
        .min_w(0.0);
    let small = |said: String| text(said).font(SMALL).color(look.dim);
    let space = small(agent.space.to_owned())
        .max_w(LONGEST_SPACE)
        .truncate();
    let since = agent.since.map(|since| small(duration(since.elapsed())));
    let does = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .center_y()
        .child(s.pane_icon(pane, 16.0))
        .child(name)
        .child(space)
        .children(since);
    // One that works goes on by itself.
    let does = if group == Group::Working && !chosen {
        does.group_opacity(0.7, 1.0)
    } else {
        does
    };
    line(format!("agent-{}", pane.0), AGENT, chosen)
        .hover_group()
        .child(does)
        .child(mark(agent.activity))
        .on_press(move |s: &mut State, tx: &mut Tx| s.go(pane, tx))
}

fn duration(time: Duration) -> String {
    let minutes = time.as_secs() / 60;
    match minutes {
        0 => "<1m".to_owned(),
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}
