//! The web engine: a process that puts Chromium pages in the app's windows.
//!
//! `knui-web <profile folder> <downloads folder>`. See `knui-wire` for what it reads and writes. CEF runs on threads of
//! its own and its handlers only send [`Input`]s, so the main thread owns everything that changes.

mod adblock;
mod agent;
mod devtools;
mod downloads;
mod handlers;
mod questions;
mod scheme;
mod x11;

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, TryLockError};
use std::io;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use cef::{
    BrowserHost, CefString, DownloadItemCallback, FileDialogCallback, ImplBrowser, ImplBrowserHost,
    ImplDownloadItemCallback, ImplFrame, MouseEvent, RequestContext, RunContextMenuCallback,
    Settings, args::Args, sys,
};
use knui_wire::{
    Act, Answer, Command, DownloadId, Event, Failure, FileKind, MenuLine, PageId, Pick, Profile,
    Progress, Question, QuestionId,
};
use rustix::process::{Signal, getpid, kill_process};
use x11rb::protocol::xproto::Window;

use adblock::{Hiding, Requests};
use devtools::DevTools;
use handlers::{Outlet, Place};
use questions::Reply;
use x11::{Around, Display, WheelStep};

/// How many inputs can wait. A full queue holds up CEF until there is room.
const INBOX: usize = 1024;
/// How long the main thread may leave no room for a command.
const HANG: Duration = Duration::from_millis(500);
/// How long pages get to close.
const CLOSE_PAGES: Duration = Duration::from_millis(300);
/// How long a page may hold up that it closes or goes elsewhere, as Chromium has it.
const LEAVE_PAGE: Duration = Duration::from_secs(1);
/// How long nothing happens until the windows of the pages that aren't closed are looked at.
const CLOSE_GONE: Duration = Duration::from_millis(10);
/// How long the engine may run once the app is gone.
const EXIT: Duration = Duration::from_millis(800);
/// How long an engine that is still closing may keep the profile: more than [`EXIT`].
const LOCK: Duration = Duration::from_secs(2);

/// Everything the main thread reacts to.
enum Input {
    Command(Command),
    Created {
        place: Place,
        host: BrowserHost,
        window: Window,
        /// How many pixels a point of the page has.
        scale: f32,
    },
    Closed(Place),
    /// The page had its time to close.
    Overdue(PageId),
    /// It doesn't hang.
    Responds(Place),
    /// A page that is to go elsewhere had its time to respond.
    Unresponsive(PageId),
    Crashed(Place),
    /// It shows something else now, so its questions don't count any more.
    NewDocument(Place),
    /// What the window of a popup is called.
    Name {
        place: Place,
        name: String,
    },
    Asks {
        place: Place,
        site: String,
        question: Question,
        reply: Reply,
    },
    AsksFiles {
        place: Place,
        site: String,
        pick: Pick,
        kinds: Vec<FileKind>,
        callback: FileDialogCallback,
    },
    AsksMenu {
        place: Place,
        /// Where it was asked for in the page, in points.
        at: (i32, i32),
        lines: Vec<MenuLine>,
        callback: RunContextMenuCallback,
    },
    /// Chromium no longer wants to know about a permission.
    PromptGone {
        place: Place,
        prompt: u64,
    },
    /// Nor what the user says to dialogs.
    DialogsGone(Place),
    /// The file that a download goes to.
    Saves {
        id: DownloadId,
        path: PathBuf,
    },
    Download {
        page: PageId,
        id: DownloadId,
        progress: Progress,
        callback: DownloadItemCallback,
    },
    Event(Event),
    Wheel(WheelStep),
    /// The app gave a page's window the keyboard.
    Entered(Window),
    /// The user presses a mouse button in a page.
    Pressed(Window),
    /// The app is gone, or wants the engine gone.
    Quit,
}

fn main() -> anyhow::Result<()> {
    let _ = cef::api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = Args::new();
    // Chromium starts this program again for each of its other processes.
    let mut pages = Hiding::for_pages().map(handlers::pages);
    let code = cef::execute_process(
        Some(args.as_main_args()),
        pages.as_mut(),
        std::ptr::null_mut(),
    );
    if code >= 0 {
        std::process::exit(code);
    }

    let folders: Vec<String> = std::env::args_os()
        .skip(1)
        .filter_map(|folder| folder.into_string().ok())
        .collect();
    let [profile, downloads] = folders.as_slice() else {
        bail!("usage: knui-web <profile folder> <downloads folder>, both in UTF-8");
    };
    let (commands, events) = take_pipes().context("could not take over the app's pipes")?;
    let (inputs, inbox) = mpsc::sync_channel(INBOX);
    let reader = inputs.clone();
    // Before anything that waits, so that the engine also notices then that the app is gone.
    thread::spawn(move || read_commands(commands, &reader));

    let requests = Arc::new(Requests::new());
    let early = Arc::clone(&requests);
    // Chromium needs longer to start than the rules to be read.
    thread::spawn(move || {
        early.rules();
    });

    let lock = lock(profile)?;
    let scale = start_cef(&args, profile)?;
    let (display, wheel) = Display::connect()?;
    let wheel_inputs = inputs.clone();
    thread::spawn(move || {
        if let Err(error) = wheel.run(&wheel_inputs) {
            eprintln!("knui-web: no longer watches the wheel: {error}");
        }
    });
    let context = handlers::profile(Arc::clone(&requests)).context("Chromium has no profile")?;
    let mut engine = Engine {
        context,
        agents: None,
        agents_folder: format!("{profile}/agents"),
        scale,
        display,
        inputs,
        downloads: Path::new(downloads).into(),
        requests,
        keyboard: Arc::default(),
        lent: Arc::default(),
        events,
        browsers: HashMap::new(),
        questions: HashMap::new(),
        asked: 0,
        acts: Vec::new(),
        running: HashMap::new(),
    };
    engine.run(&inbox);
    engine.close(&inbox);
    // A handler that is still waiting for room in the queue would hold up the shutdown.
    drop(inbox);
    cef::shutdown();
    drop(lock);
    Ok(())
}

/// Takes the app's pipes for this process alone. Chromium's other processes and anything that prints
/// then get an empty input and the error output instead.
fn take_pipes() -> io::Result<(File, File)> {
    let commands = io::stdin().as_fd().try_clone_to_owned()?;
    let events = io::stdout().as_fd().try_clone_to_owned()?;
    rustix::stdio::dup2_stdin(File::open("/dev/null")?)?;
    rustix::stdio::dup2_stdout(io::stderr())?;
    Ok((commands.into(), events.into()))
}

/// Chromium allows one engine for each profile.
fn lock(profile: &str) -> anyhow::Result<File> {
    let file =
        File::create(format!("{profile}/knui.lock")).context("could not use the profile folder")?;
    let deadline = Instant::now() + LOCK;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(TryLockError::WouldBlock) => bail!("another Knui is using {profile}"),
            Err(TryLockError::Error(error)) => {
                return Err(error).context("could not lock the profile");
            }
        }
    }
}

/// Returns how many pixels a dot of a page has, once pages can be opened.
fn start_cef(args: &Args, profile: &str) -> anyhow::Result<f64> {
    let settings = Settings {
        multi_threaded_message_loop: 1,
        command_line_args_disabled: 1,
        root_cache_path: profile.into(),
        cache_path: profile.into(),
        persist_session_cookies: 1,
        log_file: CefString::from(format!("{profile}/chromium.log").as_str()),
        log_severity: sys::cef_log_severity_t::LOGSEVERITY_WARNING.into(),
        ..Settings::default()
    };
    let scale = x11::scale().unwrap_or_else(|error| {
        eprintln!("knui-web: pages may have the wrong size: {error}");
        1.0
    });
    let (ready, is_ready) = mpsc::sync_channel(1);
    let started = cef::initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut handlers::app(scale, ready)),
        std::ptr::null_mut(),
    );
    ensure!(
        started == 1,
        "Chromium did not start: exit code {}",
        cef::get_exit_code()
    );
    is_ready.recv().context("Chromium stopped while starting")?;
    Ok(scale)
}

/// Reads until the app is gone or makes no sense, or the main thread hangs. Then it ends the engine.
fn read_commands(from: File, inputs: &SyncSender<Input>) {
    for command in knui_wire::receive(from) {
        let command = match command {
            Ok(command) => command,
            Err(error) => {
                eprintln!("knui-web: bad command: {error}");
                break;
            }
        };
        if !put(inputs, Input::Command(command)) {
            break;
        }
    }
    thread::spawn(|| {
        thread::sleep(EXIT);
        eprintln!("knui-web: did not stop in time");
        let _ = kill_process(getpid(), Signal::KILL);
    });
    let _ = inputs.send(Input::Quit);
}

/// Waits for room, but not for a main thread that hangs.
fn put(inputs: &SyncSender<Input>, mut input: Input) -> bool {
    let deadline = Instant::now() + HANG;
    loop {
        input = match inputs.try_send(input) {
            Ok(()) => return true,
            Err(TrySendError::Full(input)) if Instant::now() < deadline => input,
            Err(_) => return false,
        };
        thread::sleep(Duration::from_millis(1));
    }
}

/// The pages and popups that aren't closed. None until Chromium has made the page.
type Browsers = HashMap<Place, Option<Browser>>;

struct Browser {
    host: BrowserHost,
    window: Window,
    /// The window inside it that gets the input.
    content: Window,
    /// None for a popup.
    around: Option<Around>,
    scale: f32,
    /// None for a popup.
    tools: Option<Arc<DevTools>>,
    /// Whether the app has it out of sight.
    hidden: bool,
    leaves: Option<Leave>,
    /// Nothing can respond until there is a new document.
    crashed: bool,
}

/// A page goes elsewhere once it responds, as Chromium would wait for a script that hangs.
struct Leave {
    since: Instant,
    /// All that was asked for since then, as each Back counts.
    ways: Vec<Way>,
}

enum Way {
    To(String),
    Back,
    Forward,
    Again,
}

/// What is done for an agent, until the app hears what came of it.
struct Acting {
    page: PageId,
    kind: Kind,
    /// Set once nobody wants it any more.
    stopped: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Reads,
    Looks,
    /// Clicks or types.
    Uses,
}

impl Kind {
    fn of(act: &Act) -> Self {
        match act {
            Act::Read => Self::Reads,
            Act::Look => Self::Looks,
            Act::Click(_) | Act::Type { .. } => Self::Uses,
        }
    }
}

/// Everything that changes while the app is there.
struct Engine {
    context: RequestContext,
    /// The profile of the pages for agents, once there is one.
    agents: Option<RequestContext>,
    agents_folder: String,
    /// How many pixels a dot of a page has.
    scale: f64,
    display: Display,
    inputs: SyncSender<Input>,
    downloads: Arc<Path>,
    requests: Arc<Requests>,
    keyboard: Arc<Mutex<Option<PageId>>>,
    lent: Arc<Mutex<HashSet<PageId>>>,
    events: File,
    browsers: Browsers,
    questions: HashMap<QuestionId, (Place, Reply)>,
    /// How many questions there were.
    asked: u32,
    /// What is done for agents. Each holds on to its page.
    acts: Vec<Acting>,
    /// The downloads that aren't over, with their files.
    running: HashMap<DownloadId, (PathBuf, Option<DownloadItemCallback>)>,
}

impl Engine {
    /// Serves the app until it is gone.
    fn run(&mut self, inbox: &Receiver<Input>) {
        for input in inbox {
            if let Err(error) = self.take_in(input) {
                eprintln!("knui-web: stops: {error:#}");
                break;
            }
        }
    }

    fn page(&self, page: PageId) -> Option<&Browser> {
        self.browsers.get(&Place::Page(page))?.as_ref()
    }

    /// An error means that the engine can't go on.
    fn obey(&mut self, command: Command) -> anyhow::Result<()> {
        match command {
            Command::Open {
                page,
                parent,
                url,
                profile,
            } => {
                let place = Place::Page(page);
                let outlet = Outlet {
                    place,
                    profile,
                    inputs: self.inputs.clone(),
                    downloads: Arc::clone(&self.downloads),
                    requests: Arc::clone(&self.requests),
                    keyboard: Arc::clone(&self.keyboard),
                    lent: Arc::clone(&self.lent),
                };
                let context = match profile {
                    Profile::User => &mut self.context,
                    Profile::Agents => {
                        let context = match self.agents.take() {
                            Some(context) => context,
                            None => {
                                // Chromium says nothing if it can't use the folder, and forgets all at the end. It
                                // can't if there are links on the way to one that it has yet to make.
                                fs::create_dir_all(&self.agents_folder)
                                    .context("could not make the profile for agents")?;
                                let requests = Arc::clone(&self.requests);
                                handlers::agents_profile(&self.agents_folder, requests)
                                    .context("Chromium has no profile for agents")?
                            }
                        };
                        self.agents.insert(context)
                    }
                };
                // The app also resizes the page, but that can come after Chromium scrolled to a field in it.
                let (width, height) = self.display.size(parent.0).unwrap_or_else(|error| {
                    eprintln!("knui-web: a page opens with the wrong size: {error}");
                    (1, 1)
                });
                let points = |pixels: u16| (f64::from(pixels) / self.scale).ceil() as i32;
                let size = (points(width), points(height));
                ensure!(
                    handlers::open(parent, size, &url, outlet, context),
                    "Chromium opens no more pages"
                );
                self.browsers.insert(place, None);
            }
            Command::Show(page) => self.set_hidden(page, false),
            Command::Hide(page) => self.set_hidden(page, true),
            Command::Keyboard(page) => {
                *self.keyboard.lock().unwrap_or_else(PoisonError::into_inner) = page;
                // It may have got the keyboard from the app just before it could take it.
                if let Some(page) = page.and_then(|page| self.page(page))
                    && self.display.has_keyboard(page.window)?
                {
                    page.host.set_focus(1);
                }
            }
            Command::Focus(page) => {
                if let Some(page) = self.page(page) {
                    page.host.set_focus(1);
                }
            }
            Command::Load { page, url } => self.leave(page, Way::To(url))?,
            Command::Back(page) => self.leave(page, Way::Back)?,
            Command::Forward(page) => self.leave(page, Way::Forward)?,
            Command::Reload(page) => self.leave(page, Way::Again)?,
            Command::Stop(page) => {
                if let Some(Some(stopped)) = self.browsers.get_mut(&Place::Page(page)) {
                    stopped.leaves = None;
                    if let Some(browser) = stopped.host.browser() {
                        browser.stop_load();
                    }
                }
            }
            Command::Scheme { page, scheme } => {
                if let Some(tools) = self.tools(page) {
                    scheme::choose(tools, scheme);
                }
            }
            Command::Close(page) => {
                self.stop_acts(page);
                if let Some(Some(closing)) = self.browsers.get_mut(&Place::Page(page)) {
                    closing.leaves = None;
                    closing.host.close_browser(1);
                    self.after_leave_time(Input::Overdue(page));
                }
            }
            Command::Answer { question, answer } => {
                if let Some((_, reply)) = self.questions.remove(&question) {
                    reply.give(answer);
                }
            }
            Command::CancelDownload(id) => {
                if let Some((_, Some(download))) = self.running.get(&id) {
                    download.cancel();
                }
            }
            Command::Lend { page, lent } => {
                if lent && self.page(page).is_some() {
                    self.lent().insert(page);
                } else {
                    self.lent().remove(&page);
                    self.stop_acts(page);
                }
            }
            Command::Act { page, site, act } => match self.page(page) {
                Some(Browser {
                    host,
                    tools: Some(tools),
                    ..
                }) => {
                    let (host, tools) = (host.clone(), Arc::clone(tools));
                    let inputs = self.inputs.clone();
                    let kind = Kind::of(&act);
                    let stopped = Arc::new(AtomicBool::new(false));
                    let is_stopped = Arc::clone(&stopped);
                    let thread = thread::spawn(move || {
                        let did = agent::act(&host, &tools, &site, act, &is_stopped);
                        // It fails only while the engine stops, and then the app hears of that.
                        let _ = inputs.send(Input::Event(Event::Did { page, did }));
                    });
                    self.acts.push(Acting {
                        page,
                        kind,
                        stopped,
                        thread,
                    });
                    self.show_or_hide(page);
                }
                _ => self.tell(&Event::Did {
                    page,
                    did: Err(Failure::NoAnswer),
                })?,
            },
        }
        Ok(())
    }

    fn is_acting(&self, page: PageId, kind: Kind) -> bool {
        self.acts
            .iter()
            .any(|act| act.page == page && act.kind == kind)
    }

    fn stop_acts(&self, page: PageId) {
        for act in self.acts.iter().filter(|act| act.page == page) {
            act.stopped.store(true, Relaxed);
        }
    }

    fn lent(&self) -> MutexGuard<'_, HashSet<PageId>> {
        self.lent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tools(&self, page: PageId) -> Option<&DevTools> {
        self.page(page)?.tools.as_deref()
    }

    fn leave(&mut self, page: PageId, way: Way) -> anyhow::Result<()> {
        let place = Place::Page(page);
        // One that waits for an answer can't respond.
        self.withdraw(place, |reply| matches!(reply, Reply::Dialog(_)))?;
        let Some(Some(leaving)) = self.browsers.get_mut(&place) else {
            return Ok(());
        };
        if let Some(leave) = &mut leaving.leaves {
            leave.ways.push(way);
            return Ok(());
        }
        leaving.leaves = Some(Leave {
            since: Instant::now(),
            ways: vec![way],
        });
        let frame = leaving
            .host
            .browser()
            .and_then(|browser| browser.main_frame());
        match frame {
            Some(frame) if !leaving.crashed => {
                handlers::ask(&frame);
                self.after_leave_time(Input::Unresponsive(page));
            }
            _ => self.go(place),
        }
        Ok(())
    }

    /// Lets a page go elsewhere, if it is to.
    fn go(&mut self, place: Place) {
        let Some(Some(leaving)) = self.browsers.get_mut(&place) else {
            return;
        };
        let (Some(leave), Some(browser)) = (leaving.leaves.take(), leaving.host.browser()) else {
            return;
        };
        for way in leave.ways {
            match way {
                Way::To(url) => {
                    if let Some(frame) = browser.main_frame() {
                        frame.load_url(Some(&url.as_str().into()));
                    }
                }
                Way::Back => browser.go_back(),
                Way::Forward => browser.go_forward(),
                Way::Again => browser.reload(),
            }
        }
    }

    fn after_leave_time(&self, input: Input) {
        let inputs = self.inputs.clone();
        thread::spawn(move || {
            thread::sleep(LEAVE_PAGE);
            // It fails only while the engine stops, and then all pages close.
            let _ = inputs.send(input);
        });
    }

    /// An error means that the engine can't go on, or that the app is gone.
    fn take_in(&mut self, input: Input) -> anyhow::Result<()> {
        match input {
            Input::Command(command) => self.obey(command)?,
            Input::Created {
                place,
                host,
                window,
                scale,
            } => {
                let content = self.display.watch(window).unwrap_or_else(|error| {
                    eprintln!("knui-web: {place:?} may miss steps of the wheel: {error}");
                    window
                });
                let around = match place {
                    Place::Page(_) => self.display.around(window).map(Some),
                    Place::Popup { .. } => Ok(None),
                };
                let around = around.unwrap_or_else(|error| {
                    eprintln!("knui-web: {place:?} may lose the keyboard as it closes: {error}");
                    None
                });
                let tools = match place {
                    Place::Page(_) => Some(Arc::new(DevTools::new(host.clone()))),
                    Place::Popup { .. } => None,
                };
                let browser = Browser {
                    host,
                    window,
                    content,
                    around,
                    scale,
                    tools,
                    leaves: None,
                    hidden: false,
                    crashed: false,
                };
                match place {
                    Place::Page(page) => self.tell(&Event::Opened(page))?,
                    Place::Popup { page, .. } => match self.page(page) {
                        Some(page) => {
                            if let Err(error) = self.display.centre(window, page.window) {
                                eprintln!("knui-web: could not move a window: {error}");
                            }
                        }
                        None => browser.host.close_browser(1),
                    },
                }
                self.browsers.insert(place, Some(browser));
            }
            Input::Closed(place) => {
                if let Some(Some(closed)) = self.browsers.remove(&place)
                    && let Some(around) = closed.around
                    && let Err(error) = self
                        .display
                        .take_back(around, [closed.window, closed.content])
                {
                    eprintln!("knui-web: nothing may have the keyboard now: {error}");
                }
                self.withdraw(place, |_| true)?;
                if let Place::Page(page) = place {
                    self.lent().remove(&page);
                    self.stop_acts(page);
                    // Nobody would see what they ask.
                    for (popup, browser) in &self.browsers {
                        if popup.page() == page
                            && let Some(browser) = browser
                        {
                            browser.host.close_browser(1);
                        }
                    }
                    self.tell(&Event::Closed(page))?;
                }
            }
            Input::Overdue(page) => {
                if let Some(tools) = self.tools(page) {
                    tools.end_script();
                }
            }
            Input::Responds(place) => self.go(place),
            Input::Unresponsive(page) => {
                if let Some(leaving) = self.page(page)
                    && let Some(leave) = &leaving.leaves
                    && leave.since.elapsed() >= LEAVE_PAGE
                {
                    if let Some(tools) = &leaving.tools {
                        tools.end_script();
                    }
                    self.go(Place::Page(page));
                }
            }
            Input::Crashed(place) => {
                self.withdraw(place, |_| true)?;
                if let Some(Some(browser)) = self.browsers.get_mut(&place) {
                    browser.crashed = true;
                }
                self.go(place);
                match place {
                    Place::Page(page) => self.tell(&Event::Crashed(page))?,
                    Place::Popup { .. } => {
                        if let Some(Some(popup)) = self.browsers.get(&place) {
                            popup.host.close_browser(1);
                        }
                    }
                }
            }
            Input::NewDocument(place) => {
                if let Some(Some(browser)) = self.browsers.get_mut(&place) {
                    browser.crashed = false;
                }
                // The one that was asked is gone.
                self.go(place);
                self.withdraw(place, |_| true)?;
                if let Place::Page(page) = place
                    && let Some(tools) = self.tools(page)
                {
                    let inputs = self.inputs.clone();
                    scheme::ask(tools, move |scheme| {
                        // It fails only while the engine stops, and then nobody needs the message.
                        let _ = inputs.send(Input::Event(Event::Scheme { page, scheme }));
                    });
                }
            }
            Input::DialogsGone(place) => {
                self.withdraw(place, |reply| matches!(reply, Reply::Dialog(_)))?;
            }
            Input::PromptGone { place, prompt } => {
                self.withdraw(
                    place,
                    |reply| matches!(reply, Reply::Permission { prompt: asked, .. } if *asked == prompt),
                )?;
            }
            Input::Name { place, name } => {
                if let Some(Some(popup)) = self.browsers.get(&place)
                    && let Err(error) = self.display.name(popup.window, &name)
                {
                    eprintln!("knui-web: could not name a window: {error}");
                }
            }
            Input::Asks {
                place,
                site,
                question,
                reply,
            } => {
                if matches!(reply, Reply::Dialog(_)) {
                    // The app tells the agent of the dialog, so nothing may be done once that is answered.
                    self.stop_acts(place.page());
                }
                let id = self.keep(place, reply);
                self.tell(&Event::Asks {
                    page: place.page(),
                    id,
                    site,
                    question,
                })?;
            }
            Input::AsksFiles {
                place,
                site,
                pick,
                kinds,
                callback,
            } => {
                let id = self.keep(place, Reply::Files(callback));
                self.tell(&Event::AsksFiles {
                    page: place.page(),
                    id,
                    site,
                    pick,
                    kinds,
                })?;
            }
            Input::AsksMenu {
                place,
                at,
                lines,
                callback,
            } => {
                let reply = Reply::Menu(callback);
                match self.in_app(place, at) {
                    Ok(at) => {
                        let id = self.keep(place, reply);
                        self.tell(&Event::AsksMenu { id, at, lines })?;
                    }
                    Err(error) => {
                        eprintln!("knui-web: {place:?} gets no menu: {error}");
                        reply.give(Answer::No);
                    }
                }
            }
            Input::Saves { id, path } => {
                self.running.insert(id, (path, None));
            }
            Input::Download {
                page,
                id,
                progress,
                callback,
            } => {
                // One without a file hasn't started, or is over.
                let Some((path, cancel)) = self.running.get_mut(&id) else {
                    return Ok(());
                };
                let name = path.file_name().unwrap_or_default().display().to_string();
                if progress == Progress::Failed {
                    // Chromium would keep one that broke off, to go on with it later.
                    callback.cancel();
                    downloads::free(path);
                }
                *cancel = Some(callback);
                if !matches!(progress, Progress::Running { .. }) {
                    self.running.remove(&id);
                }
                self.tell(&Event::Download {
                    page,
                    id,
                    name,
                    progress,
                })?;
            }
            Input::Event(Event::NewPage { beside, .. }) if self.is_acting(beside, Kind::Uses) => {
                // By an agent, though the user may have pressed something there just before.
            }
            Input::Event(event) => {
                if let Event::Did { page, .. } = event {
                    self.acts.retain(|act| act.page != page);
                    self.show_or_hide(page);
                }
                self.tell(&event)?;
            }
            Input::Entered(window) => {
                // CEF would pass it on to the window inside only after 100 ms.
                let mut browsers = self.browsers.values().flatten();
                if let Some(browser) = browsers.find(|browser| browser.window == window) {
                    browser.host.set_focus(1);
                }
            }
            Input::Pressed(window) => {
                let is_it = |browser: &Browser| browser.content == window;
                let pressed = self
                    .browsers
                    .iter()
                    .find_map(|(place, browser)| match place {
                        Place::Page(page) if browser.as_ref().is_some_and(is_it) => Some(*page),
                        _ => None,
                    });
                if let Some(page) = pressed {
                    self.tell(&Event::Pressed(page))?;
                }
            }
            Input::Wheel(step) => {
                let mut browsers = self.browsers.values().flatten();
                if let Some(browser) = browsers.find(|browser| browser.content == step.window) {
                    turn_wheel(browser, &step);
                }
            }
            Input::Quit => bail!("the app is gone"),
        }
        Ok(())
    }

    fn tell(&mut self, event: &Event) -> anyhow::Result<()> {
        knui_wire::send(&mut self.events, event).context("the app is gone")
    }

    /// Where a point of a place is in the app's window, both in points.
    fn in_app(&self, place: Place, (x, y): (i32, i32)) -> anyhow::Result<(i32, i32)> {
        let browser = self.browsers.get(&place).and_then(Option::as_ref);
        let browser = browser.context("it is closed")?;
        let page = self.page(place.page()).context("its page is closed")?;
        let around = page.around.context("its page is in no window")?;
        let corner = self.display.corner(browser.window, around)?;
        let points = |pixels: i16| (f32::from(pixels) / browser.scale).round() as i32;
        Ok((points(corner.0) + x, points(corner.1) + y))
    }

    /// Keeps the way to answer a question until the app does.
    fn keep(&mut self, place: Place, reply: Reply) -> QuestionId {
        let id = QuestionId(self.asked);
        self.asked += 1;
        self.questions.insert(id, (place, reply));
        id
    }

    /// Ends these questions of a place without an answer.
    fn withdraw(&mut self, place: Place, which: impl Fn(&Reply) -> bool) -> anyhow::Result<()> {
        let page = place.page();
        let gone =
            |_: &QuestionId, (asker, reply): &mut (Place, Reply)| *asker == place && which(reply);
        for (question, (_, reply)) in self.questions.extract_if(gone) {
            reply.give(Answer::No);
            knui_wire::send(&mut self.events, &Event::Withdrawn { page, question })?;
        }
        Ok(())
    }

    fn set_hidden(&mut self, page: PageId, hidden: bool) {
        if let Some(Some(browser)) = self.browsers.get_mut(&Place::Page(page)) {
            browser.hidden = hidden;
        }
        self.show_or_hide(page);
    }

    /// Tells Chromium whether a page is in sight. A hidden one isn't painted, so for its picture it counts
    /// as shown, though it stays behind what covers it.
    fn show_or_hide(&self, page: PageId) {
        let is_looked_at = self.is_acting(page, Kind::Looks);
        if let Some(browser) = self.page(page)
            && let Err(error) = self
                .display
                .set_hidden(browser.window, browser.hidden && !is_looked_at)
        {
            eprintln!("knui-web: could not show or hide a page: {error}");
        }
    }

    /// Closes the pages, so that sites can save what they hold. Chromium wants back all that it gave
    /// before it shuts down.
    fn close(self, inbox: &Receiver<Input>) {
        let acts = self.acts;
        for act in &acts {
            act.stopped.store(true, Relaxed);
        }
        for (_, reply) in self.questions.into_values() {
            reply.give(Answer::No);
        }
        let mut browsers = self.browsers;
        for browser in browsers.values().flatten() {
            browser.host.close_browser(1);
        }
        let mut unfinished: Vec<PathBuf> =
            self.running.into_values().map(|(path, _)| path).collect();
        let deadline = Instant::now() + CLOSE_PAGES;
        let is_done = |browsers: &Browsers| {
            browsers.is_empty() && acts.iter().all(|act| act.thread.is_finished())
        };
        while !is_done(&browsers) && Instant::now() < deadline {
            match inbox.recv_timeout(CLOSE_GONE) {
                Ok(Input::Created { host, .. }) => host.close_browser(1),
                Ok(Input::Closed(place)) => {
                    browsers.remove(&place);
                }
                Ok(Input::Saves { path, .. }) => unfinished.push(path),
                Ok(_) => {}
                Err(_) => {
                    for browser in browsers.values().flatten() {
                        // Without it the time runs out.
                        let _ = self.display.close_gone(browser.window);
                    }
                }
            }
        }
        for path in unfinished {
            downloads::free(&path);
        }
    }
}

fn turn_wheel(browser: &Browser, step: &WheelStep) {
    let event = MouseEvent {
        x: (step.x as f32 / browser.scale) as i32,
        y: (step.y as f32 / browser.scale) as i32,
        modifiers: step.modifiers,
    };
    browser
        .host
        .send_mouse_wheel_event(Some(&event), step.dx, step.dy);
}
