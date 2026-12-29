//! What changed in the repository that the user works in: a list of files that open to their lines.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rune::tok::TextStyle;
use rune::{
    ColorSpan, El, GrowthSpec, Key, KeyEvent, ScrollSpec, Spring, Tx, VirtualDocumentEndpoint,
    Waker, col, el, icon, row, text,
};

use crate::git::{self, Answer, Diff, File, Group, Id, Kind, Problem, Question, Section};
use crate::icons;
use crate::lines::{Shown, Side};
use crate::look::{HEADING, Look, SAID, SMALL, TERMINAL};
use crate::panel::{heading, note};
use crate::reader::Reader;
use crate::shell::State;

/// How long to wait before git is asked again: this, or longer where git is slow, so it works a twentieth
/// of the time at most.
pub(crate) const PAUSE: Duration = Duration::from_secs(2);
const REST: u32 = 20;
/// Of how many repositories it is kept which files are open.
const KEPT: usize = 8;
/// The room for the number of a line, and for its sign.
const NUMBER: f32 = 36.0;
const SIGN: f32 = 16.0;
const CODE_HEIGHT: f32 = 16.0;
const CODE: TextStyle = TERMINAL.lh(CODE_HEIGHT);

pub(crate) struct Changes {
    wake: Waker,
    /// None until the changes are first in sight.
    git: Option<Reader<Question, Answer>>,
    /// Whether git is being asked.
    asked: bool,
    in_sight: bool,
    /// Whether the keys that copied are still down.
    copying: bool,
    /// The last few. The last one that was read is the last.
    repositories: Vec<Repository>,
    /// Goes up when the rows of a repository change.
    revision: u64,
}

struct Repository {
    root: PathBuf,
    /// When to read it again.
    due: Instant,
    /// The files that show their lines.
    open: Vec<Id>,
    list: List,
}

/// What shows. It never changes, so what copies from it can share it.
#[derive(Clone)]
struct List {
    sections: Rc<Result<Vec<Section>, Problem>>,
    rows: Rc<[Row]>,
}

/// A row of the list, by the positions of what it shows in the sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Heading(usize),
    File(usize, usize),
    Line(usize, usize, usize),
    /// Instead of the lines of a file.
    Said(usize, usize),
    /// How many files are left out.
    More(usize),
    /// Why the files of a section are not known.
    Problem(usize),
}

impl Changes {
    pub(crate) fn new(wake: Waker) -> Self {
        Self {
            wake,
            git: None,
            asked: false,
            in_sight: false,
            copying: false,
            repositories: Vec::new(),
            revision: 0,
        }
    }

    pub(crate) fn is_in_sight(&self) -> bool {
        self.in_sight
    }

    fn of(&self, root: &Path) -> Option<&Repository> {
        self.repositories.iter().find(|it| it.root == root)
    }

    /// How many files changed, as far as it is known.
    pub(crate) fn count(&self, root: &Path) -> Option<usize> {
        let sections = self.of(root)?.list.sections.as_ref().as_ref().ok()?;
        let count = |section: &Section| section.files.len() + section.more;
        Some(sections.iter().map(count).sum())
    }

    /// Keeps the changes at `root` up to date while they are `in_sight`. Returns whether something changed,
    /// and how long until this has to be called again.
    pub(crate) fn update(
        &mut self,
        root: Option<&Path>,
        in_sight: bool,
    ) -> (bool, Option<Duration>) {
        let answer = self.git.as_ref().and_then(Reader::answer);
        let changed = answer.is_some_and(|answer| {
            self.asked = false;
            self.keep(answer)
        });
        let appears = in_sight && !self.in_sight;
        self.in_sight = in_sight;
        let Some(root) = root.filter(|_| in_sight && !self.asked) else {
            return (changed, None);
        };
        let known = self.of(root);
        if let Some(known) = known.filter(|known| !appears && !known.waits_for_lines()) {
            let left = known.due.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                return (changed, Some(left));
            }
        }
        let question = Question {
            root: root.to_owned(),
            open: known.map_or_else(Vec::new, |known| known.open.clone()),
        };
        let git = self
            .git
            .get_or_insert_with(|| Reader::start(self.wake.clone(), git::read));
        self.asked = git.ask(question);
        (changed, None)
    }

    /// Returns whether something is new.
    fn keep(&mut self, answer: Answer) -> bool {
        let Answer {
            root,
            took,
            sections,
        } = answer;
        let due = Instant::now() + PAUSE.max(took * REST);
        let before = self.repositories.iter().position(|it| it.root == root);
        let before = before.map(|at| self.repositories.remove(at));
        let is_new = before
            .as_ref()
            .is_none_or(|it| *it.list.sections != sections);
        let mut repository = before.unwrap_or_else(|| Repository {
            root,
            due,
            open: Vec::new(),
            list: List {
                sections: Rc::new(Ok(Vec::new())),
                rows: Rc::default(),
            },
        });
        repository.due = due;
        if is_new {
            repository.list.sections = Rc::new(sections);
            repository.arrange();
            self.revision += 1;
        }
        if self.repositories.len() == KEPT {
            self.repositories.remove(0);
        }
        self.repositories.push(repository);
        is_new
    }

    /// Copies the selected code with Ctrl+C. Returns whether the key was for that. The terminal has the
    /// keyboard all the time, and there that key ends a program. So nothing stays selected after any key.
    pub(crate) fn key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.copying && tx.key_repeat() {
            return true;
        }
        self.copying = false;
        if tx.virtual_document_selection().is_none() {
            return false;
        }
        if event.key == Key::Command('c') && !event.mods.alt {
            if let Some(code) = tx
                .text_selection()
                .map(|selected| selected.text().to_owned())
            {
                tx.copy(code);
            }
            self.copying = true;
        }
        tx.clear_text_selection();
        self.copying
    }

    /// Shows the lines of a file, or hides them.
    fn toggle(&mut self, root: &Path, id: &Id) {
        let known = self.repositories.iter_mut().find(|it| it.root == root);
        let Some(repository) = known else { return };
        match repository.open.iter().position(|open| open == id) {
            Some(at) => drop(repository.open.remove(at)),
            None => repository.open.push(id.clone()),
        }
        repository.arrange();
        self.revision += 1;
    }
}

impl List {
    fn sections(&self) -> &[Section] {
        self.sections.as_deref().unwrap_or_default()
    }

    fn file(&self, section: usize, file: usize) -> Option<(&Section, &File)> {
        let section = self.sections().get(section)?;
        Some((section, section.files.get(file)?))
    }

    /// A line of code in the list, and where it is.
    fn line(&self, at: usize) -> Option<(Group, &File, Shown<'_>)> {
        let Row::Line(section, file, line) = *self.rows.get(at)? else {
            return None;
        };
        let (section, file) = self.file(section, file)?;
        let Some(Diff::Lines(lines)) = &file.diff else {
            return None;
        };
        let shown = lines.get(line).filter(|shown| shown.side != Side::Gap)?;
        Some((section.group, file, shown))
    }

    /// The code between two places, without what is around it in the list.
    fn code(&self, start: &VirtualDocumentEndpoint, end: &VirtualDocumentEndpoint) -> String {
        let rows = (start.row_index()..=end.row_index()).filter_map(|at| {
            let (_, _, shown) = self.line(at)?;
            let (mut from, mut to) = (0, shown.text.len());
            if at == start.row_index() {
                from = start.byte_offset();
            }
            if at == end.row_index() {
                to = end.byte_offset();
            }
            shown.text.get(from..to)
        });
        rows.collect::<Vec<_>>().join("\n")
    }

    /// The whole lines between two places, with where they are. Each run of lines is a diff of its own.
    fn excerpt(
        &self,
        root: &Path,
        start: &VirtualDocumentEndpoint,
        end: &VirtualDocumentEndpoint,
    ) -> String {
        let (mut first, mut last) = (start.row_index(), end.row_index());
        // It begins after the last letter of a line, or ends before the first one.
        let before = start.byte_offset();
        if last > first && before > 0 {
            let line = self.line(first);
            first += usize::from(line.is_some_and(|(_, _, line)| line.text.len() == before));
        }
        if last > first && end.byte_offset() == 0 {
            last -= 1;
        }
        let lines: Vec<_> = (first..=last).map(|at| self.line(at)).collect();
        let runs = lines.chunk_by(|line, next| match (line, next) {
            (Some((_, file, _)), Some((_, next, _))) => ptr::eq(*file, *next),
            _ => false,
        });
        let runs = runs.filter_map(|run| {
            let (group, file, _) = run.first()?.as_ref()?;
            let lines = run.iter().flatten().map(|(_, _, shown)| shown);
            Some(excerpt(root, *group, file, &lines.collect::<Vec<_>>()))
        });
        // Apart from what is before the caret already.
        format!(" {}", runs.collect::<String>())
    }
}

/// Some lines of a file that follow each other, for an agent. It can work in another folder.
fn excerpt(root: &Path, group: Group, file: &File, lines: &[&Shown]) -> String {
    // What is only in the old file has its numbers.
    let is_old = lines.iter().all(|line| line.side == Side::Removed);
    let shown = lines.iter();
    let shown = shown.filter(|line| is_old || line.side != Side::Removed);
    let mut numbers = shown.map(|line| line.number);
    let first = numbers.next().unwrap_or_default();
    let last = numbers.next_back().unwrap_or(first);
    let path = match &file.kind {
        Kind::Renamed { from } if is_old => from,
        _ => &file.path,
    };
    let mut place = format!("{}:{first}", root.join(path).display());
    if last != first {
        place.push_str(&format!("-{last}"));
    }
    place.push_str(match group {
        _ if is_old => " (before the change)",
        // The file can have other lines since then.
        Group::Committed => " (as committed)",
        Group::Uncommitted => "",
    });
    let mut fence = "```".to_owned();
    while lines.iter().any(|line| line.text.contains(&fence)) {
        fence.push('`');
    }
    let mut excerpt = format!("{place}\n{fence}diff\n");
    for line in lines {
        let sign = match line.side {
            Side::Added => '+',
            Side::Removed => '-',
            Side::Same | Side::Gap => ' ',
        };
        excerpt.push(sign);
        excerpt.push_str(line.text);
        excerpt.push('\n');
    }
    excerpt.push_str(&fence);
    excerpt.push('\n');
    excerpt
}

impl Repository {
    fn is_open(&self, group: Group, file: &File) -> bool {
        let mut open = self.open.iter();
        open.any(|id| id.group == group && id.path == file.path)
    }

    /// Whether git has not told yet what is in a file that the user opened.
    fn waits_for_lines(&self) -> bool {
        self.open.iter().any(|id| {
            let section = self.list.sections().iter().find(|it| it.group == id.group);
            let mut files = section.into_iter().flat_map(|section| &section.files);
            files.any(|file| file.path == id.path && file.diff.is_none())
        })
    }

    /// Puts the rows in order. A file that is gone is no longer open.
    fn arrange(&mut self) {
        // If git failed, they are still there.
        if let Ok(sections) = &*self.list.sections {
            self.open.retain(|id| {
                let mut sections = sections.iter();
                let section = sections.find(|section| section.group == id.group);
                section.is_some_and(|section| {
                    section.problem.is_some()
                        || section.files.iter().any(|file| file.path == id.path)
                })
            });
        }
        let mut rows = Vec::new();
        for (at, section) in self.list.sections().iter().enumerate() {
            rows.push(Row::Heading(at));
            rows.extend(section.problem.as_ref().map(|_| Row::Problem(at)));
            for (number, file) in section.files.iter().enumerate() {
                rows.push(Row::File(at, number));
                match file.diff.as_ref() {
                    Some(_) if !self.is_open(section.group, file) => {}
                    Some(Diff::Lines(lines)) => {
                        rows.extend((0..lines.len()).map(|line| Row::Line(at, number, line)));
                    }
                    Some(Diff::Said(_)) => rows.push(Row::Said(at, number)),
                    None => {}
                }
            }
            if section.more > 0 {
                rows.push(Row::More(at));
            }
        }
        self.list.rows = rows.into();
    }

    /// The same for the same thing after a change, so that the list doesn't jump.
    fn key(&self, at: usize) -> Cow<'_, str> {
        let name = |section, file| {
            let (section, file) = self.list.file(section, file)?;
            Some((group_key(section.group), file.path.display()))
        };
        let key = match self.list.rows.get(at) {
            Some(Row::Heading(section)) => {
                let section = self.list.sections().get(*section);
                section.map(|section| group_key(section.group).to_owned())
            }
            Some(Row::More(section)) => Some(format!("more-{section}")),
            Some(Row::Problem(section)) => Some(format!("problem-{section}")),
            Some(Row::File(section, file)) => {
                name(*section, *file).map(|(group, path)| format!("{group}/{path}"))
            }
            Some(Row::Said(section, file)) => {
                name(*section, *file).map(|(group, path)| format!("{group}/{path}/said"))
            }
            Some(Row::Line(section, file, line)) => {
                name(*section, *file).map(|(group, path)| format!("{group}/{path}/{line}"))
            }
            None => None,
        };
        key.map_or(Cow::Borrowed(""), Cow::Owned)
    }

    fn row(&self, look: &Look, at: usize) -> Option<El> {
        Some(match *self.list.rows.get(at)? {
            Row::Heading(section) => {
                let section = self.list.sections().get(section)?;
                heading(
                    look,
                    section.name.clone(),
                    Some(section.files.len() + section.more),
                )
            }
            Row::More(section) => {
                let more = self.list.sections().get(section)?.more;
                note(look, format!("And {more} more files."))
            }
            Row::Problem(section) => {
                let problem = self.list.sections().get(section)?.problem.as_ref()?;
                note(look, problem.to_string()).color(look.blocked)
            }
            Row::File(section, file) => {
                let (section, file) = self.list.file(section, file)?;
                self.file_row(look, section.group, file)
            }
            Row::Said(section, file) => match &self.list.file(section, file)?.1.diff {
                Some(Diff::Said(said)) => note(look, (*said).to_owned()),
                _ => return None,
            },
            Row::Line(section, file, line) => match &self.list.file(section, file)?.1.diff {
                Some(Diff::Lines(lines)) => self::line(look, &lines.get(line)?),
                _ => return None,
            },
        })
    }

    fn file_row(&self, look: &Look, group: Group, file: &File) -> El {
        let is_open = self.is_open(group, file);
        let fold = if is_open {
            &icons::CHEVRON_DOWN
        } else {
            &icons::CHEVRON_RIGHT
        };
        let name = file.path.file_name().unwrap_or(file.path.as_os_str());
        let folder = file.path.parent().map(Path::display);
        let folder = folder.map_or_else(String::new, |folder| folder.to_string());
        let beside = match &file.kind {
            Kind::Renamed { from } => format!("{folder}  from {}", from.display()),
            _ => folder,
        };
        let (letter, said, colour) = match file.kind {
            Kind::New => ("A", "New", look.done),
            Kind::Changed => ("M", "Changed", look.blocked),
            Kind::Deleted => ("D", "Deleted", look.error),
            Kind::Renamed { .. } => ("R", "Has a new name", look.accent),
            Kind::Conflict => ("!", "Has a conflict", look.error),
        };
        let count = file.count.map(|[added, removed]| {
            let part = |sign, count: usize, colour| {
                (count > 0).then(|| text(format!("{sign}{count}")).font(SMALL).color(colour))
            };
            row()
                .gap(4.0)
                .children(part("+", added, look.done))
                .children(part("−", removed, look.error))
        });
        let words = row()
            .grow(1.0)
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(
                text(name.to_string_lossy().into_owned())
                    .font(SAID)
                    .color(look.text),
            )
            .child(
                text(beside)
                    .font(SMALL)
                    .color(look.dim)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            );
        let id = Id {
            group,
            path: file.path.clone(),
        };
        let root = self.root.clone();
        row()
            .w_full()
            .h(28.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .hover_fill(look.hovered())
            .child(icon(fold, 12.0).color(look.dim))
            .child(words)
            .children(count)
            .child(
                row().w(12.0).justify_end().child(
                    text(letter)
                        .font(HEADING)
                        .color(colour)
                        .label(said.to_owned()),
                ),
            )
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.panel.changes.toggle(&root, &id);
                tx.request_poll();
            })
    }
}

/// A line of a file. Long ones go on below.
fn line(look: &Look, shown: &Shown) -> El {
    let quiet = |said: String| text(said).font(CODE).color(look.dim);
    let (sign, colour) = match shown.side {
        Side::Gap => {
            let within = quiet(format!("⋯ {}", shown.text)).truncate().min_w(0.0);
            let row = row().w_full().py(4.0).pl(NUMBER);
            return row.child(within);
        }
        Side::Same => ("", None),
        Side::Added => ("+", Some(look.done)),
        Side::Removed => ("−", Some(look.error)),
    };
    let number = quiet(shown.number.to_string());
    let sign = text(sign).font(CODE).color(colour.unwrap_or(look.dim));
    let colours = shown.parts.iter().filter_map(|part| {
        let colour = look.of_code(part.token.name())?;
        Some(ColorSpan::new(part.start as u32, part.end as u32, colour))
    });
    let line = row()
        .w_full()
        .child(row().w(NUMBER).justify_end().child(number))
        .child(row().w(SIGN).justify_center().child(sign))
        .child(
            text(shown.text.to_owned())
                .font(CODE)
                .color(look.text)
                .color_spans_shared(colours.collect())
                .selectable(true)
                .selection_color(look.selection)
                .wrap_anywhere()
                .grow(1.0)
                .min_w(0.0),
        );
    match colour {
        Some(colour) => line.fill(colour.alpha(0.1)),
        None => line,
    }
}

const fn group_key(group: Group) -> &'static str {
    match group {
        Group::Uncommitted => "work",
        Group::Committed => "commits",
    }
}

fn shown(s: &State) -> Option<&Repository> {
    s.panel.changes.of(s.panel.root()?)
}

/// The list.
pub(crate) fn list(look: &Look, changes: &Changes, root: &Path) -> El {
    let Some(repository) = changes.of(root) else {
        return col().child(note(look, "Asking git…".to_owned()));
    };
    let list = col()
        .key(format!("changes-{}", root.display()))
        .px(8.0)
        .pb(8.0)
        .scroll(ScrollSpec::default());
    match &*repository.list.sections {
        Err(problem) => return list.child(note(look, problem.to_string()).color(look.blocked)),
        Ok(sections) if sections.is_empty() => {
            return list.child(note(look, "Nothing changed.".to_owned()));
        }
        Ok(_) => {}
    }
    let growth = GrowthSpec {
        spring: Spring::NONE,
        ..GrowthSpec::default()
    };
    let rows = col().key("rows").w_full().growth(growth);
    let copied = repository.list.clone();
    let offered = repository.list.clone();
    let root = root.to_owned();
    // The revision stays, or what is selected would not stay selected while an agent changes other files.
    let rows = rows
        .selection_group(true)
        .virtual_document_copy(0, move |selected| {
            Some(copied.code(selected.start(), selected.end()))
        })
        .on_secondary_press(move |s: &mut State, at, tx: &mut Tx| {
            if let Some(selected) = tx.virtual_document_selection() {
                let (start, end) = (selected.start(), selected.end());
                let code = offered.code(start, end);
                let excerpt = offered.excerpt(&root, start, end);
                s.offer_code(code, excerpt, at, tx);
            }
        });
    list.child(
        rows.virtual_rows(
            repository.list.rows.len(),
            CODE_HEIGHT,
            |s: &State, at| shown(s).map_or(Cow::Borrowed(""), |it| it.key(at)),
            |s: &State, at| {
                shown(s)
                    .and_then(|it| it.row(s.look(), at))
                    .unwrap_or_else(el)
            },
        )
        .virtual_rows_version(changes.revision),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, SyncSender};

    use rune_highlights::Lang;

    use super::*;
    use crate::lines::Lines;

    struct Test {
        changes: Changes,
        questions: Receiver<Question>,
        answers: SyncSender<Answer>,
    }

    impl Test {
        fn new() -> Self {
            let (git, questions, answers) = Reader::fake();
            let mut changes = Changes::new(Arc::new(|| {}));
            changes.git = Some(git);
            Self {
                changes,
                questions,
                answers,
            }
        }

        fn update(&mut self) -> bool {
            self.changes.update(Some(root()), true).0
        }

        /// The files whose lines git is asked for, if it is asked.
        fn asks(&mut self) -> Option<Vec<Id>> {
            self.update();
            Some(self.questions.try_recv().ok()?.open)
        }

        /// Returns whether that is new.
        fn answer(&mut self, files: Vec<File>) -> bool {
            let section = Section {
                group: Group::Uncommitted,
                name: String::new(),
                files,
                more: 0,
                problem: None,
            };
            let answer = Answer {
                root: root().to_owned(),
                took: Duration::ZERO,
                sections: Ok(vec![section]),
            };
            self.answers.send(answer).unwrap();
            self.update()
        }

        fn toggle(&mut self, path: &str) {
            self.changes.toggle(root(), &id(path));
        }

        fn rows(&self) -> &[Row] {
            &self.changes.of(root()).unwrap().list.rows
        }
    }

    fn root() -> &'static Path {
        Path::new("/repository")
    }

    fn id(path: &str) -> Id {
        Id {
            group: Group::Uncommitted,
            path: path.into(),
        }
    }

    fn file(path: &str, diff: Option<Diff>) -> File {
        File {
            path: path.into(),
            kind: Kind::Changed,
            count: None,
            diff,
        }
    }

    #[test]
    fn a_file_opens_to_its_lines() {
        let mut test = Test::new();
        assert_eq!(test.asks(), Some(vec![]));
        let closed = || vec![file("a", None), file("b", None)];
        assert!(test.answer(closed()));
        assert_eq!(test.asks(), None);
        let files = [Row::Heading(0), Row::File(0, 0), Row::File(0, 1)];
        assert_eq!(test.rows(), files);

        test.toggle("a");
        assert_eq!(test.asks(), Some(vec![id("a")]));
        let opened = || vec![file("a", Some(Diff::Said("binary"))), file("b", None)];
        assert!(test.answer(opened()));
        assert_eq!(test.asks(), None);
        assert_eq!(test.rows()[2], Row::Said(0, 0));

        test.toggle("a");
        assert_eq!(test.rows(), files);
        assert_eq!(test.asks(), None);
    }

    #[test]
    fn only_code_is_copied() {
        let mut test = Test::new();
        test.asks();
        test.answer(vec![file("a", None), file("b", None)]);
        test.toggle("a");
        test.toggle("b");
        let far = " \n".repeat(20);
        let said = format!("@@ -1 +1 @@\n-old\n+\tnéw\n{far}+end\n");
        let lines = || Some(Diff::Lines(Lines::parse(&said, Lang::PLAIN)));
        test.answer(vec![file("a", lines()), file("b", lines())]);
        let list = &test.changes.of(root()).unwrap().list;
        let code = |start: (usize, usize), end: (usize, usize)| {
            let place = |(row, byte)| VirtualDocumentEndpoint::new(row, "", "", byte);
            list.code(&place(start), &place(end))
        };
        // The heading, the name, two lines, three around them, a gap, three more and the last.
        assert_eq!(code((2, 1), (3, 4)), "ld\n\tné");
        assert_eq!(code((3, 1), (3, 4)), "né");
        assert_eq!(code((6, 0), (8, 0)), "\n");
        assert_eq!(code((11, 0), (13, 3)), "end\nold");
        assert_eq!(code((3, 4), (99, 0)).lines().count(), 17);
    }

    #[test]
    fn an_agent_gets_whole_lines_with_their_place() {
        let mut test = Test::new();
        test.asks();
        test.answer(vec![file("new/a", None), file("b", None)]);
        test.toggle("new/a");
        test.toggle("b");
        let renamed = |diff| File {
            kind: Kind::Renamed {
                from: "old/a".into(),
            },
            ..file("new/a", diff)
        };
        let far = " \n".repeat(20);
        let said = format!("@@ -1 +1 @@\n-old\n+\tn```w\n{far}+end\n");
        let lines = || Some(Diff::Lines(Lines::parse(&said, Lang::PLAIN)));
        test.answer(vec![renamed(lines()), file("b", lines())]);
        let list = &test.changes.of(root()).unwrap().list;
        let excerpt = |start: (usize, usize), end: (usize, usize)| {
            let place = |(row, byte)| VirtualDocumentEndpoint::new(row, "", "", byte);
            list.excerpt(root(), &place(start), &place(end))
        };
        let both = " /repository/new/a:1\n````diff\n-old\n+\tn```w\n````\n";
        assert_eq!(excerpt((2, 1), (3, 2)), both);
        assert_eq!(excerpt((2, 1), (4, 0)), both, "nothing of the last line");
        let new = " /repository/new/a:1\n````diff\n+\tn```w\n````\n";
        assert_eq!(excerpt((2, 3), (3, 2)), new, "nothing of the first line");
        let gone = " /repository/old/a:1 (before the change)\n```diff\n-old\n```\n";
        assert_eq!(excerpt((2, 0), (2, 3)), gone);
        // Over the gap, and into the next file.
        let runs = [
            " /repository/new/a:3-4\n```diff\n \n \n```\n",
            "/repository/new/a:19-22\n```diff\n \n \n \n+end\n```\n",
            "/repository/b:1 (before the change)\n```diff\n-old\n```\n",
        ];
        assert_eq!(excerpt((5, 0), (13, 3)), runs.concat());
    }

    #[test]
    fn a_file_that_is_gone_is_closed() {
        let mut test = Test::new();
        test.asks();
        test.answer(vec![file("a", None)]);
        test.toggle("a");
        assert_eq!(test.asks(), Some(vec![id("a")]));
        assert!(test.answer(vec![file("b", None)]));
        assert_eq!(test.asks(), None);
        assert!(test.changes.of(root()).unwrap().open.is_empty());
    }

    #[test]
    fn git_is_asked_again_once_they_appear_or_after_a_while() {
        let mut test = Test::new();
        test.asks();
        test.answer(vec![file("a", None)]);
        test.changes.update(Some(root()), false);
        assert!(test.asks().is_some());
        assert!(!test.answer(vec![file("a", None)]), "nothing is new");
        assert_eq!(test.asks(), None);
        test.changes.repositories[0].due = Instant::now();
        assert!(test.asks().is_some());
    }
}
