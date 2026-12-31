//! What CEF calls, on its own threads. Each handler only passes on what it was told.

use std::collections::HashSet;
use std::ffi::c_int;
use std::path::Path;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex, PoisonError};

use cef::wrapper::byte_read_handler::{ByteReadHandler, ByteStream};
use cef::wrapper::stream_resource_handler::StreamResourceHandler;
use cef::*;
use knui_wire::{Event, Key, Keys, PageId, ParentWindow, Profile, Shortcut};

use crate::Input;
use crate::adblock::{Harmless, Hiding, Requests, Verdict};
use crate::downloads::PageDownloads;
use crate::questions::{PageDialogs, PageFiles, PageMenus, PagePermissions};

/// Chromium features that crash in CEF's Linux build: without the first, a page's WebAssembly reading
/// out of bounds ends its process, and the second can end the network process.
const BROKEN_FEATURES: &str = "WebAssemblyTrapHandler,ConnectionAllowlists";

/// `ready` hears when pages can be opened.
/// `scale` is how many pixels a dot of a page has.
pub(crate) fn app(scale: f64, ready: SyncSender<()>) -> App {
    EngineApp::new(scale, Startup::new(ready))
}

/// For the processes of pages.
pub(crate) fn pages(hiding: Hiding) -> App {
    PagesApp::new(PageStart::new(Arc::new(hiding)))
}

/// The size of a window that a page opens without saying one, in points.
const POPUP: (c_int, c_int) = (800, 600);

/// A page, or a window that a page opened. Each has a browser of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Place {
    Page(PageId),
    /// Its opener's browser and its number there tell it from others.
    Popup {
        page: PageId,
        opener: c_int,
        number: c_int,
    },
}

impl Place {
    /// The page that it belongs to.
    pub(crate) fn page(self) -> PageId {
        match self {
            Self::Page(page) | Self::Popup { page, .. } => page,
        }
    }
}

/// Where the handlers of a place send what CEF tells them.
#[derive(Clone)]
pub(crate) struct Outlet {
    pub(crate) place: Place,
    pub(crate) profile: Profile,
    pub(crate) inputs: SyncSender<Input>,
    /// Where files are saved.
    pub(crate) downloads: Arc<Path>,
    /// Tells ads from the rest.
    pub(crate) requests: Arc<Requests>,
    /// The page that may take the keyboard. CEF asks on its own thread, and needs the answer at once.
    pub(crate) keyboard: Arc<Mutex<Option<PageId>>>,
    /// The pages of the user that agents may use.
    pub(crate) lent: Arc<Mutex<HashSet<PageId>>>,
}

impl Outlet {
    pub(crate) fn send(&self, input: Input) {
        // It fails only while the engine stops, and then nobody needs the message.
        let _ = self.inputs.send(input);
    }

    pub(crate) fn event(&self, event: Event) {
        self.send(Input::Event(event));
    }

    /// Whether agents may use it. Then it saves no files, and opens no windows and no dialogs for files.
    pub(crate) fn is_for_agents(&self) -> bool {
        let lent = || self.lent.lock().unwrap_or_else(PoisonError::into_inner);
        self.profile == Profile::Agents || lent().contains(&self.place.page())
    }

    /// What CEF calls for this place.
    fn client(self) -> Client {
        let (display, focus, keyboard) = match self.place {
            Place::Page(_) => (
                PageDisplay::new(self.clone()),
                Some(PageFocus::new(self.clone())),
                Some(PageKeyboard::new(self.clone())),
            ),
            // A window of its own: the system gives it the keyboard, and the app's keys don't count.
            Place::Popup { .. } => (PopupDisplay::new(self.clone()), None, None),
        };
        PageClient::new(
            Handlers {
                life: PageLife::new(self.clone()),
                display,
                focus,
                keyboard,
                requests: PageRequests::new(self.clone()),
                loads: PageLoads::new(self.clone()),
                downloads: PageDownloads::new(self.clone()),
                permissions: PagePermissions::new(self.clone()),
                dialogs: PageDialogs::new(self.clone()),
                files: PageFiles::new(self.clone()),
                menus: PageMenus::new(self.clone()),
            },
            self,
        )
    }
}

/// The user's profile, without what `requests` blocks.
pub(crate) fn profile(requests: Arc<Requests>) -> Option<RequestContext> {
    request_context_cef_create_context_shared(
        request_context_get_global_context().as_mut(),
        Some(&mut ProfileRequests::new(requests)),
    )
}

/// The profile of the pages for agents, which it keeps in `folder`.
pub(crate) fn agents_profile(folder: &str, requests: Arc<Requests>) -> Option<RequestContext> {
    let settings = RequestContextSettings {
        cache_path: folder.into(),
        persist_session_cookies: 1,
        ..RequestContextSettings::default()
    };
    request_context_create_context(Some(&settings), Some(&mut ProfileRequests::new(requests)))
}

/// Asks a page whether it responds, which [`Input::Responds`] then reports. The developer tools can't tell, as they
/// hold back what they are asked while the next address is awaited.
pub(crate) fn ask(page: &Frame) {
    page.send_process_message(
        ProcessId::RENDERER,
        process_message_create(Some(&"responds".into())).as_mut(),
    );
}

/// Starts opening a page, which [`Input::Created`] then reports. The page is laid out at once for its size,
/// which is in points.
pub(crate) fn open(
    parent: ParentWindow,
    (width, height): (i32, i32),
    url: &str,
    outlet: Outlet,
    profile: &mut RequestContext,
) -> bool {
    let bounds = Rect {
        x: 0,
        y: 0,
        width,
        height,
    };
    let window = WindowInfo {
        runtime_style: RuntimeStyle::ALLOY,
        ..WindowInfo::default().set_as_child(parent.0.into(), &bounds)
    };
    let settings = BrowserSettings::default();
    browser_host_create_browser(
        Some(&window),
        Some(&mut outlet.client()),
        Some(&url.into()),
        Some(&settings),
        None,
        Some(profile),
    ) == 1
}

/// How many pixels a point of a page has. Only on the thread that CEF calls its handlers on.
fn scale() -> f32 {
    cef::display_get_primary().map_or(1.0, |display| display.device_scale_factor())
}

/// The site of an address, as a user can safely read it.
pub(crate) fn site(address: Option<&CefString>) -> String {
    CefString::from(&format_url_for_security_display(address)).to_string()
}

/// The address that a browser shows.
fn address_of(browser: Option<&mut Browser>) -> String {
    let frame = browser.and_then(|browser| browser.main_frame());
    frame
        .map(|frame| CefString::from(&frame.url()).to_string())
        .unwrap_or_default()
}

/// The site that a browser shows.
pub(crate) fn site_of(browser: Option<&mut Browser>) -> String {
    let frame = browser.and_then(|browser| browser.main_frame());
    let address = frame.map(|frame| CefString::from(&frame.url()));
    site(address.as_ref())
}

/// The shortcut that a key press in a page means.
fn shortcut(event: &KeyEvent) -> Option<Shortcut> {
    if event.type_ != KeyEventType::RAWKEYDOWN {
        return None;
    }
    let held = |flag: sys::cef_event_flags_t| event.modifiers & flag.0 != 0;
    // Windows' key codes, on every system.
    let key = match u8::try_from(event.windows_key_code).ok()? {
        0x21 => Key::PageUp,
        0x22 => Key::PageDown,
        code if code.is_ascii_uppercase() || code.is_ascii_digit() => Key::Char(code.into()),
        _ => return None,
    };
    Shortcut::from_keys(Keys {
        ctrl: held(sys::cef_event_flags_t::EVENTFLAG_CONTROL_DOWN),
        shift: held(sys::cef_event_flags_t::EVENTFLAG_SHIFT_DOWN),
        alt: held(sys::cef_event_flags_t::EVENTFLAG_ALT_DOWN),
        key,
    })
}

wrap_app! {
    struct EngineApp { scale: f64, startup: BrowserProcessHandler }

    impl App {
        fn on_before_command_line_processing(&self, _process: Option<&CefString>, command_line: Option<&mut CommandLine>) {
            let Some(line) = command_line else { return };
            for switch in ["no-startup-window", "disable-component-update", "disable-background-networking", "disable-sync"] {
                line.append_switch(Some(&switch.into()));
            }
            let disabled = CefString::from(&line.switch_value(Some(&"disable-features".into()))).to_string();
            let disabled = if disabled.is_empty() { BROKEN_FEATURES.to_owned() } else { format!("{disabled},{BROKEN_FEATURES}") };
            for (switch, value) in [
                // The app's windows are X11 windows.
                ("ozone-platform", "x11"),
                // A locked or missing keyring would hold up the start. The profile folder is private instead.
                ("password-store", "basic"),
                ("disable-features", &disabled),
                ("force-device-scale-factor", &self.scale.to_string()),
            ] {
                line.append_switch_with_value(Some(&switch.into()), Some(&value.into()));
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(self.startup.clone())
        }
    }
}

wrap_browser_process_handler! {
    struct Startup { ready: SyncSender<()> }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            let _ = self.ready.send(());
        }
    }
}

#[derive(Clone)]
struct Handlers {
    life: LifeSpanHandler,
    display: DisplayHandler,
    focus: Option<FocusHandler>,
    keyboard: Option<KeyboardHandler>,
    requests: RequestHandler,
    loads: LoadHandler,
    downloads: DownloadHandler,
    permissions: PermissionHandler,
    dialogs: JsdialogHandler,
    files: DialogHandler,
    menus: ContextMenuHandler,
}

wrap_client! {
    struct PageClient { handlers: Handlers, outlet: Outlet }

    impl Client {
        /// The echo to [`ask`].
        fn on_process_message_received(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _source: ProcessId,
            _message: Option<&mut ProcessMessage>,
        ) -> c_int {
            self.outlet.send(Input::Responds(self.outlet.place));
            1
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.handlers.life.clone())
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.handlers.display.clone())
        }

        fn focus_handler(&self) -> Option<FocusHandler> {
            self.handlers.focus.clone()
        }

        fn keyboard_handler(&self) -> Option<KeyboardHandler> {
            self.handlers.keyboard.clone()
        }

        fn request_handler(&self) -> Option<RequestHandler> {
            Some(self.handlers.requests.clone())
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            Some(self.handlers.loads.clone())
        }

        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(self.handlers.downloads.clone())
        }

        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(self.handlers.menus.clone())
        }

        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(self.handlers.permissions.clone())
        }

        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            Some(self.handlers.dialogs.clone())
        }

        fn dialog_handler(&self) -> Option<DialogHandler> {
            Some(self.handlers.files.clone())
        }
    }
}

wrap_life_span_handler! {
    struct PageLife { outlet: Outlet }

    impl LifeSpanHandler {
        fn on_before_popup(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            number: c_int,
            url: Option<&CefString>,
            _name: Option<&CefString>,
            disposition: WindowOpenDisposition,
            gesture: c_int,
            _features: Option<&PopupFeatures>,
            window: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra: Option<&mut Option<DictionaryValue>>,
            _no_script: Option<&mut c_int>,
        ) -> c_int {
            const BLOCK: c_int = 1;
            let (Some(browser), Some(client)) = (browser, client) else { return BLOCK };
            if gesture == 0 {
                return BLOCK;
            }
            let address = url.map(CefString::to_string).unwrap_or_default();
            let from = address_of(Some(&mut *browser));
            let requests = &self.outlet.requests;
            if !requests.allows(&from) && requests.judge(&address, &from, "popup", "GET") != Verdict::Load {
                return BLOCK;
            }
            let page = self.outlet.place.page();
            if disposition != WindowOpenDisposition::NEW_POPUP {
                if let Some(url) = url {
                    self.outlet.event(Event::NewPage { beside: page, url: url.to_string() });
                }
                return BLOCK;
            }
            if self.outlet.is_for_agents() {
                return BLOCK;
            }
            let place = Place::Popup { page, opener: browser.identifier(), number };
            *client = Some(Outlet { place, ..self.outlet.clone() }.client());
            if let Some(window) = window {
                // The page says it in points, and CEF would take them for pixels.
                let scale = scale();
                let pixels = |points: c_int, usual| {
                    let points = if points > 0 { points } else { usual };
                    (points as f32 * scale).round() as c_int
                };
                let Rect { width, height, .. } = window.bounds;
                window.bounds.width = pixels(width, POPUP.0);
                window.bounds.height = pixels(height, POPUP.1);
            }
            0
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser && let Some(host) = browser.host() {
                // An X11 window number has 32 bits, though CEF has it in 64.
                let window = host.window_handle() as u32;
                self.outlet.send(Input::Created { place: self.outlet.place, host, window, scale: scale() });
            }
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.outlet.send(Input::Closed(self.outlet.place));
        }
    }
}

wrap_display_handler! {
    struct PageDisplay { outlet: Outlet }

    impl DisplayHandler {
        fn on_address_change(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            if let Some(url) = url && frame.is_some_and(|frame| frame.is_main() == 1) {
                self.outlet.event(Event::Url { page: self.outlet.place.page(), url: url.to_string() });
            }
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let Some(title) = title {
                self.outlet.event(Event::Title { page: self.outlet.place.page(), title: title.to_string() });
            }
        }
    }
}

// The window of a popup has no address bar, so its title starts with the site.
wrap_display_handler! {
    struct PopupDisplay { outlet: Outlet }

    impl DisplayHandler {
        fn on_address_change(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            if frame.is_some_and(|frame| frame.is_main() == 1) {
                self.outlet.send(Input::Name { place: self.outlet.place, name: site(url) });
            }
        }

        fn on_title_change(&self, browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let Some(title) = title {
                let name = format!("{} – {title}", site_of(browser));
                self.outlet.send(Input::Name { place: self.outlet.place, name });
            }
        }
    }
}

wrap_focus_handler! {
    struct PageFocus { outlet: Outlet }

    impl FocusHandler {
        /// Chromium wants the keyboard after each load, and also 100 ms after a key that went past the
        /// page. Returns 1 to refuse.
        fn on_set_focus(&self, _browser: Option<&mut Browser>, source: FocusSource) -> c_int {
            let keyboard = self.outlet.keyboard.lock().unwrap_or_else(PoisonError::into_inner);
            let loads = source == sys::cef_focus_source_t::FOCUS_SOURCE_NAVIGATION.into();
            c_int::from(loads || *keyboard != Some(self.outlet.place.page()))
        }

        fn on_got_focus(&self, _browser: Option<&mut Browser>) {
            self.outlet.event(Event::Focused(self.outlet.place.page()));
        }

        fn on_take_focus(&self, _browser: Option<&mut Browser>, next: c_int) {
            self.outlet.event(Event::TabbedOut { page: self.outlet.place.page(), backward: next == 0 });
        }
    }
}

wrap_keyboard_handler! {
    struct PageKeyboard { outlet: Outlet }

    impl KeyboardHandler {
        fn on_pre_key_event(
            &self,
            _browser: Option<&mut Browser>,
            event: Option<&KeyEvent>,
            _os_event: Option<&mut sys::XEvent>,
            _is_shortcut: Option<&mut c_int>,
        ) -> c_int {
            let Some(shortcut) = event.and_then(shortcut) else { return 0 };
            let held = event.is_some_and(|event| event.modifiers & sys::cef_event_flags_t::EVENTFLAG_IS_REPEAT.0 != 0);
            if shortcut.repeats() || !held {
                self.outlet.event(Event::Shortcut(shortcut));
            }
            1
        }
    }
}

wrap_load_handler! {
    struct PageLoads { outlet: Outlet }

    impl LoadHandler {
        fn on_loading_state_change(&self, _browser: Option<&mut Browser>, loading: c_int, back: c_int, forward: c_int) {
            if let Place::Page(page) = self.outlet.place {
                self.outlet.event(Event::Loading {
                    page,
                    loading: loading == 1,
                    can_go_back: back == 1,
                    can_go_forward: forward == 1,
                });
            }
        }

        fn on_load_start(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _transition: TransitionType) {
            if frame.is_some_and(|frame| frame.is_main() == 1) {
                self.outlet.send(Input::NewDocument(self.outlet.place));
            }
        }

        /// Chromium shows why. It doesn't count the address as the page's, but the user went there.
        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            code: Errorcode,
            _text: Option<&CefString>,
            url: Option<&CefString>,
        ) {
            // Aborted: stopped, replaced by another load, or a download after all.
            if code == sys::cef_errorcode_t::ERR_ABORTED.into() || frame.is_none_or(|frame| frame.is_main() == 0) {
                return;
            }
            let place = self.outlet.place;
            self.outlet.send(Input::NewDocument(place));
            match place {
                Place::Page(page) => {
                    let url = url.map(CefString::to_string).unwrap_or_default();
                    self.outlet.event(Event::Url { page, url });
                }
                Place::Popup { .. } => self.outlet.send(Input::Name { place, name: site(url) }),
            }
        }
    }
}

wrap_request_handler! {
    struct PageRequests { outlet: Outlet }

    impl RequestHandler {
        /// A click with Ctrl or the middle button.
        fn on_open_urlfrom_tab(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            url: Option<&CefString>,
            disposition: WindowOpenDisposition,
            gesture: c_int,
        ) -> c_int {
            if disposition == WindowOpenDisposition::CURRENT_TAB {
                return 0;
            }
            if let Some(url) = url && gesture == 1 {
                self.outlet.event(Event::NewPage { beside: self.outlet.place.page(), url: url.to_string() });
            }
            1
        }

        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            _status: TerminationStatus,
            _code: c_int,
            _reason: Option<&CefString>,
        ) {
            self.outlet.send(Input::Crashed(self.outlet.place));
        }
    }
}

// Pages ask here, and so do their service workers, which belong to no page.
wrap_request_context_handler! {
    struct ProfileRequests { requests: Arc<Requests> }

    impl RequestContextHandler {
        fn resource_request_handler(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _is_navigation: c_int,
            _is_download: c_int,
            initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut c_int>,
        ) -> Option<ResourceRequestHandler> {
            let shown = address_of(browser);
            let from = initiator.map(CefString::to_string).unwrap_or_default();
            // A sandboxed frame has no address that says whose it is.
            let from = if from.starts_with("http") { from } else { shown.clone() };
            // The browser may still have the address of the page before.
            let is_page = frame.is_none_or(|frame| frame.is_main() == 1);
            if self.requests.allows(if is_page { &from } else { &shown }) {
                return None;
            }
            let request = request?;
            let url = CefString::from(&request.url()).to_string();
            let method = CefString::from(&request.method()).to_string();
            match self.requests.judge(&url, &from, kind(request.resource_type())?, &method) {
                Verdict::Load => None,
                Verdict::Block => Some(BlockedRequest::new(None)),
                Verdict::Replace(harmless) => Some(BlockedRequest::new(Some(harmless))),
            }
        }
    }
}

// A request that is answered here, or not at all.
wrap_resource_request_handler! {
    struct BlockedRequest { harmless: Option<Harmless> }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            if self.harmless.is_some() { ReturnValue::CONTINUE } else { ReturnValue::CANCEL }
        }

        fn resource_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let Harmless { mime, content } = self.harmless.clone()?;
            let content = Arc::new(Mutex::new(ByteStream::new(content)));
            let content = stream_reader_create_for_handler(Some(&mut ByteReadHandler::new(content)));
            let mut headers = CefStringMultimap::new();
            // Else a page that asks for it with CORS doesn't get it.
            headers.append("Access-Control-Allow-Origin", "*");
            Some(StreamResourceHandler::new(200, "OK".into(), mime, Some(headers), content))
        }
    }
}

/// What filter lists call a kind of request. None for a page: the user wants to go there.
fn kind(kind: ResourceType) -> Option<&'static str> {
    Some(match kind {
        ResourceType::MAIN_FRAME | ResourceType::NAVIGATION_PRELOAD_MAIN_FRAME => return None,
        ResourceType::SUB_FRAME | ResourceType::NAVIGATION_PRELOAD_SUB_FRAME => "subdocument",
        ResourceType::STYLESHEET => "stylesheet",
        ResourceType::SCRIPT
        | ResourceType::WORKER
        | ResourceType::SHARED_WORKER
        | ResourceType::SERVICE_WORKER => "script",
        ResourceType::IMAGE | ResourceType::FAVICON => "image",
        ResourceType::FONT_RESOURCE => "font",
        ResourceType::OBJECT => "object",
        ResourceType::MEDIA => "media",
        ResourceType::XHR => "xmlhttprequest",
        ResourceType::PING => "ping",
        _ => "other",
    })
}

/// What an expression says in a document, or nothing if it isn't text.
fn text_in(document: &V8Context, expression: &str) -> String {
    // CEF runs nothing without a place for both.
    let (mut value, mut problem) = (None, None);
    document.eval(
        Some(&expression.into()),
        None,
        0,
        Some(&mut value),
        Some(&mut problem),
    );
    let text = value.filter(|value| value.is_string() == 1);
    text.map(|text| CefString::from(&text.string_value()).to_string())
        .unwrap_or_default()
}

wrap_app! {
    struct PagesApp { start: RenderProcessHandler }

    impl App {
        fn render_process_handler(&self) -> Option<RenderProcessHandler> {
            Some(self.start.clone())
        }
    }
}

wrap_render_process_handler! {
    struct PageStart { hiding: Arc<Hiding> }

    impl RenderProcessHandler {
        fn on_process_message_received(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            source: ProcessId,
            message: Option<&mut ProcessMessage>,
        ) -> c_int {
            if let Some(frame) = frame {
                frame.send_process_message(source, message.and_then(|message| message.copy()).as_mut());
            }
            1
        }

        fn on_context_created(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            context: Option<&mut V8Context>,
        ) {
            let (Some(frame), Some(context)) = (frame, context) else { return };
            let url = CefString::from(&frame.url()).to_string();
            // An empty frame has no address, but its page can write into it and use what it finds there.
            let url = if url.starts_with("http") { url } else { text_in(context, "origin") };
            let page = if frame.is_main() == 1 {
                url.clone()
            } else {
                // It can be of another site, and in another process.
                text_in(context, "location.ancestorOrigins.item(location.ancestorOrigins.length - 1)")
            };
            if self.hiding.allows(&page) {
                return;
            }
            if let Some(script) = self.hiding.script(&url) {
                let (mut value, mut problem) = (None, None);
                // As above, it needs a place for both.
                context.eval(Some(&script.as_str().into()), None, 0, Some(&mut value), Some(&mut problem));
                if let Some(problem) = problem {
                    eprintln!("knui-web: a page may show ads: {}", CefString::from(&problem.message()));
                }
            }
        }
    }
}
