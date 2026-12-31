//! What Chromium's windows need and CEF has no call for.

use std::collections::HashMap;
use std::mem;
use std::ops::RangeInclusive;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

use anyhow::{Context, ensure};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{
    ChangeReason, ConnectionExt as _, Device, DeviceClassData, DeviceId, EventMask, Fp3232,
    MotionEvent, NotifyDetail, NotifyMode, ScrollType, XIEventMask,
};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux,
    ConnectionExt as _, EventMask as CoreEvents, InputFocus, KeyButMask, NotifyDetail as Focused,
    PropMode, Window,
};
use x11rb::resource_manager;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};

use crate::Input;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_WM_STATE,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_NAME,
        UTF8_STRING,
        WM_DELETE_WINDOW,
        WM_PROTOCOLS,
    }
}

const UNPOISONED: &str = "no thread panics while it has the lock";
/// X11 also tells of the wheel as of buttons.
const WHEEL_BUTTONS: RangeInclusive<u32> = 4..=7;
/// What a notch of the wheel counts for in Chromium.
const NOTCH: f64 = 120.0;

/// What a dot of a page is on screen, in pixels. Chromium only asks GTK, which CEF doesn't use, so it
/// would make pages half as big as the app on a desktop that scales.
pub(crate) fn scale() -> anyhow::Result<f64> {
    /// The dots per inch of a screen that isn't scaled.
    const UNSCALED: f64 = 96.0;
    let (connection, _) = x11rb::connect(None)?;
    let settings = resource_manager::new_from_default(&connection)?;
    let dots: Option<f64> = settings.get_value("Xft.dpi", "Xft.Dpi")?;
    Ok(dots
        .filter(|dots| (UNSCALED / 2.0..=UNSCALED * 8.0).contains(dots))
        .map_or(1.0, |dots| dots / UNSCALED))
}

pub(crate) struct Display {
    wheel: Wheel,
    atoms: Atoms,
}

/// The windows of the app around a page.
#[derive(Clone, Copy)]
pub(crate) struct Around {
    /// The one that the page fills.
    slot: Window,
    app: Window,
}

/// A step of the wheel that Chromium misses.
pub(crate) struct WheelStep {
    pub(crate) window: Window,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) dx: i32,
    pub(crate) dy: i32,
    /// CEF's modifier bits.
    pub(crate) modifiers: u32,
}

/// Finds the wheel steps that Chromium misses. X11 only tells how far a wheel has turned in all, and
/// Chromium forgets that when the pointer enters a window. So it can't tell what the first step was.
/// Chromium after version 158 asks X11 itself: with a newer CEF this has to go, or steps count twice.
#[derive(Clone)]
pub(crate) struct Wheel {
    connection: Arc<RustConnection>,
    /// Shared, as Chromium also knows of no wheel when it makes a page, which the main thread hears.
    turned: Arc<Mutex<Turned>>,
}

/// Each wheel, by its device and its number there.
type Turned = HashMap<(DeviceId, u16), Total>;

struct Total {
    total: f64,
    notch: f64,
    axis: ScrollType,
    /// Whether Chromium knows the total too.
    known: bool,
}

impl Display {
    pub(crate) fn connect() -> anyhow::Result<(Self, Wheel)> {
        let (connection, _) = x11rb::connect(None).context("no X11 display")?;
        let atoms = Atoms::new(&connection)?.reply()?;
        connection
            .xinput_xi_query_version(2, 2)?
            .reply()
            .context("no X11 input extension")?;
        let wheel = Wheel {
            connection: Arc::new(connection),
            turned: Arc::default(),
        };
        let watcher = wheel.clone();
        Ok((Self { wheel, atoms }, watcher))
    }

    /// The window inside `window` that Chromium gets its input from. The wheel and the
    /// buttons are watched there from now on, and in `window` whether the app gives it the keyboard.
    pub(crate) fn watch(&self, window: Window) -> anyhow::Result<Window> {
        let connection = &self.wheel.connection;
        let children = connection.query_tree(window)?.reply()?.children;
        let content = children
            .first()
            .copied()
            .context("the page has no content window")?;
        let mask = EventMask {
            deviceid: Device::ALL_MASTER.into(),
            mask: vec![
                XIEventMask::ENTER
                    | XIEventMask::MOTION
                    | XIEventMask::DEVICE_CHANGED
                    | XIEventMask::BUTTON_PRESS,
            ],
        };
        connection
            .xinput_xi_select_events(content, &[mask])?
            .check()?;
        self.wheel.remember()?;
        let focus = ChangeWindowAttributesAux::new().event_mask(CoreEvents::FOCUS_CHANGE);
        connection
            .change_window_attributes(window, &focus)?
            .check()?;
        Ok(content)
    }

    /// Chromium draws a page for as long as it thinks that the page's window can be seen.
    pub(crate) fn set_hidden(&self, window: Window, hidden: bool) -> anyhow::Result<()> {
        let state: &[u32] = if hidden {
            &[self.atoms._NET_WM_STATE_HIDDEN]
        } else {
            &[]
        };
        let connection = &self.wheel.connection;
        connection.change_property32(
            PropMode::REPLACE,
            window,
            self.atoms._NET_WM_STATE,
            AtomEnum::ATOM,
            state,
        )?;
        connection.flush()?;
        Ok(())
    }

    /// How wide and high a window is, in pixels.
    pub(crate) fn size(&self, window: Window) -> anyhow::Result<(u16, u16)> {
        let size = self.wheel.connection.get_geometry(window)?.reply()?;
        Ok((size.width, size.height))
    }

    /// The windows of the app that a page's window is in.
    pub(crate) fn around(&self, window: Window) -> anyhow::Result<Around> {
        let connection = &self.wheel.connection;
        let slot = connection.query_tree(window)?.reply()?.parent;
        let mut app = slot;
        // Only the app's own window has a class.
        while connection
            .get_property(false, app, AtomEnum::WM_CLASS, AtomEnum::ANY, 0, 0)?
            .reply()?
            .type_
            == NONE
        {
            let tree = connection.query_tree(app)?.reply()?;
            ensure!(
                tree.parent != tree.root,
                "the page is in no window of the app"
            );
            app = tree.parent;
        }
        Ok(Around { slot, app })
    }

    /// Where a window starts in the app's window, in pixels.
    pub(crate) fn corner(&self, window: Window, around: Around) -> anyhow::Result<(i16, i16)> {
        let connection = &self.wheel.connection;
        let corner = connection
            .translate_coordinates(window, around.app, 0, 0)?
            .reply()?;
        Ok((corner.dst_x, corner.dst_y))
    }

    pub(crate) fn has_keyboard(&self, window: Window) -> anyhow::Result<bool> {
        Ok(self.wheel.connection.get_input_focus()?.reply()?.focus == window)
    }

    /// Gives the app the keyboard if a page has it whose windows go away, or are gone. X11 would leave it
    /// to a window that takes no keys, or to none.
    pub(crate) fn take_back(&self, around: Around, windows: [Window; 2]) -> anyhow::Result<()> {
        let connection = &self.wheel.connection;
        let focus = connection.get_input_focus()?.reply()?.focus;
        if windows.contains(&focus) || focus == around.slot || focus == NONE {
            connection
                .set_input_focus(InputFocus::PARENT, around.app, CURRENT_TIME)?
                .check()?;
        }
        Ok(())
    }

    /// Has CEF close a browser whose window went with the app. CEF waits for a message to that window, so
    /// this sends it to another one of Chromium. A browser that stays open holds up the end, and Chromium's
    /// graphics process crashes when it starts again for a window that is gone.
    pub(crate) fn close_gone(&self, window: Window) -> anyhow::Result<()> {
        let connection = &self.wheel.connection;
        if connection.get_geometry(window)?.reply().is_ok() {
            return Ok(());
        }
        let setup = connection.setup();
        // The numbers of all windows that a program made start the same.
        let maker = |window: Window| window & !setup.resource_id_mask;
        let root = setup.roots.first().context("no screen")?.root;
        let others = connection.query_tree(root)?.reply()?.children;
        let other = others
            .into_iter()
            .find(|other| maker(*other) == maker(window))
            .context("Chromium has no other window")?;
        let close = [self.atoms.WM_DELETE_WINDOW, CURRENT_TIME, 0, 0, 0];
        let message = ClientMessageEvent::new(32, window, self.atoms.WM_PROTOCOLS, close);
        connection
            .send_event(false, other, CoreEvents::NO_EVENT, message)?
            .check()?;
        Ok(())
    }

    /// Moves a window of its own to the middle of another window.
    pub(crate) fn centre(&self, window: Window, over: Window) -> anyhow::Result<()> {
        let connection = &self.wheel.connection;
        let size = connection.get_geometry(window)?.reply()?;
        let room = connection.get_geometry(over)?.reply()?;
        let corner = connection
            .translate_coordinates(over, room.root, 0, 0)?
            .reply()?;
        let middle = |corner: i16, room: u16, size: u16| {
            (i32::from(corner) + (i32::from(room) - i32::from(size)) / 2).max(0)
        };
        let place = ConfigureWindowAux::new()
            .x(middle(corner.dst_x, room.width, size.width))
            .y(middle(corner.dst_y, room.height, size.height));
        connection.configure_window(window, &place)?;
        connection.flush()?;
        Ok(())
    }

    pub(crate) fn name(&self, window: Window, name: &str) -> anyhow::Result<()> {
        let connection = &self.wheel.connection;
        connection.change_property8(
            PropMode::REPLACE,
            window,
            self.atoms._NET_WM_NAME,
            self.atoms.UTF8_STRING,
            name.as_bytes(),
        )?;
        connection.flush()?;
        Ok(())
    }
}

impl Wheel {
    /// Watches until the display or the engine is gone.
    pub(crate) fn run(self, inputs: &SyncSender<Input>) -> anyhow::Result<()> {
        loop {
            match self.connection.wait_for_event()? {
                // As Chromium does. Presses and wheel steps cause such events too, from inside.
                Event::XinputEnter(enter)
                    if enter.detail != NotifyDetail::INFERIOR
                        && enter.mode != NotifyMode::PASSIVE_UNGRAB =>
                {
                    self.remember()?;
                }
                Event::XinputDeviceChanged(change)
                    if change.reason == ChangeReason::SLAVE_SWITCH =>
                {
                    // Not asked again: the answer could have the next step in it already.
                    for wheel in self.turned.lock().expect(UNPOISONED).values_mut() {
                        wheel.known = false;
                    }
                }
                Event::XinputMotion(motion) => {
                    if let Some(step) = self.missed_step(&motion)
                        && inputs.send(Input::Wheel(step)).is_err()
                    {
                        return Ok(());
                    }
                }
                Event::XinputButtonPress(press)
                    if !WHEEL_BUTTONS.contains(&press.detail)
                        && inputs.send(Input::Pressed(press.event)).is_err() =>
                {
                    return Ok(());
                }
                // Else it is on its way to a window inside, or only the pointer is there.
                Event::FocusIn(focus)
                    if matches!(
                        focus.detail,
                        Focused::ANCESTOR | Focused::INFERIOR | Focused::NONLINEAR
                    ) && inputs.send(Input::Entered(focus.event)).is_err() =>
                {
                    return Ok(());
                }
                _ => {}
            }
        }
    }

    /// Asks X11 where the wheels are, at a moment when Chromium knows of none.
    fn remember(&self) -> anyhow::Result<()> {
        let wheels = self.wheels()?;
        *self.turned.lock().expect(UNPOISONED) = wheels;
        Ok(())
    }

    fn wheels(&self) -> anyhow::Result<Turned> {
        let mut wheels = HashMap::new();
        for device in self
            .connection
            .xinput_xi_query_device(Device::ALL)?
            .reply()?
            .infos
        {
            let totals: HashMap<u16, f64> = device
                .classes
                .iter()
                .filter_map(|class| match &class.data {
                    DeviceClassData::Valuator(valuator) => {
                        Some((valuator.number, number(valuator.value)))
                    }
                    _ => None,
                })
                .collect();
            wheels.extend(device.classes.iter().filter_map(|class| match &class.data {
                DeviceClassData::Scroll(scroll) => {
                    let total = *totals.get(&scroll.number)?;
                    let turned = Total {
                        total,
                        notch: number(scroll.increment),
                        axis: scroll.scroll_type,
                        known: false,
                    };
                    Some(((device.deviceid, scroll.number), turned))
                }
                _ => None,
            }));
        }
        Ok(wheels)
    }

    fn missed_step(&self, motion: &MotionEvent) -> Option<WheelStep> {
        let mut wheels = self.turned.lock().expect(UNPOISONED);
        let (mut dx, mut dy) = (0.0, 0.0);
        for (valuator, total) in valuators(motion) {
            let Some(wheel) = wheels.get_mut(&(motion.sourceid, valuator)) else {
                continue;
            };
            let turned = (mem::replace(&mut wheel.total, total) - total) / wheel.notch * NOTCH;
            if mem::replace(&mut wheel.known, true) {
                continue;
            }
            if wheel.axis == ScrollType::VERTICAL {
                dy += turned;
            } else {
                dx += turned;
            }
        }
        (dx != 0.0 || dy != 0.0).then(|| WheelStep {
            window: motion.event,
            x: motion.event_x >> 16,
            y: motion.event_y >> 16,
            dx: dx.round() as i32,
            dy: dy.round() as i32,
            modifiers: modifiers(motion.mods.effective),
        })
    }
}

/// CEF's bits for X11's modifiers.
fn modifiers(held: u32) -> u32 {
    use cef::sys::cef_event_flags_t as Flag;
    let flags = [
        (KeyButMask::SHIFT, Flag::EVENTFLAG_SHIFT_DOWN),
        (KeyButMask::CONTROL, Flag::EVENTFLAG_CONTROL_DOWN),
        (KeyButMask::MOD1, Flag::EVENTFLAG_ALT_DOWN),
        (KeyButMask::MOD4, Flag::EVENTFLAG_COMMAND_DOWN),
    ];
    let held = flags
        .into_iter()
        .filter(|(mask, _)| held & u32::from(*mask) != 0);
    held.map(|(_, flag)| flag.0).sum()
}

/// The valuators a motion event has a value for, which it lists by the bits of a mask.
fn valuators(motion: &MotionEvent) -> impl Iterator<Item = (u16, f64)> {
    let numbers = (0..).zip(&motion.valuator_mask).flat_map(|(word, bits)| {
        (0..32)
            .filter(move |bit| bits & (1 << bit) != 0)
            .map(move |bit| word * 32 + bit)
    });
    numbers.zip(motion.axisvalues.iter().map(|value| number(*value)))
}

fn number(value: Fp3232) -> f64 {
    f64::from(value.integral) + f64::from(value.frac) / 2f64.powi(32)
}
