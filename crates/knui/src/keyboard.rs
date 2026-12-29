//! X11 gives each key to the window under the pointer, if that is inside the window that has the
//! keyboard. So with the pointer over a page, the page would get what is typed in a terminal.

use std::ptr;

use anyhow::{Context, ensure};
use rune::NativeView;
use rune::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use x11_dl::keysym::{XK_KP_Enter, XK_Return};
use x11_dl::xlib::{
    AnyKey, AnyModifier, Button1Mask, Button2Mask, Button3Mask, Display, False, GrabModeAsync,
    Window, XA_WINDOW, XClassHint, Xlib,
};

/// The app's claim on the keys that its window gets. The desktop's own keys come first.
#[derive(Default)]
pub(crate) struct Keyboard {
    /// None until there is a page.
    window: Option<AppWindow>,
    /// Whether keys go to the app even when the pointer is over a page.
    claimed: bool,
    /// Whether the user presses something of the app, perhaps with the pointer over a page by now.
    pressed: bool,
}

/// Whether Enter is down. A window hears nothing of that if it went down in another one, such as a menu.
pub(crate) fn enter_is_down() -> bool {
    let Ok(xlib) = Xlib::open() else {
        return false;
    };
    let mut down = [0; 32];
    // SAFETY: the display is this function's own, and is closed once after its last use. X11 writes a
    // bit for each of the 256 keys.
    let enters = unsafe {
        let display = (xlib.XOpenDisplay)(ptr::null());
        if display.is_null() {
            return false;
        }
        (xlib.XQueryKeymap)(display, down.as_mut_ptr());
        let enters = [XK_Return, XK_KP_Enter];
        let enters = enters.map(|key| (xlib.XKeysymToKeycode)(display, key.into()));
        (xlib.XCloseDisplay)(display);
        enters
    };
    let is_down = |key: u8| down[usize::from(key / 8)] as u8 & 1 << (key % 8) != 0;
    // X11 has 0 for a key that is not there.
    enters.into_iter().any(|key| key != 0 && is_down(key))
}

struct AppWindow {
    xlib: Xlib,
    /// The window library's own connection, as only that gets the keys that it claims.
    display: *mut Display,
    window: Window,
}

impl Keyboard {
    /// Claims the keys for the app, or leaves them to the page that has the keyboard. `view` is any
    /// page that has a window.
    pub(crate) fn claim(&mut self, claimed: bool, view: &NativeView) -> anyhow::Result<()> {
        if self.claimed == claimed {
            return Ok(());
        }
        self.window(view)?.claim(claimed);
        self.claimed = claimed;
        Ok(())
    }

    /// Whether a mouse button is down anywhere.
    pub(crate) fn is_pressed(&mut self, view: &NativeView) -> anyhow::Result<bool> {
        Ok(self.window(view)?.press().is_some())
    }

    /// Whether the user works in the app's window. Rune says no while a page in it has the keyboard.
    pub(crate) fn is_in_front(&mut self, view: &NativeView) -> anyhow::Result<bool> {
        Ok(self.window(view)?.is_in_front())
    }

    fn window(&mut self, view: &NativeView) -> anyhow::Result<&AppWindow> {
        let window = match self.window.take() {
            Some(window) => window,
            None => AppWindow::around(view)?,
        };
        Ok(self.window.insert(window))
    }

    /// Says that the user presses something of the app, or lets it go. Only for what they can drag over a
    /// page before [`Self::waits_for_press`] sees it.
    pub(crate) fn set_pressed(&mut self, pressed: bool) {
        self.pressed = pressed;
    }

    /// Whether the user presses something of the app. The press ends when the app loses the keyboard, so
    /// a page has to wait for it.
    pub(crate) fn waits_for_press(&mut self) -> bool {
        self.pressed = match self.window.as_ref().map(AppWindow::press) {
            Some(Some(over_page)) => self.pressed || !over_page,
            Some(None) | None => false,
        };
        self.pressed
    }
}

impl AppWindow {
    /// The window of the app that a page is in.
    fn around(view: &NativeView) -> anyhow::Result<Self> {
        let RawDisplayHandle::Xlib(display) = view.display_handle()?.as_raw() else {
            anyhow::bail!("the window is not on X11");
        };
        let RawWindowHandle::Xlib(inner) = view.window_handle()?.as_raw() else {
            anyhow::bail!("the page's window is not on X11");
        };
        let mut found = Self {
            xlib: Xlib::open()?,
            display: display.display.context("no display")?.as_ptr().cast(),
            window: inner.window,
        };
        // Only the app's own window has a class.
        while !found.has_class() {
            found.window = found.parent()?;
        }
        Ok(found)
    }

    fn has_class(&self) -> bool {
        let mut class = XClassHint {
            res_name: ptr::null_mut(),
            res_class: ptr::null_mut(),
        };
        // SAFETY: the display is open for as long as the app runs, and this is its thread. The names
        // are Xlib's, to be freed once.
        unsafe {
            let found = (self.xlib.XGetClassHint)(self.display, self.window, &mut class) != 0;
            for name in [class.res_name, class.res_class] {
                if !name.is_null() {
                    (self.xlib.XFree)(name.cast());
                }
            }
            found
        }
    }

    fn parent(&self) -> anyhow::Result<Window> {
        let (mut root, mut parent, mut children, mut count) = (0, 0, ptr::null_mut(), 0);
        // SAFETY: as above. The list is Xlib's, to be freed once.
        let found = unsafe {
            let found = (self.xlib.XQueryTree)(
                self.display,
                self.window,
                &mut root,
                &mut parent,
                &mut children,
                &mut count,
            );
            if !children.is_null() {
                (self.xlib.XFree)(children.cast());
            }
            found != 0
        };
        ensure!(
            found && parent != root,
            "the page is in no window of the app"
        );
        Ok(parent)
    }

    fn is_in_front(&self) -> bool {
        let (mut kind, mut format, mut count, mut left) = (0, 0, 0, 0);
        let mut data = ptr::null_mut();
        // SAFETY: as above. X11 gives a list of 32 bit values as `Window`s, and Xlib frees it once.
        unsafe {
            let name = c"_NET_ACTIVE_WINDOW".as_ptr();
            (self.xlib.XGetWindowProperty)(
                self.display,
                (self.xlib.XDefaultRootWindow)(self.display),
                (self.xlib.XInternAtom)(self.display, name, False),
                0,
                1,
                False,
                XA_WINDOW,
                &mut kind,
                &mut format,
                &mut count,
                &mut left,
                &mut data,
            );
            if data.is_null() {
                return false;
            }
            let front = format == 32 && count == 1 && *data.cast::<Window>() == self.window;
            (self.xlib.XFree)(data.cast());
            front
        }
    }

    /// Whether the pointer is over a page, if a mouse button is down.
    fn press(&self) -> Option<bool> {
        let (mut root, mut child, mut buttons) = (0, 0, 0);
        let (mut root_x, mut root_y, mut x, mut y) = (0, 0, 0, 0);
        // SAFETY: as above.
        unsafe {
            (self.xlib.XQueryPointer)(
                self.display,
                self.window,
                &mut root,
                &mut child,
                &mut root_x,
                &mut root_y,
                &mut x,
                &mut y,
                &mut buttons,
            );
        }
        let pressed = buttons & (Button1Mask | Button2Mask | Button3Mask) != 0;
        pressed.then_some(child != 0)
    }

    fn claim(&self, claimed: bool) {
        // SAFETY: as above.
        unsafe {
            if claimed {
                (self.xlib.XGrabKey)(
                    self.display,
                    AnyKey,
                    AnyModifier,
                    self.window,
                    False,
                    GrabModeAsync,
                    GrabModeAsync,
                );
            } else {
                (self.xlib.XUngrabKey)(self.display, AnyKey, AnyModifier, self.window);
            }
            (self.xlib.XFlush)(self.display);
        }
    }
}
