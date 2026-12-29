//! The left side of the window: the spaces, and what their agents do.

use std::iter;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use knui_core::{Activity, Layout, PaneId, Space};
use rune::{El, ScrollSpec, Tx, col, el, icon, row, text};

use crate::checkouts::{Checkout, Checkouts};
use crate::icons;
use crate::look::{BADGE, HEADING, LETTER, Look, NAME, PLAIN, SMALL};
use crate::menu;
use crate::shell::{self, Place, State};
use crate::under::{self, Under};
use crate::view::{LINE, TOP, button, name_field};

pub(crate) const WIDTH: f32 = 256.0;
/// The heights of a heading, a space and an agent.
const HEAD: f32 = 32.0;
const SPACE: f32 = 32.0;
/// How much further in a worktree is, and how wide the line to it.
const INDENT: f32 = 20.0;
const STEM: f32 = 1.5;
const AGENT: f32 = 36.0;
/// Under the lists.
const FOOT: f32 = 40.0;
/// How much of a space's name shows beside its branch.
const LONGEST_NAME: f32 = 150.0;
/// The same for the space beside an agent.
const LONGEST_SPACE: f32 = 80.0;
/// How often the times of the agents are drawn again.
const MINUTE: Duration = Duration::from_secs(60);

/// How the user has the sidebar, and what it shows that nothing else knows.
#[derive(Default)]
pub(crate) struct Sidebar {
    pub(crate) hidden: bool,
    /// The groups that are not as they are at first.
    turned: Vec<Group>,
    pub(crate) checkouts: Checkouts,
    /// The repositories whose worktrees are out of sight, by the `.git` that they share.
    folded: Vec<PathBuf>,
    pub(crate) under: Vec<Under>,
    /// When the times of the agents were drawn.
    drawn: Option<Instant>,
}

impl Sidebar {
    fn is_open(&self, group: Group) -> bool {
        // Idle agents don't need anybody.
        (group != Group::Idle) != self.turned.contains(&group)
    }

    /// The spaces as the list has them.
    pub(crate) fn nests(&self, layout: &Layout) -> Vec<Nest> {
        let spaces = layout.spaces().iter();
        let checkouts: Vec<_> = spaces
            .map(|space| self.checkouts.of(space.folder()))
            .collect();
        nest(&checkouts)
    }

    fn fold(&mut self, repository: &Path) {
        match self.folded.iter().position(|folded| folded == repository) {
            Some(at) => drop(self.folded.swap_remove(at)),
            None => self.folded.push(repository.to_owned()),
        }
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

/// A space, and those of the worktrees of its repository under it, by their position in the layout.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Nest {
    space: usize,
    worktrees: Vec<usize>,
}

impl Nest {
    pub(crate) fn spaces(&self) -> impl Iterator<Item = usize> {
        iter::once(self.space).chain(self.worktrees.iter().copied())
    }
}

/// Puts each worktree under the first space of its repository that is none. Without one it stays where it is.
fn nest(checkouts: &[Option<&Checkout>]) -> Vec<Nest> {
    let parent = |checkout: &Checkout| {
        let mut all = checkouts.iter();
        all.position(|other| {
            other.is_some_and(|other| !other.is_linked && other.common == checkout.common)
        })
    };
    let parents = checkouts.iter().map(|checkout| {
        let linked = checkout.filter(|checkout| checkout.is_linked);
        linked.and_then(parent)
    });
    let parents: Vec<_> = parents.collect();
    let tops = parents.iter().enumerate();
    let tops = tops.filter(|(_, parent)| parent.is_none());
    let nests = tops.map(|(space, _)| {
        let all = parents.iter().enumerate();
        let its = all.filter(|(_, parent)| **parent == Some(space));
        Nest {
            space,
            worktrees: its.map(|(at, _)| at).collect(),
        }
    });
    nests.collect()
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
pub(crate) fn mark(look: &Look, activity: Activity) -> El {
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
    let look = s.look();
    let agents: Vec<Agent> = agents(s, layout).collect();
    let shown = layout.shown_space();
    let shown = shown.map(|space| space.shown_tab().focused());
    let nests = s.sidebar.nests(layout);
    let spaces = nests.iter().flat_map(|nest| nest_lines(s, layout, nest));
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
        let head = (count > 0).then(|| group_line(look, group, count, open));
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
        .child(toggle(look))
        .child(text("Knui").font(NAME).color(look.text));
    let add = button(
        look,
        &icons::FOLDER_PLUS,
        "Open a folder as a space",
        |_, tx| shell::pick_folder(tx),
    );
    let foot = row()
        .w_full()
        .h(FOOT)
        .px(8.0)
        .center_y()
        .child(menu::gear(look));
    col()
        .w(WIDTH)
        .h_full()
        .border_sides([0.0, LINE, 0.0, 0.0], look.border)
        .child(brand)
        .child(heading(look, "Spaces").child(add))
        .child(list("spaces").children(spaces))
        .child(heading(look, "Agents").border_sides([LINE, 0.0, 0.0, 0.0], look.border))
        .child(list("agents").children(none).children(groups))
        .child(foot)
}

/// Hides the sidebar, or shows it again.
pub(crate) fn toggle(look: &Look) -> El {
    button(
        look,
        &icons::PANEL_LEFT,
        "Show or hide the sidebar",
        |s: &mut State, _: &mut Tx| s.sidebar.hidden = !s.sidebar.hidden,
    )
}

fn heading(look: &Look, name: &'static str) -> El {
    let name = text(name).font(HEADING).color(look.muted).grow(1.0);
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

fn line(look: &Look, key: String, height: f32, chosen: bool) -> El {
    let line = row()
        .key(key)
        .w_full()
        .h(height)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(8.0);
    if chosen {
        line.fill(look.raised)
    } else {
        line.hover_fill(look.hovered())
    }
}

/// A space, and the worktrees under it unless they are folded. The shown one always shows.
fn nest_lines(s: &State, layout: &Layout, nest: &Nest) -> Vec<El> {
    let look = s.look();
    let Nest { space, worktrees } = nest;
    let top = &layout.spaces()[*space];
    let checkout = s.sidebar.checkouts.of(top.folder());
    let repository = checkout.filter(|_| !worktrees.is_empty());
    let repository = repository.map(|checkout| &*checkout.common);
    let is_folded = repository.is_some_and(|its| s.sidebar.folded.iter().any(|one| one == its));
    let mut in_sight = worktrees.clone();
    in_sight.retain(|at| !is_folded || *at == layout.shown());
    let hidden = worktrees.len() - in_sight.len();
    let line = |at: usize, sign, after| {
        let space = &layout.spaces()[at];
        let under = s.sidebar.under.iter().filter(move |under| {
            let of = under.space(layout);
            of.is_some_and(|of| std::ptr::eq(of, space))
        });
        let line = space_line(s, space, at == layout.shown(), sign).children(after);
        iter::once(line).chain(under.map(|under| under::under(look, under)))
    };
    let arrow = repository.map(|repository| fold(look, repository, is_folded, hidden));
    let mut lines: Vec<_> = line(*space, monogram(look, &top.name), arrow).collect();
    let last = in_sight.last().copied();
    for at in in_sight {
        lines.extend(line(at, twig(look, Some(at) == last), None));
    }
    lines
}

/// Folds the worktrees of a repository, or shows them again. Folded, it has the number of those `hidden`.
fn fold(look: &Look, repository: &Path, is_folded: bool, hidden: usize) -> El {
    let (arrow, label) = if is_folded {
        (&icons::CHEVRON_RIGHT, "Show the worktrees")
    } else {
        (&icons::CHEVRON_DOWN, "Fold the worktrees")
    };
    let count = (hidden > 0).then(|| text(hidden.to_string()).font(HEADING).color(look.dim));
    let repository = repository.to_owned();
    row()
        .h(20.0)
        .min_w(20.0)
        .px(4.0)
        .gap(4.0)
        .center()
        .radius(4.0)
        .label(label)
        .hover_group()
        .hover_fill(look.hovered())
        .children(count)
        .child(icon(arrow, 12.0).color(look.dim).group_color(look.text))
        .on_press(move |s: &mut State, _: &mut Tx| s.sidebar.fold(&repository))
}

/// The sign of a worktree, with the line that comes down from the space above it.
fn twig(look: &Look, is_last: bool) -> El {
    // From the middle of the letter above, in the line of which it is.
    const LEFT: f32 = 7.25 - INDENT;
    const TOP: f32 = -12.0;
    let colour = look.dim.alpha(0.5);
    let stem = (!is_last).then(|| {
        let stem = el().absolute(LEFT, TOP).size(STEM, SPACE + 1.0);
        stem.fill(colour)
    });
    let turn = el()
        .absolute(LEFT, TOP)
        .size(9.75, 8.0 - TOP)
        .corners([0.0, 0.0, 0.0, 6.0])
        .border_sides([0.0, 0.0, STEM, STEM], colour);
    row()
        .size(16.0, 16.0)
        .ml(INDENT)
        .center()
        .children(stem)
        .child(turn)
        .child(icon(&icons::GIT_BRANCH, 14.0).color(look.dim))
}

/// `sign` stands before the name.
fn space_line(s: &State, space: &Space, chosen: bool, sign: El) -> El {
    let look = s.look();
    let (name, tabs) = (&space.name, space.tabs());
    let first = tabs[0].root().panes().next().map_or(0, |pane| pane.id.0);
    let focused = space.focused();
    // Nearly every space is on one of these, and a worktree has the name of its branch.
    let usual = |branch: &&str| {
        !["main", "master"].contains(branch) && branch.replace('/', "-") != name.replace('/', "-")
    };
    let checkout = s.sidebar.checkouts.of(space.folder());
    let branch = checkout.and_then(|checkout| checkout.branch.as_deref());
    let branch = branch.filter(usual);
    let branch = branch.map(|branch| {
        text(branch.to_owned())
            .font(SMALL)
            .color(look.dim)
            .truncate()
            .min_w(0.0)
    });
    line(look, format!("space-{first}"), SPACE, chosen)
        .child(sign)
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

/// The first letter of a name, in the colour of the name.
fn monogram(look: &Look, name: &str) -> El {
    let letter = name.chars().find(|letter| letter.is_alphanumeric());
    let letter = letter.map(|letter| letter.to_uppercase().collect::<String>());
    let colour = look.of_name(name);
    let letter = text(letter.unwrap_or_default()).font(LETTER).color(colour);
    row()
        .size(16.0, 16.0)
        .center()
        .radius(4.0)
        .fill(colour.alpha(0.14))
        .child(letter)
}

fn group_line(look: &Look, group: Group, count: usize, open: bool) -> El {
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
    let look = s.look();
    let pane = agent.pane;
    let group = Group::of(agent.activity);
    let leads = chosen || matches!(group, Group::NeedsYou | Group::Done);
    let typed = s.typed(pane);
    let typed = typed.filter(|_| s.typed_at(pane) == Some(Place::Agents));
    let name = match typed {
        Some(edit) => name_field(look, pane, edit, s.pane_title(pane)),
        None => text(agent.title.to_owned())
            .font(if leads { NAME } else { PLAIN })
            .color(if leads { look.text } else { look.muted })
            .group_color(look.text)
            .truncate(),
    };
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
        .child(name.grow(1.0).min_w(0.0))
        .child(space)
        .children(since);
    // One that works goes on by itself.
    let does = if group == Group::Working && !chosen {
        does.group_opacity(0.7, 1.0)
    } else {
        does
    };
    line(look, format!("agent-{}", pane.0), AGENT, chosen)
        .hover_group()
        .child(does)
        .child(mark(look, agent.activity))
        .on_press(move |s: &mut State, tx: &mut Tx| s.go(pane, tx))
        .on_secondary_press(move |s: &mut State, at, tx| s.offer_name(pane, Place::Agents, at, tx))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktrees_are_under_the_space_of_their_repository() {
        let checkout = |common: &str, is_linked| Checkout {
            branch: None,
            common: common.into(),
            is_linked,
        };
        let [a, tree_of_a] = [false, true].map(|is_linked| checkout("a", is_linked));
        let tree_of_b = checkout("b", true);
        let nest_of = |space, worktrees: &[usize]| Nest {
            space,
            worktrees: worktrees.to_owned(),
        };
        let of_a = Some(&tree_of_a);
        assert_eq!(
            nest(&[of_a, None, Some(&a), Some(&tree_of_b), of_a, Some(&a)]),
            [
                nest_of(1, &[]),
                nest_of(2, &[0, 4]),
                nest_of(3, &[]),
                nest_of(5, &[])
            ]
        );
    }
}
