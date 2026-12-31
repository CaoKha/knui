//! The web pages. [`Web::send`] compares what each page should be with what the engine was told, and
//! sends the difference, so an engine that crashed only needs to be told everything again.

use std::collections::HashMap;
use std::iter;
use std::mem;
use std::path::PathBuf;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use knui_wire::{
    Act, Answer, Command, DownloadId, Event, Failure, FileKind, MenuLine, Outcome, PageId,
    ParentWindow, Pick, Profile, Progress, Question, QuestionId, Scheme, Shortcut, Site,
};
use rune::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rune::{NativeView, TextEdit, Waker};

use crate::ads::{self, Ads};
use crate::dialog::TO_READ;
use crate::engine::Engine;

/// An engine that stops sooner than this after it started is not started again by itself.
const STABLE: Duration = Duration::from_secs(10);
/// How many events to take in before the window is drawn again.
const EVENTS: usize = 256;

pub(crate) struct Web {
    profile: PathBuf,
    downloads: PathBuf,
    /// The rules for ads, which `scripts/adblock.sh` puts there.
    adblock: PathBuf,
    /// None if they can't be kept.
    ads: Option<Ads>,
    wake: Waker,
    engine: Option<Running>,
    /// How many engines there were. Each numbers its questions from the start.
    engines: u32,
    pages: HashMap<PageId, Page>,
    /// The page to give the keyboard to.
    focus: Option<PageId>,
    /// The page that the engine lets take the keyboard.
    keyboard: Option<PageId>,
}

struct Running {
    engine: Engine,
    /// Whether it found rules for ads.
    blocks_ads: bool,
    since: Instant,
}

pub(crate) struct Page {
    pub(crate) view: NativeView,
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) profile: Profile,
    /// Where to go once it is open.
    load: Option<String>,
    pub(crate) nav: Nav,
    /// What the user chose, if they did.
    chosen: Option<Scheme>,
    /// Whether its process died, until it is loaded again.
    pub(crate) crashed: bool,
    /// What it waits for, the oldest first.
    questions: Vec<Asked>,
    /// What the user allowed. The page hears it once it has the keyboard back, as Chromium still
    /// refuses the clipboard to a page without it.
    allowed: Vec<QuestionId>,
    /// The files it saves, the newest last, and those that ended without the user's notice.
    downloads: Vec<Download>,
    want: Want,
    engine: Told,
}

#[derive(Default)]
pub(crate) struct Nav {
    pub(crate) loading: bool,
    pub(crate) can_go_back: bool,
    pub(crate) can_go_forward: bool,
}

pub(crate) struct Asked {
    pub(crate) id: QuestionId,
    pub(crate) site: String,
    pub(crate) question: Question,
    /// What the user has typed, if the page wants a text.
    pub(crate) field: Option<TextEdit>,
    /// When it came, or last began to show.
    since: Instant,
}

pub(crate) struct Download {
    id: DownloadId,
    pub(crate) name: String,
    pub(crate) progress: Progress,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    Shown,
    Hidden,
    Closed,
}

/// What the engine knows of a page.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Told {
    Nothing,
    Opening,
    Open {
        shown: bool,
        /// What the page said last, or was told since. It doesn't hear that while its process is dead.
        scheme: Option<Scheme>,
    },
    Closing,
}

/// What the rest of the app has to react to.
pub(crate) enum Change {
    Titled,
    /// It has another address.
    Moved {
        page: PageId,
        /// Whether that is at another site. A later address can be back at the first one already.
        leaves: bool,
    },
    Pressed(PageId),
    TabbedOut {
        page: PageId,
        backward: bool,
    },
    Shortcut(Shortcut),
    /// A page waits for an answer.
    Asks,
    AsksFiles(Files),
    AsksMenu(PageMenu),
    /// A question went away, and with it perhaps what had the keyboard.
    Withdrawn(QuestionId),
    /// A link asks for a page of its own.
    NewPage {
        beside: PageId,
        url: String,
    },
    Opened,
    /// What came of [`Web::act`].
    Did {
        page: PageId,
        did: Result<Outcome, Failure>,
    },
    /// It is gone, perhaps because it closed itself.
    Closed(PageId),
    /// Its process died, and only a user brings it back.
    Crashed,
    /// The engine is gone, perhaps with a new one in its place already.
    EngineEnded,
}

/// The menu that a page waits for.
pub(crate) struct PageMenu {
    pub(crate) id: QuestionId,
    /// Where it belongs in the window.
    pub(crate) at: (i32, i32),
    pub(crate) lines: Vec<MenuLine>,
}

/// The files that a page waits for.
pub(crate) struct Files {
    pub(crate) site: String,
    pub(crate) pick: Pick,
    pub(crate) kinds: Vec<FileKind>,
    pub(crate) reply: FilesReply,
}

/// Which question the picked files answer. The engine can be another one by then.
#[derive(Clone, Copy)]
pub(crate) struct FilesReply {
    engine: u32,
    id: QuestionId,
}

/// A field with a text that typing replaces.
pub(crate) fn selected(text: &str) -> TextEdit {
    let mut edit = TextEdit::new(text);
    (edit.anchor, edit.focus) = (0, text.len());
    edit
}

impl Asked {
    fn new(id: QuestionId, site: String, question: Question) -> Self {
        let field = match &question {
            Question::Prompt { suggested, .. } => Some(selected(suggested)),
            Question::Use(_) | Question::Alert(_) | Question::Confirm(_) => None,
        };
        Self {
            id,
            site,
            question,
            field,
            since: Instant::now(),
        }
    }

    /// Whether this answer counts now. A page can ask at the first press of a double click, under the second.
    fn takes(&self, answer: &Answer) -> bool {
        let allows = matches!((&self.question, answer), (Question::Use(_), Answer::Yes));
        !allows || self.since.elapsed() >= TO_READ
    }

    /// Whether the page stands still until the answer.
    pub(crate) fn is_dialog(&self) -> bool {
        match self.question {
            Question::Alert(_) | Question::Confirm(_) | Question::Prompt { .. } => true,
            Question::Use(_) => false,
        }
    }

    /// What the user agrees to, with what they typed.
    pub(crate) fn yes(&self) -> Answer {
        match &self.field {
            None => Answer::Yes,
            Some(field) => Answer::Text(field.text.clone()),
        }
    }
}

impl Page {
    /// The scheme it has now, if that is known.
    pub(crate) fn scheme(&self) -> Option<Scheme> {
        self.chosen.or(match self.engine {
            Told::Open { scheme, .. } => scheme,
            Told::Nothing | Told::Opening | Told::Closing => None,
        })
    }

    /// Whether the engine has it.
    pub(crate) fn is_open(&self) -> bool {
        matches!(self.engine, Told::Open { .. })
    }

    /// The question to show.
    pub(crate) fn question(&self) -> Option<&Asked> {
        self.questions.first()
    }

    /// Whether it stands still until the user answers.
    pub(crate) fn has_dialog(&self) -> bool {
        self.questions.iter().any(Asked::is_dialog)
    }

    /// Takes a question away, and shows the next one.
    fn end_question(&mut self, id: QuestionId) -> Option<Asked> {
        let at = self.questions.iter().position(|asked| asked.id == id)?;
        let ended = self.questions.remove(at);
        if at == 0 {
            self.show_question();
        }
        Some(ended)
    }

    /// From now on the user sees the first one.
    fn show_question(&mut self) {
        if let Some(first) = self.questions.first_mut() {
            first.since = Instant::now();
        }
    }

    /// The download to show.
    pub(crate) fn download(&self) -> Option<&Download> {
        self.downloads.last()
    }

    fn parent_window(&self) -> Option<ParentWindow> {
        match self.view.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(window) => window.window.try_into().ok().map(ParentWindow),
            RawWindowHandle::Xcb(window) => Some(ParentWindow(window.window.get())),
            _ => None,
        }
    }

    /// The next thing to tell the engine.
    fn next_command(&mut self, page: PageId) -> Option<Command> {
        let (command, told) = match (self.engine, self.want) {
            (Told::Nothing, Want::Shown) => {
                let parent = self.parent_window()?;
                if let Some(url) = self.load.take() {
                    self.url = url;
                }
                let url = self.url.clone(); // Kept, to open the page again after a crash.
                let profile = self.profile;
                let open = Command::Open {
                    page,
                    parent,
                    url,
                    profile,
                };
                (open, Told::Opening)
            }
            (Told::Open { .. }, Want::Closed) => (Command::Close(page), Told::Closing),
            (
                Told::Open {
                    shown,
                    scheme: known,
                },
                _,
            ) if let Some(scheme) = self.chosen
                && known != self.chosen =>
            {
                let told = Told::Open {
                    shown,
                    scheme: self.chosen,
                };
                (Command::Scheme { page, scheme }, told)
            }
            (Told::Open { shown, scheme }, Want::Shown) if !shown => {
                let shown = true;
                (Command::Show(page), Told::Open { shown, scheme })
            }
            (Told::Open { shown, scheme }, Want::Hidden) if shown => {
                let shown = false;
                (Command::Hide(page), Told::Open { shown, scheme })
            }
            (told @ Told::Open { .. }, _) => (
                Command::Load {
                    page,
                    url: self.load.take()?,
                },
                told,
            ),
            (Told::Nothing | Told::Opening | Told::Closing, _) => return None,
        };
        self.engine = told;
        Some(command)
    }
}

impl Download {
    fn is_over(&self) -> bool {
        !matches!(self.progress, Progress::Running { .. })
    }
}

impl Web {
    pub(crate) fn new(profile: PathBuf, downloads: PathBuf, adblock: PathBuf, wake: Waker) -> Self {
        let ads = Ads::open(&adblock)
            .inspect_err(|error| eprintln!("knui: can't keep the sites with ads: {error}"));
        let mut web = Self {
            profile,
            downloads,
            adblock,
            ads: ads.ok(),
            wake,
            engine: None,
            engines: 0,
            pages: HashMap::new(),
            focus: None,
            keyboard: None,
        };
        web.start_engine();
        web
    }

    pub(crate) fn has_engine(&self) -> bool {
        self.engine.is_some()
    }

    /// Forgets what only the engine that ended knew.
    fn engine_ended(&mut self) {
        self.engine = None;
        self.keyboard = None;
        self.pages.retain(|_, page| page.want != Want::Closed);
        for page in self.pages.values_mut() {
            page.engine = Told::Nothing;
            page.view.set_occupied(false);
            page.crashed = false;
            page.nav = Nav::default();
            page.questions.clear();
            page.allowed.clear();
            for download in &mut page.downloads {
                if !download.is_over() {
                    download.progress = Progress::Failed;
                }
            }
        }
    }

    /// Starts an engine, which then opens the pages again.
    pub(crate) fn start_engine(&mut self) {
        self.engines += 1;
        self.engine = match Engine::start(
            &self.profile,
            &self.downloads,
            &self.adblock,
            self.wake.clone(),
        ) {
            Ok(engine) => Some(Running {
                engine,
                blocks_ads: self.adblock.join(knui_wire::BLOCKLIST).is_file(),
                since: Instant::now(),
            }),
            Err(error) => {
                eprintln!("knui: {error:#}");
                None
            }
        };
    }

    /// Opens a page once it has been shown.
    pub(crate) fn open(&mut self, page: PageId, url: String, profile: Profile) {
        let view = NativeView::new();
        let title = String::new();
        self.pages.insert(
            page,
            Page {
                view,
                title,
                url,
                profile,
                load: None,
                nav: Nav::default(),
                chosen: None,
                crashed: false,
                questions: Vec::new(),
                allowed: Vec::new(),
                downloads: Vec::new(),
                want: Want::Hidden,
                engine: Told::Nothing,
            },
        );
    }

    pub(crate) fn page(&self, page: PageId) -> Option<&Page> {
        self.pages.get(&page)
    }

    /// Whether the page can take keys.
    pub(crate) fn takes_keys(&self, page: PageId) -> bool {
        self.page(page).is_some_and(|page| {
            matches!(page.engine, Told::Open { shown: true, .. }) && !page.crashed
        })
    }

    /// Any page that has a window.
    pub(crate) fn a_window(&self) -> Option<&NativeView> {
        let mut views = self.pages.values().map(|page| &page.view);
        views.find(|view| view.window_handle().is_ok())
    }

    /// Closes the pages that `exists` doesn't know. Their windows go when the engine has closed them.
    pub(crate) fn retain(&mut self, exists: impl Fn(PageId) -> bool) {
        for (id, page) in &mut self.pages {
            if !exists(*id) {
                page.want = Want::Closed;
            }
        }
    }

    /// Shows this page, if any, and hides the others.
    pub(crate) fn show_only(&mut self, shown: Option<PageId>) {
        for (id, page) in &mut self.pages {
            if page.want != Want::Closed {
                let is_shown = shown == Some(*id);
                if is_shown && page.want == Want::Hidden {
                    page.show_question();
                }
                page.want = if is_shown { Want::Shown } else { Want::Hidden };
            }
        }
    }

    /// Says which page may take the keyboard, if any. Returns whether that is news.
    pub(crate) fn allow_keyboard(&mut self, page: Option<PageId>) -> bool {
        let news = self.keyboard != page;
        if news {
            self.keyboard = page;
            self.tell(Command::Keyboard(page));
        }
        news
    }

    /// Says which page gets the keyboard by the next [`Web::send`], if it may still take it then.
    pub(crate) fn focus(&mut self, page: Option<PageId>) {
        self.focus = page;
    }

    pub(crate) fn load(&mut self, page: PageId, url: String) {
        if let Some(page) = self.pages.get_mut(&page) {
            page.crashed = false;
            page.load = Some(url);
        }
    }

    pub(crate) fn reload(&mut self, page: PageId) {
        if let Some(state) = self.pages.get_mut(&page) {
            state.crashed = false;
        }
        self.tell(Command::Reload(page));
    }

    /// Whether the site at an address may show ads. None if it can't be chosen.
    pub(crate) fn allows_ads(&self, address: &str) -> Option<bool> {
        let running = self.engine.as_ref()?;
        let ads = self.ads.as_ref().filter(|_| running.blocks_ads)?;
        Some(ads.allows(&ads::site(address)?))
    }

    /// Allows the ads of the site that the page shows, or no longer, and loads it again.
    pub(crate) fn toggle_ads(&mut self, page: PageId) {
        if let Some(ads) = &mut self.ads
            && let Some(site) = self.pages.get(&page).and_then(|page| ads::site(&page.url))
        {
            if let Err(error) = ads.toggle(site) {
                eprintln!("knui: can't keep the sites with ads: {error}");
            }
            self.reload(page);
        }
    }

    /// Shows the page in its other scheme from now on, unless that isn't known yet.
    pub(crate) fn toggle_scheme(&mut self, page: PageId) {
        if let Some(page) = self.pages.get_mut(&page)
            && let Some(scheme) = page.scheme()
        {
            page.chosen = Some(match scheme {
                Scheme::Light => Scheme::Dark,
                Scheme::Dark => Scheme::Light,
            });
        }
    }

    /// Does something with an open page for an agent, if it is at this site. [`Change::Did`] or
    /// [`Change::EngineEnded`] follows.
    pub(crate) fn act(&mut self, page: PageId, site: Site, act: Act) {
        self.tell(Command::Act { page, site, act });
    }

    /// Says whether agents may use an open page of the user.
    pub(crate) fn lend(&mut self, page: PageId, lent: bool) {
        self.tell(Command::Lend { page, lent });
    }

    pub(crate) fn stop(&mut self, page: PageId) {
        self.tell(Command::Stop(page));
    }

    pub(crate) fn back(&mut self, page: PageId) {
        self.tell(Command::Back(page));
    }

    pub(crate) fn forward(&mut self, page: PageId) {
        self.tell(Command::Forward(page));
    }

    /// What the user types to answer a question.
    pub(crate) fn field(&mut self, page: PageId, id: QuestionId) -> Option<&mut TextEdit> {
        let mut questions = self.pages.get_mut(&page)?.questions.iter_mut();
        questions.find(|asked| asked.id == id)?.field.as_mut()
    }

    /// Answers a question, unless it went away.
    pub(crate) fn answer(
        &mut self,
        page: PageId,
        id: QuestionId,
        answer: impl FnOnce(&Asked) -> Answer,
    ) {
        let Some(state) = self.pages.get_mut(&page) else {
            return;
        };
        let Some(asked) = state.questions.iter().find(|asked| asked.id == id) else {
            return;
        };
        let answer = answer(asked);
        if !asked.takes(&answer) {
            return;
        }
        let Some(asked) = state.end_question(id) else {
            return;
        };
        match (asked.question, answer) {
            (Question::Use(_), Answer::Yes) => state.allowed.push(id),
            (_, answer) => self.tell(Command::Answer {
                question: id,
                answer,
            }),
        }
    }

    /// Tells what the user chose from a page's menu, if anything.
    pub(crate) fn answer_menu(&mut self, question: QuestionId, chosen: Option<i32>) {
        let answer = chosen.map_or(Answer::No, Answer::Chosen);
        self.tell(Command::Answer { question, answer });
    }

    /// Gives a page the files that the user picked, unless there were none.
    pub(crate) fn answer_files(&mut self, reply: FilesReply, files: Vec<String>) {
        if reply.engine == self.engines {
            self.tell(Command::Answer {
                question: reply.id,
                answer: if files.is_empty() {
                    Answer::No
                } else {
                    Answer::Files(files)
                },
            });
        }
    }

    /// Cancels the shown download if it runs, and forgets it if it is over. Returns the file it saved.
    pub(crate) fn end_download(&mut self, page: PageId) -> Option<String> {
        let downloads = &mut self.pages.get_mut(&page)?.downloads;
        let Some(over) = downloads.pop_if(|download| download.is_over()) else {
            let running = downloads.last()?.id;
            self.tell(Command::CancelDownload(running));
            return None;
        };
        match over.progress {
            Progress::Saved(file) => Some(file),
            Progress::Running { .. } | Progress::Failed => None,
        }
    }

    /// Takes in what the engine said. Returns whether there may be more.
    pub(crate) fn update(&mut self, changes: &mut Vec<Change>) -> bool {
        for _ in 0..EVENTS {
            let Some(running) = &self.engine else {
                return false;
            };
            match running.engine.next_event() {
                Ok(event) => changes.extend(self.receive(event)),
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => {
                    let stable = running.since.elapsed() > STABLE;
                    self.engine_ended();
                    if stable {
                        self.start_engine();
                    }
                    changes.push(Change::EngineEnded);
                }
            }
        }
        true
    }

    /// Tells the engine what should be different. No page gets the keyboard while
    /// that `must_wait`. Returns whether anything is left for later.
    pub(crate) fn send(&mut self, must_wait: impl FnOnce() -> bool) -> bool {
        // Closed without the engine ever having heard of it.
        self.pages
            .retain(|_, page| (page.want, page.engine) != (Want::Closed, Told::Nothing));
        let mut commands: Vec<Command> = self
            .pages
            .iter_mut()
            .flat_map(|(id, page)| iter::from_fn(|| page.next_command(*id)))
            .collect();
        // Last, as a hidden page can't take it.
        let focus = self.focus.take_if(|_| !must_wait());
        let focus = focus.filter(|page| self.keyboard == Some(*page));
        commands.extend(focus.map(Command::Focus));
        for command in commands {
            self.tell(command);
        }
        let waits = |page: &Page| (page.want, page.engine) == (Want::Shown, Told::Nothing);
        self.focus.is_some() || self.pages.values().any(waits)
    }

    fn receive(&mut self, event: Event) -> Option<Change> {
        match event {
            Event::Opened(id) => {
                let page = self.pages.get_mut(&id)?;
                page.engine = Told::Open {
                    shown: true,
                    scheme: None,
                };
                page.view.set_occupied(true);
                Some(Change::Opened)
            }
            Event::Title { page: id, title } => {
                self.pages.get_mut(&id)?.title = title;
                Some(Change::Titled)
            }
            Event::Url { page: id, url } => {
                let page = self.pages.get_mut(&id)?;
                let leaves = Site::of(&page.url) != Site::of(&url);
                page.url = url;
                Some(Change::Moved { page: id, leaves })
            }
            Event::Loading {
                page: id,
                loading,
                can_go_back,
                can_go_forward,
            } => {
                let page = self.pages.get_mut(&id)?;
                page.nav = Nav {
                    loading,
                    can_go_back,
                    can_go_forward,
                };
                if loading {
                    page.crashed = false;
                }
                Some(Change::Titled)
            }
            Event::Scheme { page: id, scheme } => {
                if let Told::Open { scheme: known, .. } = &mut self.pages.get_mut(&id)?.engine {
                    *known = Some(scheme);
                }
                Some(Change::Titled)
            }
            Event::NewPage { beside, url } => Some(Change::NewPage { beside, url }),
            Event::Asks {
                page,
                id,
                site,
                question,
            } => {
                self.pages
                    .get_mut(&page)?
                    .questions
                    .push(Asked::new(id, site, question));
                Some(Change::Asks)
            }
            Event::AsksFiles {
                page,
                id,
                site,
                pick,
                kinds,
            } => {
                self.page(page)?;
                Some(Change::AsksFiles(Files {
                    site,
                    pick,
                    kinds,
                    reply: FilesReply {
                        engine: self.engines,
                        id,
                    },
                }))
            }
            Event::AsksMenu { id, at, lines } => Some(Change::AsksMenu(PageMenu { id, at, lines })),
            Event::Withdrawn { page, question } => {
                // A window that a page opened can close after the page.
                if let Some(page) = self.pages.get_mut(&page) {
                    page.end_question(question);
                }
                Some(Change::Withdrawn(question))
            }
            Event::Download {
                page,
                id,
                name,
                progress,
            } => {
                let downloads = &mut self.pages.get_mut(&page)?.downloads;
                let new = Download { id, name, progress };
                if let Some(known) = downloads
                    .iter_mut()
                    .find(|known| known.id == id && !known.is_over())
                {
                    *known = new;
                } else {
                    downloads.retain(|old| !matches!(old.progress, Progress::Saved(_)));
                    downloads.push(new);
                }
                Some(Change::Titled)
            }
            Event::Focused(id) => {
                if self.keyboard != Some(id) {
                    return None;
                }
                for question in mem::take(&mut self.pages.get_mut(&id)?.allowed) {
                    self.tell(Command::Answer {
                        question,
                        answer: Answer::Yes,
                    });
                }
                None
            }
            Event::Pressed(page) => Some(Change::Pressed(page)),
            Event::TabbedOut { page, backward } => Some(Change::TabbedOut { page, backward }),
            Event::Shortcut(shortcut) => Some(Change::Shortcut(shortcut)),
            Event::Did { page, did } => Some(Change::Did { page, did }),
            Event::Crashed(id) => {
                self.pages.get_mut(&id)?.crashed = true;
                Some(Change::Crashed)
            }
            Event::Closed(id) => {
                self.pages.remove(&id)?;
                Some(Change::Closed(id))
            }
        }
    }

    fn tell(&mut self, command: Command) {
        if let Some(running) = &self.engine
            && running.engine.send(command).is_err()
        {
            // It hangs, or has quit already. Its events end now, and `update` starts another.
            running.engine.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use knui_wire::Use;

    use super::*;

    const PAGE: PageId = PageId(1);
    const OTHER: PageId = PageId(2);

    /// Two pages without an engine, the first of which shows and asks twice.
    fn asks_twice() -> Web {
        let mut web = Web {
            profile: PathBuf::new(),
            downloads: PathBuf::new(),
            adblock: PathBuf::new(),
            ads: None,
            wake: Arc::new(|| {}),
            engine: None,
            engines: 0,
            pages: HashMap::new(),
            focus: None,
            keyboard: None,
        };
        for page in [PAGE, OTHER] {
            web.open(page, String::new(), Profile::User);
        }
        web.show_only(Some(PAGE));
        for id in [1, 2] {
            web.receive(Event::Asks {
                page: PAGE,
                id: QuestionId(id),
                site: "a.example".into(),
                question: Question::Use(vec![Use::Camera]),
            });
        }
        web
    }

    /// As if the user had time to read all that shows.
    fn wait(web: &mut Web) {
        for asked in &mut web.pages.get_mut(&PAGE).unwrap().questions {
            asked.since -= TO_READ;
        }
    }

    /// Presses "Allow", and tells what the page may use.
    fn allow(web: &mut Web, id: u32) -> Vec<u32> {
        web.answer(PAGE, QuestionId(id), Asked::yes);
        web.pages[&PAGE].allowed.iter().map(|id| id.0).collect()
    }

    #[test]
    fn a_question_that_only_just_shows_allows_nothing() {
        let mut web = asks_twice();
        assert!(allow(&mut web, 1).is_empty());
        wait(&mut web);
        assert_eq!(allow(&mut web, 1), [1]);
        assert_eq!(allow(&mut web, 2), [1], "it came up under the last press");
        wait(&mut web);
        // Another page was over it, and went at a press.
        web.show_only(Some(OTHER));
        web.show_only(Some(PAGE));
        assert_eq!(allow(&mut web, 2), [1]);
        web.show_only(Some(PAGE));
        wait(&mut web);
        assert_eq!(allow(&mut web, 2), [1, 2]);
    }

    #[test]
    fn a_page_leaves_its_site_even_if_it_comes_back_at_once() {
        let mut web = asks_twice();
        let mut leaves = |url: &str| {
            let moved = web.receive(Event::Url {
                page: PAGE,
                url: url.into(),
            });
            matches!(moved, Some(Change::Moved { leaves: true, .. }))
        };
        assert!(leaves("https://a.example/"));
        assert!(!leaves("https://a.example/b"));
        assert!(leaves("https://b.example/"));
        assert!(leaves("https://a.example/b"));
    }

    /// What the engine is told next of an open page, if anything.
    fn told(web: &mut Web) -> Option<Command> {
        web.pages.get_mut(&PAGE).unwrap().next_command(PAGE)
    }

    #[test]
    fn a_press_shows_the_other_scheme_and_an_engine_that_starts_again_hears_of_it() {
        let mut web = asks_twice();
        web.toggle_scheme(PAGE);
        web.receive(Event::Opened(PAGE));
        assert_eq!(told(&mut web), None, "the page has no document yet");
        let says = |scheme| Event::Scheme { page: PAGE, scheme };
        web.receive(says(Scheme::Dark));
        assert_eq!(web.pages[&PAGE].scheme(), Some(Scheme::Dark));
        assert_eq!(told(&mut web), None, "nobody chose it");
        web.toggle_scheme(PAGE);
        for _ in 0..2 {
            let scheme = Scheme::Light;
            assert_eq!(web.pages[&PAGE].scheme(), Some(scheme));
            assert_eq!(told(&mut web), Some(Command::Scheme { page: PAGE, scheme }));
            assert_eq!(told(&mut web), None);
            web.receive(says(scheme));
            assert_eq!(told(&mut web), None);
            web.engine_ended();
            web.receive(Event::Opened(PAGE));
        }
        told(&mut web);
        web.receive(says(Scheme::Dark));
        let scheme = Scheme::Light;
        let again = Some(Command::Scheme { page: PAGE, scheme });
        assert_eq!(told(&mut web), again, "it crashed before it was told");
        assert_eq!(web.pages[&OTHER].scheme(), None);
    }

    #[test]
    fn no_counts_at_once() {
        let mut web = asks_twice();
        web.answer(PAGE, QuestionId(1), |_| Answer::No);
        assert_eq!(web.pages[&PAGE].question().unwrap().id, QuestionId(2));
    }
}
