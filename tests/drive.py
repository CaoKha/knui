"""Drives the app on a private, invisible 3840x2160 GNOME display. Start it with run.sh."""
import base64, contextlib, fcntl, functools, json, os, pathlib, random, shutil, signal, socket, statistics, subprocess, sys, threading, time

import gi
gi.require_version("Gio", "2.0")
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf, Gio, GLib

K = pathlib.Path(__file__).resolve().parent.parent
OUT = K / ".local/results"
OUT.mkdir(parents=True, exist_ok=True)
SCENARIO, STAMP, PORT = sys.argv[1], time.strftime("%H%M%S"), 18473
# Whether the screen scales by 1.25.
SCALED = SCENARIO in ("scaled", "windows")
# Only the last run of each scenario stays: the screenshots are big.
for old in OUT.glob(f"{SCENARIO}-[0-9]*"):
    old.unlink()
SITE = f"http://127.0.0.1:{PORT}"
APP = K / "target/release/knui"
FLOOR_MB = 8000
children = []


def start(name, *cmd, **env):
    """Starts a program with its output in a log."""
    log = OUT / f"{SCENARIO}-{STAMP}-{name}{len(children)}.log"
    with open(log, "w") as out:
        # A process group of its own, as a program started in a terminal has.
        child = subprocess.Popen(cmd, stdout=out, stderr=out, env={**os.environ, **env}, process_group=0)
    child.log = log
    children.append(child)
    return child


def stop_all():
    # It outlives the app, as it should, and would keep this run from ending.
    for pid, _ in test_processes("knui-server"):
        os.kill(pid, signal.SIGKILL)
    for child in reversed(children):
        if child.poll() is None:
            # Asked to end, gnome-shell can spin or crash, and the user's desktop then reports a crash.
            child.kill() if child.args[0] == "gnome-shell" else child.terminate()
    for child in reversed(children):
        try:
            child.wait(3)
        except subprocess.TimeoutExpired:
            child.kill()


def available_mb():
    for line in open("/proc/meminfo"):
        if line.startswith("MemAvailable"):
            return int(line.split()[1]) // 1024


def guard():
    """Ends the run when the machine gets short of memory."""
    while True:
        if available_mb() < FLOOR_MB:
            print(f"STOPPED: under {FLOOR_MB} MB free", flush=True)
            stop_all()
            os._exit(3)
        time.sleep(0.5)


def test_processes(*names):
    """Processes of this run, which are in a cgroup of its own: (pid, name). Those of the app and the engine if no names are given."""
    scope = open("/proc/self/cgroup").read().strip().split("::")[1]
    found = []
    for pid in open(f"/sys/fs/cgroup{scope}/cgroup.procs").read().split():
        try:
            name = pathlib.Path(os.readlink(f"/proc/{pid}/exe")).name
        except OSError:
            continue
        if name in (names or ("knui", "knui-web")):
            found.append((int(pid), name))
    return found


def arguments(pid):
    try:
        return open(f"/proc/{pid}/cmdline").read().replace("\0", " ").split(" ")  # Chromium joins some with spaces.
    except OSError:
        return [""]


def memory_mb(*names):
    """Memory of the app and engine, or of others, shared pages counted once (PSS)."""
    total = 0
    for pid, _ in test_processes(*names):
        try:
            total += next(int(l.split()[1]) for l in open(f"/proc/{pid}/smaps_rollup") if l.startswith("Pss:"))
        except (OSError, StopIteration):
            pass
    return total // 1024


def memory_parts():
    """Unshared memory in MB of each process, by its role."""
    parts = []
    for pid, name in test_processes():
        try:
            rollup = open(f"/proc/{pid}/smaps_rollup").read().splitlines()
        except OSError:
            continue
        role = next((a.removeprefix("--type=") for a in arguments(pid) if a.startswith("--type=")), name)
        parts.append(f"{role} {sum(int(l.split()[1]) for l in rollup if l.startswith('Private_')) // 1024}")
    return ", ".join(sorted(parts))


class Input:
    """One pointer and keyboard session, kept open for the whole run."""

    def __init__(self):
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        rd, sc = "org.gnome.Mutter.RemoteDesktop", "org.gnome.Mutter.ScreenCast"
        self.path = self.call(rd, "/org/gnome/Mutter/RemoteDesktop", rd, "CreateSession")[0]
        session = self.call(rd, self.path, "org.freedesktop.DBus.Properties", "Get", "(ss)", rd + ".Session", "SessionId")[0]
        cast = self.call(sc, "/org/gnome/Mutter/ScreenCast", sc, "CreateSession", "(a{sv})", {"remote-desktop-session-id": GLib.Variant("s", session)})[0]
        self.stream = self.call(sc, cast, sc + ".Session", "RecordMonitor", "(sa{sv})", "Meta-0", {})[0]
        self.send("Start")

    def call(self, name, path, iface, method, sig=None, *args):
        return self.bus.call_sync(name, path, iface, method, GLib.Variant(sig, args) if sig else None, None, 0, 5000, None).unpack()

    def send(self, method, sig=None, *args):
        self.call("org.gnome.Mutter.RemoteDesktop", self.path, "org.gnome.Mutter.RemoteDesktop.Session", method, sig, *args)

    def move(self, x, y):
        self.send("NotifyPointerMotionAbsolute", "(sdd)", self.stream, x, y)

    def click(self, button=0x110):
        for down in (True, False):
            self.send("NotifyPointerButton", "(ib)", button, down)
            time.sleep(0.05)

    def notch(self, steps=1):
        self.send("NotifyPointerAxisDiscrete", "(ui)", 0, steps)

    def scroll(self, dy):
        self.send("NotifyPointerAxis", "(ddu)", 0.0, dy, 0)

    def key(self, *syms, pause=0.03):
        for sym in syms:
            self.send("NotifyKeyboardKeysym", "(ub)", sym, True)
        for sym in reversed(syms):
            self.send("NotifyKeyboardKeysym", "(ub)", sym, False)
        time.sleep(pause)

    @contextlib.contextmanager
    def held(self, sym):
        self.send("NotifyKeyboardKeysym", "(ub)", sym, True)
        time.sleep(0.05)
        yield
        self.send("NotifyKeyboardKeysym", "(ub)", sym, False)

    def type(self, text):
        for ch in text:
            self.key(ord(ch), pause=0.015)


def screenshot(name, whole=False):
    """A picture of the window and what is around it, to look at. One of the whole screen takes seconds."""
    path = str(OUT / f"{SCENARIO}-{STAMP}-{name}.png")
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    how, options = "Screenshot", GLib.Variant("(bbs)", (False, False, path))
    if not whole:
        left, top, width, height = window()
        right, bottom = map(int, shell_eval("global.display.get_size().join(' ')").split())
        x, y = max(left - 40, 0), max(top - 40, 0)
        how = "ScreenshotArea"
        options = GLib.Variant("(iiiibs)", (x, y, min(left + width + 40, right) - x, min(top + height + 40, bottom) - y, False, path))
    bus.call_sync("org.gnome.Shell", "/org/gnome/Shell/Screenshot", "org.gnome.Shell.Screenshot", how, options, None, 0, 5000, None)
    print("screenshot", path, flush=True)


def settled(most):
    """Waits until the screen has not changed for a moment, but not longer than this many seconds."""
    shell_eval("""global._painted ?? (global._painted = {at: 0},
      global.stage.connect('after-paint', () => { global._painted.at = imports.gi.GLib.get_monotonic_time(); }), 0)""")
    begin = time.monotonic()
    while (now := time.monotonic()) - begin < most:
        # Also from the start, as what was done may not show yet.
        if now - max(begin, int(shell_eval("global._painted.at")) / 1e6) > 0.15:
            return
        time.sleep(0.02)


def soon(read, wanted, timeout=5):
    """What this reads, once it is as wanted, or in the end."""
    end = time.monotonic() + timeout
    while (seen := read()) != wanted and time.monotonic() < end:
        time.sleep(0.05)
    return seen


def wait_for(what, check, timeout=30):
    end = time.time() + timeout
    while time.time() < end:
        try:
            if check():
                return
        except (GLib.Error, OSError):
            pass
        time.sleep(0.1)
    with contextlib.suppress(GLib.Error):
        screenshot("failed", whole=True)
    raise SystemExit(f"FAILED: no {what} after {timeout} s")


def open_app(url, title):
    """Starts the app and waits until its window has the page's title."""
    app = start("app", str(APP), url)

    def showing():
        if app.poll() is not None or not engine_runs():
            said = app.log.read_text()
            if app.poll() is not None or "the web engine quit" in said:
                raise SystemExit("FAILED: " + said[-2000:])
        return shell_eval("global.display.focus_window?.title") == title
    wait_for(f"window titled {title}", showing, 20)
    return app


def kill(app):
    """Ends the app as a crash would, and waits only until its window is off the screen."""
    app.kill()
    wait_for("closed window", lambda: not shell_eval("global.display.focus_window?.title"), 5)


def spread(values):
    values = sorted(values)
    p95 = values[min(len(values) - 1, int(len(values) * 0.95))]
    return f"median {statistics.median(values):.1f}, p95 {p95:.1f}, max {values[-1]:.1f} (n={len(values)})"


def check(what, ok):
    print(("PASS: " if ok else "FAILED: ") + what, flush=True)
    if not ok:
        raise SystemExit(1)


# The app's own measures: its top with the tabs, its sidebar, the gap around panes, a terminal's name and a page's bar.
TOP, SIDEBAR, GAP, HEAD, BAR = 40, 256, 8, 28, 36
# The panel, the least that it leaves to the panes, and the room for the window's own buttons.
PANEL, WORK, BUTTONS = 540, 360, 111
# A letter of a terminal in this run, which has no fonts of its own.
CELL = 7, 16


def page_corner():
    """Where the page in the panel starts on screen: below its bar."""
    left, top, _, _ = window()
    return left + panel_side() + 1 + GAP, top + TOP + BAR


def panel_side():
    """Where the panel starts in the window, unless its side was moved."""
    _, _, width, _ = window()
    return width - PANEL


def widen(pointer):
    """Makes the panel as wide as it gets."""
    left, top, width, _ = window()
    x, y = left + panel_side() - 4, top + 300
    # GNOME makes the virtual mouse at the first move, and loses a press that follows too soon.
    pointer.move(x, y - 1)
    time.sleep(1)
    drag(pointer, x, y, SIDEBAR + WORK - panel_side())


def plus(left, right):
    """The + that is the last thing between these places at the top of the window."""
    _, top, _, _ = window()
    row = picture(left, top + TOP // 2, right - left, 1)
    pixels = [tuple(row.get_pixels()[x * row.get_n_channels():][:3]) for x in range(row.get_width())]
    return left + max(x for x, pixel in enumerate(pixels) if pixel != pixels[-1]) - 4, top + TOP // 2


def pick(pointer, button, number, aside=60):
    """Picks a line from the menu of a +, which is at its right or ends below it."""
    x, y = button
    click_at(pointer, x, y)
    click_at(pointer, x + aside, y + 12 + 4 + 5 + 28 * number + 14)


def pane_corner():
    """Where the pane of a tab starts on screen: below the app's top, right of its sidebar."""
    left, top, _, _ = window()
    return left + SIDEBAR + GAP, top + TOP


def window():
    """Where the app draws on screen, and its size."""
    return list(map(int, shell_eval("""(w => (r => [r.x, r.y, r.width, r.height].join(' '))(w.frame_rect_to_client_rect(w.get_frame_rect())))(global.display.focus_window)""").split()))


def right_side():
    """Where the panes end without a panel, or the page in it."""
    left, _, width, _ = window()
    return left + width - GAP


def count_updates():
    """Has the compositor note each refresh that shows new content of the app's window."""
    shell_eval("""(() => { const k = global._updates = {fresh: false, times: []};
      global.display.focus_window.get_compositor_private().connect('damaged', () => { k.fresh = true; });
      global.stage.connect('before-paint', () => {
        if (k.fresh) k.times.push(imports.gi.GLib.get_monotonic_time());
        k.fresh = false; }); })()""")


def updates():
    """When those refreshes were, in microseconds, since the last call."""
    return [int(t) for t in shell_eval("global._updates.times.splice(0).join(' ')").split()]


def scroll_speed(pointer):
    count_updates()
    time.sleep(1)
    updates()
    time.sleep(2)
    check("a still page causes no window updates", not updates())
    waits = []
    for i in range(40):
        updates()
        at = time.monotonic_ns() / 1000
        pointer.notch(1 if i % 10 < 5 else -1)
        time.sleep(random.uniform(0.35, 0.45))
        waits += [(t - at) / 1000 for t in updates()[:1]]
    check(f"{len(waits)} of 40 wheel steps update the window, ms: {spread(waits)}",
          len(waits) == 40 and statistics.quantiles(waits, n=20)[-1] < 50)
    time.sleep(1)
    smooth(pointer)


def smooth(pointer, speed=12):
    updates()
    scroll_for(pointer, 20, speed=speed)
    times = updates()
    gaps = [(b - a) / 1000 for a, b in zip(times, times[1:])]
    fps, on_time = len(gaps) / ((times[-1] - times[0]) / 1e6), 100 * sum(g < 25 for g in gaps) / len(gaps)
    print(f"gaps ms: {spread(gaps)}; memory MB: {memory_mb()}")
    check(f"scrolls at {fps:.1f} fps, {on_time:.1f}% of gaps under 25 ms", fps >= 59 and on_time >= 95)


def scroll_for(pointer, seconds, watch=None, speed=12):
    """Even wheel movement at 125 Hz, turning round every 10 s."""
    begin, step = time.time(), 0
    while (now := time.time()) - begin < seconds:
        pointer.scroll(speed if int(now - begin) // 10 % 2 == 0 else -speed)
        step += 1
        if watch and step % 1250 == 0:
            watch(now - begin)
        time.sleep(max(0, begin + step * 0.008 - time.time()))
    return begin, time.time()


def forked(*flags):
    """Processes that Chromium forked from its helper (zygote) with or without a sandbox. They keep its arguments."""
    parents = {}
    for pid, _ in test_processes():
        try:
            parents[pid] = int(open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[1])
        except OSError:
            continue
    helpers = {pid for pid in parents if "--type=zygote" in arguments(pid) and flags == tuple(a for a in arguments(pid) if a == "--no-zygote-sandbox")}
    return [pid for pid in helpers - set(parents.values()) if parents[pid] in helpers]


def page_processes():
    return forked()


def kill_pages():
    """Ends the processes of all pages as a crash would, and tells which they were."""
    killed = page_processes()
    for pid in killed:
        os.kill(pid, signal.SIGKILL)
    wait_for("end of the page processes", lambda: not set(killed) & set(page_processes()), 5)
    return killed


def graphics_process():
    return forked("--no-zygote-sandbox")


def sandbox():
    """Every page process must be out of the app's process namespace and have a system call filter."""
    pages = page_processes()
    for pid in pages:
        status = dict(line.split(":", 1) for line in open(f"/proc/{pid}/status"))
        namespaces, filtered = len(status["NSpid"].split()), status["Seccomp"].strip() == "2"
        print(f"page process {pid}: {namespaces} process namespaces, system call filter {'on' if filtered else 'off'}")
        if namespaces < 2 or not filtered:
            raise SystemExit("FAILED: a page process isn't sandboxed")
    if not pages:
        raise SystemExit("FAILED: no page process")
    print("PASS: page processes are sandboxed", flush=True)


def refusal(url):
    """The engine must refuse to run where the kernel gives it no sandbox: outside the AppArmor profile's folder."""
    folder = K / ".local/r/unprofiled"
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir()
    files = [p for p in APP.parent.iterdir() if p.is_file() or p.name == "locales"]
    subprocess.run(["cp", "-rl", *files, folder], check=True)
    app = start("unprofiled", str(folder / "knui"), url)
    wait_for("engine to refuse", lambda: "the web engine quit" in app.log.read_text(), 10)
    said = app.log.read_text()
    engines = [name for _, name in test_processes() if name == "knui-web"]
    check("without a sandbox the engine refuses to run", "sandbox" in said and not engines and app.poll() is None)


def engine_runs():
    return any(name == "knui-web" for _, name in test_processes())


def say_threads(pid):
    """What the threads of a process that should have ended wait for."""
    process = pathlib.Path(f"/proc/{pid}")
    waits = [f"{(task / 'stat').read_text().rsplit(')', 1)[1].split()[0]} {(task / 'wchan').read_text()}" for task in (process / "task").iterdir()]
    kind = (process / "cmdline").read_text().replace("\0", " ").partition("--type=")[2].partition(" ")[0]
    print(f"left: {pid} {kind or 'main'}: {', '.join(f'{waits.count(wait)}x {wait}' for wait in sorted(set(waits)))}", flush=True)


def gone(how):
    """Every process of the app must end within a second."""
    begin = time.time()
    while (left := test_processes()) and time.time() - begin < 5:
        time.sleep(0.02)
    for pid, _ in left:
        with contextlib.suppress(OSError):
            say_threads(pid)
    check(f"{len(left)} processes left {time.time() - begin:.2f} s after {how}", time.time() - begin < 1)


def engine_cpu(seconds=3):
    """CPU use of all engine processes, in percent of one core."""
    def ticks():
        total = 0
        for pid, name in test_processes():
            if name == "knui-web":
                fields = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
                total += int(fields[11]) + int(fields[12])
        return total
    begin = ticks()
    time.sleep(seconds)
    return (ticks() - begin) / os.sysconf("SC_CLK_TCK") / seconds * 100


def engine_process():
    return next(pid for pid, name in test_processes() if name == "knui-web" and not any(a.startswith("--type=") for a in arguments(pid)))


def titled(title, timeout=10):
    wait_for(f"window titled {title}", lambda: shell_eval("global.display.focus_window?.title") == title, timeout)


def pages(pointer, site):
    """Several pages: hidden ones, the keyboard, shortcuts, the wheel, crashes and closing."""
    NEXT, PREVIOUS = 0xFF56, 0xFF55
    app = start("app", str(APP), *(f"{SITE}/page/{name}" for name in ("still", "busy", "other", "titles", "brief")))
    titled("still", 20)
    check("only the shown page is loaded", not any(line.startswith("loaded busy") for line in site.read_text().splitlines()))
    pointer.key(SHIFT)
    time.sleep(3)
    alone = engine_cpu(5)  # Its caret blinks.
    pointer.key(CTRL, NEXT)
    titled("busy")
    check("a shortcut pressed in a page switches tabs", True)
    time.sleep(1)
    drawing = engine_cpu()
    pointer.key(CTRL, PREVIOUS)
    titled("still")
    time.sleep(1)
    hidden = engine_cpu(5)
    check(f"a page that needs {drawing:.0f}% CPU adds none when hidden: {hidden:.1f}%, and {alone:.1f}% before it was opened",
          drawing > 10 and hidden < alone + 1)

    def typed(name):
        return next((line.split()[2] for line in reversed(site.read_text().splitlines()) if line.startswith(f"typed {name} ")), "")
    left, top = page_corner()
    pointer.move(left + 200, top + 300)
    pointer.move(left + 200, top + 301)
    pointer.type("a")
    wait_for("typing without a click", lambda: typed("still") == "a", 5)
    pointer.key(CTRL, NEXT)
    titled("busy")
    pointer.key(CTRL, PREVIOUS)
    titled("still")
    pointer.type("b")
    wait_for("typing after switching tabs", lambda: typed("still") == "ab", 5)
    other = start("other", "zenity", "--info", "--text=other")
    wait_for("other window", lambda: shell_eval("global.display.focus_window?.title") != "still", 10)
    time.sleep(1)
    other.terminate()
    titled("still")
    pointer.type("c")
    wait_for("typing after switching windows", lambda: typed("still") == "abc", 5)
    check("the page keeps the keyboard", True)

    def wheel(notches=1, name="still"):
        """What each notch did in the page."""
        turned = []
        for _ in range(notches):
            before = len(site.read_text().splitlines())
            pointer.notch()
            time.sleep(0.5)
            turned.append([" ".join(line.split()[2:]) for line in site.read_text().splitlines()[before:] if line.startswith(f"wheel {name} ")])
        return turned
    wheel()
    steps = []
    for _ in range(3):
        pointer.move(left + 200, top - 10)
        time.sleep(0.2)
        pointer.move(left + 200, top + 300)
        time.sleep(0.2)
        steps += wheel(2)
        pointer.click()
        time.sleep(0.2)
        steps += wheel(1)
        pointer.move(left + 200, top + 301)  # The next step comes from another device than this.
        pointer.move(left + 200, top + 300)
        time.sleep(0.2)
        steps += wheel(1)
    sideways = []
    for _ in range(2):
        pointer.move(left + 200, top - 10)
        time.sleep(0.2)
        pointer.move(left + 200, top + 300)
        time.sleep(0.2)
        with pointer.held(SHIFT):
            sideways += wheel(2)
    check(f"so does each with Shift: {sideways}",
          len({tuple(step) for step in sideways}) == 1 and len(sideways[0]) == 1 and sideways[0][0].endswith("true"))
    check(f"each notch scrolls once and equally far, also after the pointer returns: {steps}",
          len({tuple(step) for step in steps}) == 1 and len(steps[0]) == 1)

    gpu = graphics_process()
    pointer.key(CTRL, NEXT)
    titled("busy")
    pointer.key(CTRL, SHIFT, ord("w"))
    titled("other")
    time.sleep(1)
    check("closing a page leaves the graphics process alone", len(gpu) == 1 and graphics_process() == gpu)

    def loads(name):
        return site.read_text().splitlines().count(f"loaded {name}")

    def comes_back(name, how):
        """The page loads again and has the keyboard, without a click."""
        before = loads(name)
        how()
        wait_for(f"{name} again", lambda: loads(name) > before, 10)
        titled(name)
        # The new page is there now, but has the keyboard only once the window has seen it.
        time.sleep(0.5)
        pointer.type("d")
        wait_for(f"typing in {name} after it came back", lambda: typed(name) == "d", 5)

    reload = lambda: pointer.key(CTRL, SHIFT, ord("r"))
    killed = kill_pages()
    time.sleep(1)
    screenshot("crashed")
    check("pages whose processes die take nothing else with them", len(killed) >= 2 and app.poll() is None and engine_runs())
    comes_back("other", reload)
    pointer.key(CTRL, PREVIOUS)
    titled("still")
    comes_back("still", reload)
    check("crashed pages come back with a reload, also one that was hidden", True)

    pointer.key(CTRL, PREVIOUS)
    pointer.key(CTRL, SHIFT, ord("w"))
    titled("titles")
    time.sleep(1)
    check("a page closed while it opens is gone", engine_runs() and "brief" not in shell_eval("global.display.focus_window.title"))
    engine = engine_process()
    pointer.type("x")
    time.sleep(3)
    titled("titles")
    check("a page that changes its title all the time harms nothing", engine_process() == engine)

    # By now the engine has run long enough to be started again by itself.
    comes_back("titles", lambda: os.kill(engine_process(), signal.SIGKILL))
    steps = wheel(2, "titles")
    check(f"the engine comes back by itself with the page, and the wheel counts at once: {steps}", len(steps[0]) == 1 and steps[0] == steps[1])
    pointer.type("q")
    titled("other")
    check("the tab of a page that closes itself goes too", engine_runs())
    app.kill()
    gone("kill -9")


CTRL, SHIFT, TAB, ENTER, ESCAPE, UP = 0xFFE3, 0xFFE1, 0xFF09, 0xFF0D, 0xFF1B, 0xFF52


def layout():
    """As it was saved last."""
    return json.loads(pathlib.Path(os.environ["XDG_STATE_HOME"], "knui/layout.json").read_text())


def server_list():
    """What this run's own server says of the terminal of each pane."""
    said = subprocess.run([APP.with_name("knui-server"), "list"], capture_output=True, text=True, timeout=10)
    return json.loads(said.stdout or "{}")


def programs():
    """The process of each pane's terminal."""
    states = {pane: terminal["state"] for pane, terminal in server_list().items()}
    return {pane: state["Running"]["pid"] for pane, state in states.items() if "Running" in state}


def activities():
    """What the agent in each terminal says it does."""
    return [(terminal["status"] or {}).get("activity") for terminal in server_list().values()]


def new_folder(name, **files):
    folder = K / ".local/r/h" / name
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir()
    for file, text in files.items():
        (folder / file).write_text(text)
    return folder


def terminal(pointer, folder, **env):
    """Opens a folder, and waits until its shell takes what is typed."""
    app = start("app", str(APP), str(folder), **env)
    wait_for("window", lambda: shell_eval("global.display.focus_window?.title"), 20)
    # GNOME makes the virtual keyboard at the first key, which the app then can't see: press Shift.
    pointer.key(SHIFT)
    wait_for("terminal", programs, 10)
    time.sleep(1.5)
    return app


def says(pointer, folder, command, file="said"):
    """What a command puts in a file, typed into the terminal with the keyboard."""
    (folder / file).unlink(missing_ok=True)
    pointer.type(f"{command} > {file}.new; mv {file}.new {file}")
    pointer.key(ENTER)
    wait_for(f"end of {command}", (folder / file).exists, 10)
    return (folder / file).read_text()


# Shows each key, and writes down when it came.
KEYS = """import os, time, tty
tty.setraw(0)
with open("keys", "w") as out:
    while (key := os.read(0, 1)) != b"\\4":
        print(time.monotonic_ns(), key.decode(), file=out, flush=True)
        os.write(1, key)
os.system("stty sane")
"""


def held_key(pointer, folder):
    """A key that is held down stops when it is released, so its repeats must not pile up."""
    pointer.type("python3 keys.py")
    pointer.key(ENTER)
    time.sleep(1)
    sent, begin = [], time.monotonic()
    letters = "".join(random.choices("abcdefghijklmnopqrstuvwxyz", k=200))
    for number, letter in enumerate(letters):
        time.sleep(max(0, begin + number * 0.03 - time.monotonic()))
        sent.append(time.monotonic_ns())
        for down in (True, False):
            pointer.send("NotifyKeyboardKeysym", "(ub)", ord(letter), down)
    time.sleep(2)
    pointer.key(CTRL, ord("d"))
    came = [line.split() for line in (folder / "keys").read_text().splitlines()]
    late = [(int(at) - sent) / 1e6 for (at, _), sent in zip(came, sent)]
    check(f"200 keys, one each 30 ms, all come in order, the last 20 after ms: {spread(late[-20:])}",
          "".join(letter for _, letter in came) == letters and statistics.median(late[-20:]) < 50)


def terminals(pointer):
    """Terminals in the window: how fast a key shows, a flood, selection, the clipboard and vi."""
    folder = new_folder("terminals", **{"keys.py": KEYS})
    app = terminal(pointer, folder)
    maximise()
    pointer.type("cat")
    pointer.key(ENTER)
    time.sleep(0.5)
    count_updates()
    time.sleep(1)
    updates()
    time.sleep(2)
    check("a still terminal causes no window updates", not updates())
    waits = []
    for letter in "the quick brown fox jumps over the lazy dog ":
        updates()
        at = time.monotonic_ns() / 1000
        pointer.key(ord(letter))
        time.sleep(random.uniform(0.08, 0.12))
        waits += [(t - at) / 1000 for t in updates()[:1]]
    check(f"{len(waits)} of 44 keys show, ms: {spread(waits)}", len(waits) == 44 and statistics.quantiles(waits, n=20)[-1] < 50)
    pointer.key(CTRL, ord("c"))
    held_key(pointer, folder)

    left, top = pane_corner()
    top += HEAD
    pointer.move(left + 60, top + 14)
    time.sleep(0.5)
    before = memory_mb()
    pointer.key(CTRL, ord("c"))
    pointer.type("clear; seq 2000000; touch flooded")
    updates()
    begin = time.time()
    pointer.key(ENTER)
    wait_for("end of the flood", (folder / "flooded").exists, 30)
    took = time.time() - begin
    frames = len(updates())
    time.sleep(0.5)
    screenshot("flood")
    check(f"2 million lines in {took:.1f} s at {frames / took:.0f} fps, memory MB: {before}, then {memory_mb()}, and {memory_mb("knui-server")} of the server", took < 10 and frames / took > 25)

    pointer.type("clear; yes")
    pointer.key(ENTER)
    time.sleep(2)
    begin = time.time()
    pointer.key(CTRL, ord("c"))
    pointer.type("touch stopped")
    pointer.key(ENTER)
    wait_for("shell after yes", (folder / "stopped").exists, 5)
    check(f"Ctrl+C ends an endless flood: {time.time() - begin:.1f} s, with the next command", True)

    pointer.type("clear; echo; echo copied words")
    pointer.key(ENTER)
    time.sleep(0.5)
    # The second row, in the second word.
    pointer.move(left + 6 + CELL[0] * 9, top + 6 + CELL[1] * 3 // 2)
    time.sleep(0.1)
    for _ in range(2):
        pointer.click()
    time.sleep(0.3)
    screenshot("selected")
    pointer.key(CTRL, SHIFT, ord("c"))
    time.sleep(0.5)
    pointer.type("printf %s ")
    pointer.key(CTRL, SHIFT, ord("v"))
    time.sleep(0.5)
    copied = says(pointer, folder, "")
    check(f"a double click selects a word, and it can be copied and pasted: {copied!r}", copied == "words")
    pointer.type("clear; echo; echo other words")
    pointer.key(ENTER)
    time.sleep(0.5)
    pointer.move(left + 6 + CELL[0] * 2, top + 6 + CELL[1] * 3 // 2)
    time.sleep(0.6)
    for _ in range(2):
        pointer.click()
    time.sleep(0.3)
    pointer.type("printf %s ")
    pointer.click(0x112)
    time.sleep(0.5)
    pasted = says(pointer, folder, "")
    check(f"the middle button pastes what is selected: {pasted!r}", pasted == "other")
    display = says(pointer, folder, "printf %s $WAYLAND_DISPLAY")
    check(f"programs get the display of the session: {display}", display == os.environ["WAYLAND_DISPLAY"])

    pointer.type("vi file")
    pointer.key(ENTER)
    time.sleep(1)
    pointer.type("ihello from vi")
    pointer.key(ESCAPE)
    screenshot("vi")
    pointer.type(":wq")
    pointer.key(ENTER)
    wait_for("vi's file", (folder / "file").exists, 5)
    check("vi edits a file", (folder / "file").read_text() == "hello from vi\n")
    app.kill()
    gone("kill -9")


def mark_colour(pixel):
    """By how it is tinted, as thin lines and quiet agents are paler."""
    red, green, blue = pixel
    return "blue" if blue - red > 50 else "yellow" if min(red, green) - blue > 25 else "green" if green - red > 40 else "red" if red - green > 50 else None


def agents_top():
    """Where the list of the agents begins in the window. Under it is the gear."""
    *_, height = window()
    return TOP + 32 + (height - TOP - 64 - 40) // 2 + 32


def marks():
    """The marks of the agents in the sidebar, from top to bottom, by colour. An idle one has none of these."""
    left, top, _, height = window()
    begin = agents_top()
    image = picture(left + SIDEBAR - 34, top + begin, 20, height - 40 - begin)
    data, stride, size = image.get_pixels(), image.get_rowstride(), image.get_n_channels()
    seen, last = [], -9
    for y in range(image.get_height()):
        for name in {mark_colour(data[y * stride + x * size:][:3]) for x in range(image.get_width())} - {None}:
            if y - last > 14 or seen[-1] != name:
                seen.append(name)
            last = y
    return seen


def steady_marks():
    """The marks, once GNOME can take screenshots."""
    seen = None

    def look():
        nonlocal seen
        seen = marks()
        return True
    wait_for("screenshot", look, 5)
    return seen


def picture(*area):
    """The pixels of a part of the screen."""
    path = str(OUT / "part.png")
    Gio.bus_get_sync(Gio.BusType.SESSION).call_sync("org.gnome.Shell", "/org/gnome/Shell/Screenshot", "org.gnome.Shell.Screenshot", "ScreenshotArea",
                                                  GLib.Variant("(iiiibs)", (*area, False, path)), None, 0, 5000, None)
    return GdkPixbuf.Pixbuf.new_from_file(path)


def click_at(pointer, x, y, button=0x110):
    pointer.move(x, y - 1)
    pointer.move(x, y)
    settled(0.3)
    pointer.click(button)
    settled(0.5)


def press_sign(pointer, number=1):
    """Presses a button in the bar of a page that saves no file, counted from the right."""
    left, top = page_corner()
    click_at(pointer, left + PANEL - 1 - 2 * GAP + 10 - 28 * number, top - BAR // 2)


def go_to(pointer, address):
    """Types an address into the bar of the page."""
    pointer.key(CTRL, SHIFT, ord("l"))
    settled(0.5)
    pointer.type(address)
    pointer.key(ENTER)


def pick_rename(pointer, x, y, meanwhile=lambda: None):
    """Picks the one thing that the menu of a tab or an agent offers."""
    click_at(pointer, x, y, 0x111)
    meanwhile()
    click_at(pointer, x + 60, y + 5 + 14)


def scripts(pointer):
    """Scripts start, use and end terminals with the window open or closed, and what the user sees and types in stays."""
    def ask(*words):
        said = subprocess.run([APP.with_name("knui-server"), *words], capture_output=True, text=True, timeout=30)
        if said.returncode:
            raise SystemExit(f"FAILED: {words}: {said.stderr}")
        return said.stdout

    # It asks for something once it got a text.
    agent = "say() { printf '\\033]7501;state=%s:app=stub\\007' $1; }; say idle; read -r text; say working; echo \"got $text\"; sleep 1; say blocked; cat"
    run = lambda name: json.loads(ask("run", "--name", name, "--cwd", str(work), "--", "sh", "-c", agent))
    names = lambda: [space["name"] for space in layout()["spaces"]]
    mine, work = new_folder("mine"), new_folder("work")
    for folder in mine, work:
        subprocess.run(["git", "init", "-q", folder], check=True)
    app = terminal(pointer, mine)
    run("issue-7")
    check(f"a script's terminal gets a space with the name of its folder: {soon(names, ['mine', 'work'])}", names() == ["mine", "work"])
    here = says(pointer, mine, "pwd").strip()
    check(f"what shows stays, with the keyboard: {here}", here == str(mine) and layout()["shown"] == 0)
    ask("send", "issue-7", "hello")
    ask("wait", "issue-7", "--timeout", "10")
    check("it reads what its text did", "got hello" in ask("read", "issue-7"))
    check(f"the sidebar tells that the agent needs the user: {soon(marks, ['yellow'])}", marks() == ["yellow"])
    run("issue-8")
    tabs = lambda: [len(space["tabs"]) for space in layout()["spaces"]]
    check(f"the next one in that folder is a tab beside it: {soon(tabs, [1, 2])}", tabs() == [1, 2])
    screenshot("two")
    ask("kill", "issue-7")
    ask("kill", "issue-8")
    check(f"their tabs close when a script ends them: {soon(names, ['mine'])}", names() == ["mine"])
    here = says(pointer, mine, "pwd").strip()
    check("and the keyboard is still in the shell", here == str(mine))
    close_window()
    gone("quit")
    run("issue-9")
    app = start("app", str(APP))
    check(f"what a script started with the window closed is there at the next start: {soon(names, ['mine', 'work'], 20)}", names() == ["mine", "work"])
    ask("kill", "issue-9")
    check(f"and closes too: {soon(names, ['mine'])}", names() == ["mine"])
    app.kill()
    gone("kill -9")


def tabs(pointer):
    """The window's own parts: tabs and panes close with the mouse, groups fold, the sidebar hides, and the top moves the window."""
    say = "while read state; do printf '\\033]7501;state=%s\\007' $state; done"
    first, second = new_folder("first", say=say), new_folder("second", say=say)
    subprocess.run(["git", "init", "-q", "-b", "fix/tabs", second], check=True)
    app = terminal(pointer, first)
    app.kill()
    gone("kill -9")
    app = start("app", str(APP), str(second), f"{SITE}/page/still")
    wait_for("second space", lambda: len(programs()) == 2, 10)
    time.sleep(2)
    pointer.type("sh say")
    pointer.key(ENTER)
    pointer.type("working")
    pointer.key(ENTER)
    pointer.key(CTRL, SHIFT, ord("d"))
    wait_for("third terminal", lambda: len(programs()) == 3, 5)
    time.sleep(1)
    pointer.type("sh say")
    pointer.key(ENTER)
    pointer.type("blocked")
    pointer.key(ENTER)
    wait_for("both marks", lambda: marks() == ["yellow", "blue"], 5)
    left, top, width, height = window()
    pointer.move(left + 700, top + 400)
    time.sleep(0.5)
    screenshot("tabs")
    agents = top + agents_top()
    click_at(pointer, left + 100, agents + 4 + 16)
    # The one with the keyboard shows also in a closed group.
    # Below it comes the other group.
    click_at(pointer, left + 100, agents + 4 + 32 + 1 + 36 + 1 + 16)
    check(f"groups fold, but not the agent on screen: {marks()}", marks() == ["yellow"])
    screenshot("folded")
    click_at(pointer, left + 100, agents + 4 + 16)

    called = lambda: layout()["spaces"][1]["tabs"][0].get("name")
    in_list, in_tab = (left + 100, agents + 4 + 32 + 1 + 18), (left + SIDEBAR + GAP + 60, top + TOP // 2)
    named = []
    for name, end in ("from the list", ENTER), ("not this", ESCAPE), (None, ENTER):
        pick_rename(pointer, *in_list)
        if name:
            pointer.type(name)
        else:
            pointer.key(0xFF08)
        settled(0.3)
        screenshot(f"agent-{len(named)}")
        pointer.key(end)
        time.sleep(0.5)
        named.append(soon(called, None if name is None else "from the list"))
    check(f"the menu of an agent renames its tab: {named}", named == ["from the list", "from the list", None])

    shown_agent = programs()[max(programs(), key=int)]

    def says(state):
        """The shown agent says this without the keyboard, and moves to that group."""
        with open(f"/proc/{shown_agent}/fd/0", "w") as terminal:
            terminal.write(f"\033]7501;state={state}\007")
        wait_for(state, lambda: state.title() in activities(), 5)
        settled(0.5)

    def rename_agent(name, change, wanted):
        """Types a name in the list, and goes on after the change. Returns what the tab is called, once it is as wanted."""
        says("blocked")
        pick_rename(pointer, *in_list)
        pointer.type(name)
        change()
        settled(1)
        screenshot(f"agent-{name}")
        pointer.type("done")
        pointer.key(ENTER)
        return soon(called, wanted)

    toggle = lambda: click_at(pointer, left + 20, top + TOP // 2)
    named = [rename_agent("moved", lambda: says("done"), "moveddone"), rename_agent("hidden", toggle, "hidden")]
    toggle()
    check(f"typing goes on when the agent moves in the list, and ends with the sidebar: {named}", named == ["moveddone", "hidden"])
    end_agent = lambda: subprocess.run(["pkill", "-KILL", "-P", str(shown_agent)], check=True)

    def goes_on(name):
        """Whether the tab is called this, and the agent's terminal has the keyboard. Starts the agent again."""
        file = pathlib.Path(second) / f"after-{name}"
        pointer.type(f"touch {file.name}; sh say")
        pointer.key(ENTER)
        pointer.type("blocked")
        pointer.key(ENTER)
        wait_for("the agent again", lambda: "Blocked" in activities(), 5)
        return called() == name and file.exists()
    rename_agent("ended", end_agent, "endeddone")
    check(f"when the agent ends, typing goes on in the tab: {called()}", goes_on("endeddone"))
    pick_rename(pointer, *in_list, end_agent)
    pointer.type("late")
    pointer.key(ENTER)
    soon(called, "late")
    check(f"also when it ends before the pick: {called()}", goes_on("late"))
    pick_rename(pointer, *in_tab)
    pointer.type("typed")
    pick_rename(pointer, *in_list)
    pointer.key(ENTER)
    time.sleep(1)
    check(f"a field takes the place of another, and keeps the name typed there: {called()}", called() == "typed" and len(layout()["spaces"]) == 2)
    pick_rename(pointer, *in_tab)
    pointer.key(0xFF08)
    pointer.key(ENTER)
    settled(0.5)
    branch = picture(left + 150, top + TOP + 32 + 4 + 33, 90, 32)
    subprocess.run(["git", "-C", second, "symbolic-ref", "HEAD", "refs/heads/main"], check=True)
    # The app looks when a program does something.
    pointer.type("blocked")
    pointer.key(ENTER)
    follows = lambda: picture(left + 150, top + TOP + 32 + 4 + 33, 90, 32).get_pixels() != branch.get_pixels()
    check("a space shows its branch, and follows it", soon(follows, True))

    # Under the pointer the icon of a tab is a button.
    count = lambda: [len(space["tabs"]) for space in layout()["spaces"]]
    pointer.key(CTRL, SHIFT, ord("t"))
    wait_for("fourth terminal", lambda: len(programs()) == 4, 5)
    check(f"tabs: {soon(count, [1, 2])}", count() == [1, 2])
    shown = left + SIDEBAR + GAP
    pointer.move(shown + 60, top + TOP // 2)
    settled(0.5)
    screenshot("hovered")
    shown_tab = lambda: layout()["spaces"][1]["shown"]
    pointer.key(CTRL, 0xFF56)
    check("Ctrl+PageDown shows the next tab, and then the first one", soon(shown_tab, 0) == 0)
    pointer.key(CTRL, 0xFF56)
    soon(shown_tab, 1)
    settled(1)
    # The shown tab is the last, and 96 wide, as its name is short.
    x, y = plus(shown, left + panel_side() - GAP - 30)
    click_at(pointer, x + 4 - 96 + 14, y)
    check("the button on a tab closes it", soon(count, [1, 1]) == [1, 1])
    click_at(pointer, left + panel_side() - GAP - 16, top + TOP + HEAD // 2)
    wait_for("closed pane", lambda: len(programs()) == 2, 5)
    check("the button on a pane closes it", True)
    pointer.key(CTRL, SHIFT, ord("t"))
    wait_for("another tab", lambda: len(programs()) == 3, 5)
    click_at(pointer, shown + 60, top + TOP // 2, 0x112)
    wait_for("closed tab", lambda: len(programs()) == 2, 5)
    check("a middle click closes a tab with its program", soon(count, [1, 1]) == [1, 1])

    def rename(name, end=lambda: pointer.key(ENTER)):
        """Types a name for the shown tab, and says what it is called after the end."""
        pick_rename(pointer, *in_tab)
        if name:
            pointer.type(name)
        else:
            pointer.key(0xFF08)
        settled(0.3)
        screenshot(f"renaming-{name[:3]}")
        end()
        settled(0.5)
        written = lambda: file.read_text() if (file := pathlib.Path(second) / "after-renaming").exists() else ""
        before = written()
        pointer.type("echo >> after-renaming")
        pointer.key(ENTER)
        soon(written, before + "\n")
        time.sleep(0.5)
        return layout()["spaces"][1]["tabs"][0].get("name")

    def end_with_page():
        pointer.key(CTRL, SHIFT, ord("b"))
        settled(1)
        pointer.key(CTRL, SHIFT, ord("w"))
        # Else the page that was there before has the keyboard.
        click_at(pointer, left + 700, top + 400)

    def end_after_neighbour():
        wait_for("the end of the first pane", lambda: len(programs()) == 2, 10)
        time.sleep(1)
        pointer.type(" two")
        pointer.key(ENTER)

    named = [rename("fix login"), rename("not this", lambda: pointer.key(ESCAPE)),
             rename("by a press", lambda: click_at(pointer, left + 700, top + 400)), rename("by a page", end_with_page)]
    screenshot("renamed")
    check(f"the menu of a tab renames it: {named}", named == ["fix login", "fix login", "by a press", "by a page"])
    pointer.type("sleep 6; exit")
    pointer.key(ENTER)
    pointer.key(CTRL, SHIFT, ord("d"))
    wait_for("a pane beside it", lambda: len(programs()) == 3, 5)
    named = rename("one of", end_after_neighbour)
    check(f"typing goes on when the first pane of the tab closes: {named}", named == "one of two")
    named = rename("")
    check(f"without a name it is called what is in it: {named}", named is None)
    lines = len((pathlib.Path(second) / "after-renaming").read_text())
    check(f"the terminal has the keyboard again each time: {lines}", lines == 6)

    third = new_folder("third")
    subprocess.run(["git", "init", "-q", "-b", "main", third], check=True)
    (pathlib.Path(third) / "inside").mkdir()

    names = lambda: [space["name"] for space in layout()["spaces"]]

    def go(folder):
        """Goes there with the shell."""
        pointer.type(f"cd {folder}")
        pointer.key(ENTER)
    go(third)
    named = [soon(names, ["first", "third"])]
    go("inside")
    time.sleep(1.5)
    named.append(names())
    check(f"a space follows its shell to another project, but not to a folder inside it: {named}", named == [["first", "third"]] * 2)
    screenshot("moved")
    pointer.key(CTRL, SHIFT, ord("t"))
    wait_for("a tab there", lambda: len(programs()) == 3, 5)
    time.sleep(0.5)
    opened = os.readlink(f"/proc/{programs()[max(programs(), key=int)]}/cwd")
    check(f"a new tab opens there: {opened}", opened == str(third))
    pointer.key(CTRL, SHIFT, ord("w"))
    wait_for("the tab closed", lambda: len(programs()) == 2, 5)

    def new_space(act):
        """What a new space is called, where its shell is, and whether it shows. Then it closes again."""
        count = len(programs())
        act()
        wait_for("new space", lambda: len(programs()) == count + 1, 5)
        time.sleep(1)
        cwd = os.readlink(f"/proc/{programs()[max(programs(), key=int)]}/cwd")
        seen = names(), cwd, layout()["shown"]
        screenshot("new-space")
        pointer.type("exit")
        pointer.key(ENTER)
        wait_for("closed space", lambda: len(programs()) == count, 5)
        return seen
    press_plus = lambda: click_at(pointer, left + SIDEBAR - 8 - 12, top + TOP + 16)
    seen = [new_space(act) for act in (press_plus, lambda: pointer.key(CTRL, SHIFT, ord("n")))]
    check(f"the + of the spaces and its keys open one where the shell is, with the keyboard: {seen}",
          seen == [(["first", "third", "third"], str(third / "inside"), 2)] * 2)
    # The server looks where a program is after it wrote something.
    pointer.type("sh -c 'cd /usr; echo there; exec sleep 100'")
    pointer.key(ENTER)
    time.sleep(1.5)
    seen = new_space(press_plus)
    check(f"or where the program in front is: {seen}", seen == (["first", "third", "usr"], "/usr", 2))
    pointer.key(CTRL, ord("c"))
    go(second)
    named = soon(names, ["first", "second"])
    check(f"and it comes back: {named}", named == ["first", "second"])
    settled(1)
    screenshot("page")
    click_at(pointer, left + panel_side() + GAP + 14, top + TOP // 2)
    in_panel = lambda: layout()["spaces"][1]["panel"]
    soon(lambda: in_panel()["open"], False)
    shown = in_panel()
    check(f"a page has a tab in the panel with such a button, and the panel closes with its last tab: {shown}", not shown["views"] and not shown["open"])
    pane = pane_corner()
    click_at(pointer, left + 20, top + TOP // 2)
    screenshot("hidden")
    click_at(pointer, left + 20, top + TOP // 2)
    check("the sidebar hides and comes back", pane_corner() == pane)
    pointer.move(left + width // 2, top + TOP // 2)
    time.sleep(0.3)
    pointer.send("NotifyPointerButton", "(ib)", 0x110, True)
    for step in range(1, 11):
        pointer.move(left + width // 2 + step * 10, top + TOP // 2 + step * 10)
        time.sleep(0.03)
    pointer.send("NotifyPointerButton", "(ib)", 0x110, False)
    settled(0.5)
    moved = window()
    check(f"the top moves the window: {moved[0] - left}, {moved[1] - top}", moved[0] - left > 50 and moved[1] - top > 50)

    left, top, _, _ = moved
    # Its first program is gone while the other runs.
    pointer.type("true | sleep 100")
    pointer.key(ENTER)
    time.sleep(1)
    lines = [top + TOP + 32 + 4 + 33 * at + 16 for at in range(2)]
    shown = []
    for at, line in enumerate(lines):
        click_at(pointer, left + 8 + 8 + 8, line)
        shown.append(soon(lambda: layout()["shown"], at))
    check(f"a press on the letter of a space shows it: {shown}, {names()}", shown == [0, 1] and len(names()) == 2)
    deed(pointer, 1, "Close space")
    # Closing a space takes a moment, also when it should not.
    time.sleep(1)
    screenshot("closing")
    check(f"closing a space with a program asks first: {names()}", names() == ["first", "second"])
    pointer.key(ESCAPE)
    pointer.key(ENTER)
    time.sleep(1)
    check(f"and Escape keeps it: {names()}", names() == ["first", "second"] and len(programs()) == 2)
    deed(pointer, 1, "Close space", held=2)
    check(f"an Enter that is held from the menu ends nothing: {names()}", names() == ["first", "second"] and len(programs()) == 2)
    # The app looks 20 times a second whether Enter is up again.
    time.sleep(0.2)
    pointer.key(ENTER)
    wait_for("closed space", lambda: len(programs()) == 1, 5)
    check(f"and Enter ends it: {soon(names, ['first'])}", names() == ["first"])
    pointer.type("sleep 100 &")
    pointer.key(ENTER)
    time.sleep(1)
    deed(pointer, 0, "Close space")
    time.sleep(1)
    screenshot("closing-job")
    check(f"a program in the background counts too: {names()}", names() == ["first"])
    pointer.key(ESCAPE)
    pointer.type("kill %1")
    pointer.key(ENTER)
    time.sleep(1)
    deed(pointer, 0, "Close space")
    wait_for("last space", lambda: not programs(), 5)
    check(f"a space with waiting shells closes at once: {soon(names, [])}", names() == [])
    screenshot("none")
    _, _, width, height = window()
    # Below the line that says what a space is.
    middle = left + (SIDEBAR + width) // 2, top + (TOP + height) // 2 + 14
    seen = new_space(lambda: click_at(pointer, *middle))
    # The home folder of the tests is in the repository of Knui.
    check(f"without a space, one opens in the home folder: {seen}", seen == ([K.name], os.environ["HOME"], 0))
    bottom = top + agents_top() - 32
    count = (bottom - top - TOP - 32) // 33 + 2
    for number in range(count):
        press_plus()
        wait_for("one more space", lambda: len(layout()["spaces"]) == number + 1, 5)
    settled(1)
    screenshot("many")
    click_at(pointer, left + 100, bottom - 4 - 16)
    time.sleep(1)
    check(f"the last of {count} spaces is in sight at once: {layout()['shown']}", layout()["shown"] == count - 1)
    app.kill()
    gone("kill -9")


def drag(pointer, x, y, far, down=0):
    """Pulls something sideways with the mouse, and perhaps down."""
    pointer.move(x, y)
    settled(0.5)
    pointer.send("NotifyPointerButton", "(ib)", 0x110, True)
    for step in range(1, 11):
        pointer.move(x + step * far // 10, y + step * down // 10)
        time.sleep(0.03)
    pointer.send("NotifyPointerButton", "(ib)", 0x110, False)
    settled(0.5)


# Says what it does, and writes down what it gets, up to Ctrl+D.
AGENT = """import os, pathlib, tty
tty.setraw(0)
here = pathlib.Path(__file__).parent
print(f"\\033]2;The {here.name}\\007\\033[?2004h\\033]7501;state=idle\\007", end="", flush=True)
(here / "pid").write_text(str(os.getpid()))
with open(here / "got", "wb", 0) as got:
    while (some := os.read(0, 4096)) != b"\\4":
        got.write(some)
print("\\033[?2004l", end="")
"""


def changes(pointer):
    """The list of what changed in the repository: files open to their lines, and it follows the work."""
    folder = new_folder("changes", old="same\n" * 30, **{"long.rs": "1\n"})
    git = lambda *words: subprocess.run(["git", "-C", folder, "-c", "user.name=a", "-c", "user.email=a@example.com",
                                         "-c", "commit.gpgsign=false", *words], check=True, capture_output=True)
    git("init", "-b", "main")
    git("add", "-A")
    git("commit", "-m", "first")
    git("checkout", "-b", "work")
    (folder / "done.rs").write_text("/* A comment that\n   goes on. */\n#[derive(Debug)]\nstruct Done<'a> { name: &'a str }\n\nfn done(count: usize) -> bool {\n\tlet said = format!(\"{count}\\n\");\n\tsaid.len() > 1 && true // enough\n}\n")
    git("add", "-A")
    git("commit", "-m", "second")
    (folder / "old").write_text("same\n" * 14 + "changed " * 40 + "\n" + "same\n" * 15)
    (folder / "long.rs").write_text("".join(f"let line_{n}: usize = count(\"words\", {n}) + 1; // more words\n" for n in range(10_000)))
    app = terminal(pointer, folder)
    maximise()
    pointer.key(CTRL, SHIFT, ord("g"))
    settled(1.5)
    left, top, width, height = window()
    begin = left + panel_side()
    screenshot("offers")
    # GNOME makes the virtual mouse at the first move, and loses a press that follows too soon.
    pointer.move(begin - 100, top + 300)
    time.sleep(1)
    click_at(pointer, begin + PANEL // 2, top + TOP + (height - TOP) // 2 - 9)
    wait_for("list", lambda: layout()["spaces"][0]["panel"]["views"] == ["Changes"], 5)
    settled(1)
    screenshot("list")
    # The heading, then files of 28.
    file = lambda at: (begin + 200, top + TOP + 32 + 28 * at + 14)
    colour = lambda x, y: tuple(picture(x, y, 1, 1).get_pixels()[:3])
    count_updates()
    time.sleep(1)
    updates()
    time.sleep(6)
    check(f"a list in sight, read again and again, causes no window updates: {len(updates())}", not updates())
    # Under the two files and the next heading.
    done = (begin + 200, file(2)[1] + 32)
    click_at(pointer, *done)
    settled(1)
    screenshot("colours")

    def has_keyword():
        """Whether the sixth line, that of the function, starts in the colour of a keyword."""
        code = picture(begin + 60, done[1] + 14 + 16 * 5, 24, 16)
        step, code = code.get_n_channels(), code.get_pixels()
        pixels = [code[at:at + 3] for at in range(0, len(code) - 2, step)]
        return any(b > g + 40 and r > g + 15 for r, g, b in pixels)
    check("a keyword has its colour", soon(has_keyword, True))
    # Five lines, one of them empty and one with a tab, down to the end of the last.
    start = (begin + 61, done[1] + 14 + 16 * 3 + 8)
    lines = (folder / "done.rs").read_text().splitlines()
    pointer.type("cat > copied")
    pointer.key(ENTER)
    drag(pointer, *start, PANEL - 100, 64)
    # As an agent does it.
    (folder / "zz").write_text("new\n")
    time.sleep(4)
    screenshot("selected")
    pointer.key(CTRL, ord("c"))
    pointer.key(CTRL, SHIFT, ord("v"))
    time.sleep(0.5)
    pointer.key(ENTER)
    pointer.key(CTRL, ord("d"))
    copied = says(pointer, folder, "cat copied")
    # So that the files are where they were.
    for name in ("copied", "said", "zz"):
        (folder / name).unlink()
    time.sleep(4)
    check(f"what is selected stays so while files change, and Ctrl+C copies it as it is in the file: {copied!r}", copied == "\n".join(lines[3:8]) + "\n")
    pointer.type("sleep 60")
    pointer.key(ENTER)
    drag(pointer, *start, PANEL - 100, 64)
    pointer.key(CTRL, ord("c"))
    pointer.key(CTRL, ord("c"))
    here = says(pointer, folder, "echo here").strip()
    check(f"the next Ctrl+C ends the program in the terminal: {here}", here == "here")
    pointer.type("sleep 60")
    pointer.key(ENTER)
    drag(pointer, *start, PANEL - 100, 64)
    pointer.type("x")
    pointer.key(CTRL, ord("c"))
    here = says(pointer, folder, "echo here").strip()
    check(f"and so does one after another key: {here}", here == "here")

    def offered(row, meanwhile=lambda: None):
        """Selects the five lines, and picks one of what a right click on them offers."""
        drag(pointer, *start, PANEL - 100, 64)
        click_at(pointer, *start, 0x111)
        screenshot(f"offer-{row}")
        meanwhile()
        click_at(pointer, start[0] + 60, start[1] + 5 + row)
    (folder / "said").unlink()
    time.sleep(4)
    away = new_folder("agent", agent=AGENT)
    # So that something else was copied last.
    drag(pointer, *start, 40)
    pointer.key(CTRL, ord("c"))
    pointer.type(f"cat > {away / 'copied'}")
    pointer.key(ENTER)
    offered(14)
    pointer.key(CTRL, SHIFT, ord("v"))
    time.sleep(0.5)
    pointer.key(ENTER)
    pointer.key(CTRL, ord("d"))
    copied = soon(lambda: (away / "copied").read_text(), "\n".join(lines[3:8]) + "\n")
    check(f"a right click on a selection copies it too: {copied!r}", copied == "\n".join(lines[3:8]) + "\n")
    # An agent in another tab, which takes what it gets as real ones do.
    pointer.key(CTRL, SHIFT, ord("t"))
    time.sleep(2)
    pointer.type(f"python3 {away / 'agent'}")
    pointer.key(ENTER)
    wait_for("agent", (away / "got").exists, 10)
    time.sleep(1)
    pointer.key(CTRL, 0xFF55)
    settled(1)
    shown_tab = lambda: layout()["spaces"][0]["shown"]
    before = shown_tab()
    offered(28 + 9 + 14)
    wait_for("code", lambda: b"201~" in (away / "got").read_bytes(), 5)
    pointer.type("why?")
    got = soon(lambda: (away / "got").read_bytes().endswith(b"why?") and (away / "got").read_text(newline=""), None, 1)
    screenshot("sent")
    code = "".join(f"{line}\r" for line in ["```diff", *(f"+{line}" for line in lines[3:8]), "```"])
    wanted = f"\033[200~ {folder}/done.rs:4-8 (as committed)\r{code}\033[201~why?"
    check(f"or sends it to the agent, which then has the keyboard: {before}, {shown_tab()}, {got!r}", got == wanted and [before, shown_tab()] == [0, 1])
    # Another one after it. Now the menu has a heading, then the title of each.
    other = new_folder("other", agent=AGENT)
    pointer.key(CTRL, SHIFT, ord("t"))
    time.sleep(2)
    pointer.type(f"python3 {other / 'agent'}")
    pointer.key(ENTER)
    wait_for("other agent", (other / "got").exists, 10)
    time.sleep(1)
    pointer.key(CTRL, 0xFF55)
    pointer.key(CTRL, 0xFF55)
    settled(1)
    before = shown_tab()
    offered(28 + 9 + 28 + 28 + 14)
    wait_for("code", lambda: b"201~" in (other / "got").read_bytes(), 5)
    got = [(it / "got").read_text(newline="") for it in (away, other)]
    check(f"of two agents, the one that was picked gets it: {before}, {shown_tab()}, {got!r}", got == [wanted, wanted.removesuffix("why?")] and [before, shown_tab()] == [0, 2])
    pointer.key(CTRL, ord("d"))
    time.sleep(1)
    pointer.key(CTRL, SHIFT, ord("w"))
    settled(1)
    pointer.key(CTRL, 0xFF55)
    settled(1)

    def end_agent():
        os.kill(int((away / "pid").read_text()), signal.SIGKILL)
        time.sleep(1)
    offered(28 + 9 + 14, end_agent)
    settled(1)
    screenshot("ended")
    check(f"one that ends while the menu is open gets nothing, and neither does its shell: {shown_tab()}", shown_tab() == 0)
    pointer.key(CTRL, 0xFF56)
    settled(1)
    pointer.key(CTRL, SHIFT, ord("w"))
    settled(1)
    offered(28 + 9 + 14)
    pointer.key(ESCAPE)
    here = says(pointer, folder, "echo here").strip()
    (folder / "said").unlink()
    time.sleep(4)
    check(f"without an agent the code goes nowhere: {here}", here == "here")
    click_at(pointer, *done)
    settled(1)
    click_at(pointer, *file(1))
    settled(1)
    screenshot("open")

    def has_both():
        lines = [colour(begin + PANEL - 20, y) for y in range(file(1)[1] + 14, file(1)[1] + 300, 8)]
        return any(r > g + 4 for r, g, _ in lines) and any(g > r + 4 for r, g, _ in lines)
    check("a file opens to its lines, removed ones red and added ones green", soon(has_both, True))
    before = picture(begin + 10, top + TOP + 32, PANEL - 40, 28 * 2).get_pixels()
    (folder / "another").write_text("new\n")
    time.sleep(4)
    screenshot("another")
    check("a new file shows by itself", picture(begin + 10, top + TOP + 32, PANEL - 40, 28 * 2).get_pixels() != before)
    click_at(pointer, *file(1))
    settled(1.5)
    screenshot("long")
    pointer.move(begin + PANEL // 2, top + height // 2)
    time.sleep(1)
    smooth(pointer)
    before = picture(begin + 10, top + TOP + 200, PANEL - 40, 400).get_pixels()
    scroll_for(pointer, 2)
    settled(0.5)
    screenshot("scrolled")
    check("other lines show after that", picture(begin + 10, top + TOP + 200, PANEL - 40, 400).get_pixels() != before)
    here = says(pointer, folder, "echo here").strip()
    check(f"the terminal still has the keys: {here}", here == "here")
    pointer.type("cat > copied")
    pointer.key(ENTER)
    middle = top + height // 2
    click_at(pointer, begin + 80, middle)
    scroll_for(pointer, 2)
    settled(0.5)
    with pointer.held(SHIFT):
        click_at(pointer, begin + 80, middle)
    screenshot("far")
    # With all that selected. Rune looks at each selected line for each frame, so not as fast as before.
    smooth(pointer, 3)
    pointer.key(CTRL, ord("c"))
    pointer.key(CTRL, SHIFT, ord("v"))
    time.sleep(3)
    pointer.key(ENTER)
    pointer.key(CTRL, ord("d"))
    copied = says(pointer, folder, "cat copied").splitlines()
    whole = (folder / "long.rs").read_text().splitlines()
    first = next((at for at, line in enumerate(whole) if len(copied) > 1 and line == copied[1]), None)
    check(f"a selection over lines out of sight is copied as a whole: {len(copied)} lines",
          first is not None and len(copied) > 200 and copied[1:-1] == whole[first:first + len(copied) - 2])
    git("add", "-A")
    git("commit", "-m", "third")
    time.sleep(4)
    screenshot("committed")
    git("checkout", "main")
    time.sleep(4)
    screenshot("nothing")
    kill(app)
    gone("kill -9")


def panel(pointer, site):
    """The panel at the right, its menu and that of the tabs. Its pull requests and issues come from a program in gh's place: they follow the branch, and open as pages."""
    folder, programs_folder = new_folder("repository"), new_folder("programs")
    subprocess.run(["git", "init", "-q", "-b", "fix/tabs", folder], check=True)
    log, gh, settings = folder / "asked", programs_folder / "gh", K / ".local/r/h/.bash_profile"
    gh.write_text(f"""#!/bin/sh
for word; do case $word in branch=*) echo "$PWD $word" >> {log};; esac; done
[ -e {folder}/broken ] && echo "no network" >&2 && exit 1
cat {K}/tests/github.json
""")
    (programs_folder / "pi").write_text(f"#!/bin/sh\npwd > {folder}/started\nexec sleep 100\n")
    for program in ("gh", "pi"):
        (programs_folder / program).chmod(0o755)
    # As with mise and others: only a shell knows where the programs are.
    # What it leaves running must not hold up the panel.
    settings.write_text(f"echo hello; sleep 60 & export PATH={programs_folder}:/usr/bin:/bin\n")
    asked = lambda: log.read_text().splitlines() if log.exists() else []
    app = terminal(pointer, folder)
    left, top, width, height = window()
    begin = left + panel_side()
    views = lambda: [view if isinstance(view, str) else "Page" for view in layout()["spaces"][0]["panel"]["views"]]
    in_panel = lambda: plus(begin + 4, left + width - GAP - BUTTONS - 60)
    # Beside the button of the panel.
    in_tabs = left + width - GAP - BUTTONS - 24 - 4 - 12, top + TOP // 2
    # GNOME makes the virtual mouse at the first move, and loses a press that follows too soon.
    pointer.move(begin - 100, top + 300)
    time.sleep(1)

    click_at(pointer, *in_tabs)
    lit = []
    for number in range(2):
        x, y = in_tabs[0] - 90, in_tabs[1] + 12 + 4 + 5 + 28 * number + 14
        pointer.move(x, y)
        settled(0.5)
        # Between the names and the keys, in each line.
        lines = [picture(x, in_tabs[1] + 12 + 4 + 5 + 28 * line + 14, 1, 1).get_pixels()[:3] for line in range(2)]
        lit.append(sum(lines[number]) > sum(lines[1 - number]))
    check(f"the line under the pointer is highlighted: {lit}", all(lit))
    screenshot("menu")
    pointer.key(ESCAPE)
    settled(0.5)
    here = says(pointer, folder, "echo here").strip()
    check(f"Escape closes a menu, and the terminal has the keys again: {here}", here == "here" and len(programs()) == 1)
    pick(pointer, in_tabs, 0, -60)
    wait_for("second terminal", lambda: len(programs()) == 2, 5)
    click_at(pointer, *in_tabs)
    for key in (0xFF54, 0xFF54, ENTER):
        pointer.key(key)
    wait_for("agent", (folder / "started").exists, 5)
    check("the + of the tabs opens a terminal, or an agent in the folder of the space",
          (folder / "started").read_text().strip() == str(folder) and soon(lambda: len(layout()["spaces"][0]["tabs"]), 3) == 3)
    settled(1)
    screenshot("agent")
    for _ in range(2):
        pointer.key(CTRL, SHIFT, ord("w"))
        settled(0.5)
    wait_for("one terminal", lambda: len(programs()) == 1, 5)
    titled("bash")

    pointer.key(CTRL, SHIFT, ord("g"))
    time.sleep(1.5)
    screenshot("offers")
    check("GitHub is not asked while no list shows", not asked())
    click_at(pointer, begin + PANEL // 2, top + TOP + (height - TOP) // 2 + 27)
    wait_for("question", lambda: asked() == [f"{folder} branch=fix/tabs"], 8)
    time.sleep(1)

    def side():
        """Where the panel's line is: it is lighter than what is around it."""
        start = left + SIDEBAR + GAP + 100
        row = picture(start, top + TOP - 4, width - SIDEBAR - GAP - 100, 1)
        pixels = [tuple(row.get_pixels()[x * row.get_n_channels():][:3]) for x in range(row.get_width())]
        return next((x for x, pixel in enumerate(pixels) if pixel == (0x36, 0x3A, 0x4F)), 0) + start
    screenshot("pulls")
    check("an empty panel offers a list, which asks once, for the branch of the folder", len(asked()) == 1)
    row = top + TOP + 32 + 22
    first_tab = begin + GAP + 50, top + TOP // 2
    for _ in range(2):
        click_at(pointer, begin + 150, row)
        titled("pull-12")
        click_at(pointer, *first_tab)
        titled("bash")
    click_at(pointer, begin + 150, row + 45)
    titled("pull-7")
    pointer.key(CTRL, SHIFT, ord("w"))
    titled("pull-12")
    check(f"a pull request opens as a page, and only once: {views()}", views() == ["Pulls", "Page"])

    # The page is a window above the app's, which the menu has to cover.
    settled(1)
    click_at(pointer, *in_panel())
    screenshot("over")
    pointer.key(ESCAPE)
    settled(0.5)
    pointer.key(CTRL, SHIFT, ord("l"))
    settled(0.5)
    pointer.type(f"{SITE}/page/typed")
    pointer.key(ENTER)
    titled("typed")
    x, y = in_panel()
    for how, end in {"Escape": lambda: pointer.key(ESCAPE), "a second press on the +": lambda: click_at(pointer, x, y),
                     "a press elsewhere": lambda: click_at(pointer, x + 150, y + 400)}.items():
        before = len(site.read_text().splitlines())
        click_at(pointer, x, y)
        pointer.type("m")
        time.sleep(0.3)
        lost = len(site.read_text().splitlines()) == before
        end()
        settled(0.5)
        pointer.type("k")
        time.sleep(0.5)
        heard = [line for line in site.read_text().splitlines()[before:] if line.startswith("typed typed ")]
        check(f"a menu takes the keys, and after {how} the page has them again: {heard}", lost and len(heard) == 1 and heard[0].endswith("k"))
    click_at(pointer, x, y)
    pointer.key(CTRL, SHIFT, ord("b"))
    wait_for("new page", lambda: len(views()) == 3, 5)
    pointer.key(ESCAPE)
    settled(0.5)
    pointer.key(CTRL, SHIFT, ord("w"))
    titled("typed")
    check("the keys that a menu shows work in it", views() == ["Pulls", "Page"])
    pick(pointer, in_panel(), 3)
    wait_for("issues", lambda: views() == ["Pulls", "Page", "Issues"], 5)
    titled("bash")
    screenshot("issues")
    check("the + of the panel opens issues, also over a page", True)
    click_at(pointer, begin + 150, row)
    titled("issue-3")
    check("an issue opens as a page", views() == ["Pulls", "Page", "Issues", "Page"])

    click_at(pointer, *first_tab)
    titled("bash")
    subprocess.run(["git", "-C", folder, "symbolic-ref", "HEAD", "refs/heads/other"], check=True)
    pointer.type("true")
    pointer.key(ENTER)
    wait_for("question for the other branch", lambda: asked()[-1].endswith("branch=other"), 6)
    time.sleep(3)
    check(f"another branch is asked for once: {len(asked())}", len(asked()) == 2)
    (folder / "broken").touch()
    before = len(asked())
    click_at(pointer, left + width - GAP - 24 - 4 - 12 - BUTTONS, top + TOP // 2)
    soon(lambda: len(asked()), before + 1)
    time.sleep(2)
    screenshot("broken")
    check(f"a press reads the lists again: {len(asked()) - before}", len(asked()) == before + 1)

    drag(pointer, begin - 4, top + 400, -100)
    line = side()
    check(f"dragging its side over a terminal makes it wider: {begin - line}", abs(begin - line - 100) <= 2)
    drag(pointer, begin - 104, top + 400, 100)
    pick(pointer, in_panel(), 0)
    settled(0.5)
    pointer.type(f"{SITE}/page/new")
    pointer.key(ENTER)
    titled("new")
    check("the + of the panel opens a page, and takes its address", True)
    settled(1)
    # The page has the keyboard, and takes it back as soon as it may, which would end the drag.
    drag(pointer, begin - 4, top + 400, 100)
    line = side()
    screenshot("narrower")
    check(f"dragging its side over a page makes it narrower: {line - begin}", abs(line - begin - 100) <= 2)
    drag(pointer, begin + 96, top + 400, 400)
    line = side()
    screenshot("narrowest")
    pick(pointer, plus(line + 4, left + width - GAP - BUTTONS - 28), 1)
    titled("bash")
    toggle = left + width - GAP - BUTTONS - 12, top + TOP // 2
    click_at(pointer, *toggle)
    check(f"in a panel of {left + width - line} the buttons keep their place", soon(lambda: layout()["spaces"][0]["panel"]["open"], False) is False)
    click_at(pointer, *toggle)
    drag(pointer, line - 4, top + 400, -700)
    line = side()
    screenshot("widest")
    check(f"{WORK} stay for the panes: {line - left - SIDEBAR}", abs(line - left - SIDEBAR - WORK) <= 2)
    drag(pointer, line - 4, top + 400, begin - line)

    click_at(pointer, *first_tab)
    titled("bash")
    before = len(asked())
    pointer.type("cd /")
    pointer.key(ENTER)
    time.sleep(3)
    screenshot("nowhere")
    check("a folder outside of a repository is not asked for", len(asked()) == before)
    pointer.key(CTRL, SHIFT, ord("g"))
    settled(0.5)
    screenshot("closed")
    subprocess.run(["git", "-C", folder, "symbolic-ref", "HEAD", "refs/heads/third"], check=True)
    pointer.type(f"cd {folder}")
    pointer.key(ENTER)
    time.sleep(3)
    check("GitHub is not asked once the panel is closed", len(asked()) == before)
    kept = layout()
    app.kill()
    gone("kill -9")
    app = start("app", str(APP))
    titled("bash", 20)
    check("the panel's tabs outlive the app", layout() == kept)
    app.kill()
    gone("kill -9")


def notices(pointer):
    """Notifications of agents: only while the window is not in front, one for each agent, and a click shows it."""
    def shown():
        return json.loads(json.loads('"' + shell_eval("JSON.stringify(Main.messageTray.getSources().flatMap("
                                                      "source => source.notifications.map(one => [one.title, one.body])))") + '"'))

    def is_front():
        return shell_eval("global.display.focus_window?.wm_class") == "knui"

    def say(*states, ends=1000):
        """The program in the shown terminal says these, one a second, after two seconds, and ends some seconds later."""
        started = folder / "started"
        started.unlink(missing_ok=True)
        said = "; ".join(f"sleep 1; printf '\\033]7501;state={state}\\007'" for state in states)
        (folder / "say").write_text(f"touch started; printf '\\033]0;Agent <1>\\007'; sleep 1; {said}; sleep {ends}")
        pointer.type("sh say")
        pointer.key(ENTER)
        wait_for("agent", started.exists, 5)

    def stop():
        pointer.key(CTRL, ord("c"))
        time.sleep(0.5)

    def minimise():
        shell_eval("global.display.focus_window.minimize()")
        wait_for("no window in front", lambda: not is_front(), 5)

    def come_back():
        shell_eval("global.display.list_all_windows().find(window => window.wm_class == 'knui').activate(global.get_current_time())")
        wait_for("window in front", is_front, 5)
        time.sleep(0.5)
    folder = new_folder("notices")
    app = terminal(pointer, folder)
    say("blocked")
    time.sleep(3)
    check(f"no notification with the window in front: {shown()}", shown() == [])
    stop()
    say("working", "blocked")
    minimise()
    time.sleep(1)
    check(f"none for an agent that works: {shown()}", shown() == [])
    wait_for("notification", shown, 5)
    check(f"one for an agent that needs an answer: {shown()}", shown() == [["Agent <1>", "Needs an answer · notices"]])
    come_back()
    check(f"it goes when the user comes back: {shown()}", shown() == [])
    stop()
    say("blocked", "working", "done", "working")
    minimise()
    seen = []
    until = time.time() + 7
    while time.time() < until:
        now = [said for _, said in shown()]
        if seen[-1:] != [now]:
            seen.append(now)
        time.sleep(0.1)
    check(f"it follows what the agent does: {seen}",
          [now for now in seen if now] == [["Needs an answer · notices"], ["Done · notices"]] and seen[-1] == [])
    come_back()
    stop()
    # The agent is in the first tab, and a second one is on screen.
    say("working", "working", "working", "done")
    first = layout()["spaces"][0]["tabs"][0]["focused"]
    pointer.key(CTRL, SHIFT, ord("t"))
    wait_for("second terminal", lambda: len(programs()) == 2, 5)
    minimise()
    wait_for("notification", shown, 10)
    time.sleep(1)
    screenshot("banner", whole=True)
    before = layout()["spaces"][0]
    pointer.move(1900, 100)
    pointer.move(1902, 100)
    time.sleep(0.5)
    pointer.click()
    try:
        wait_for("window in front", is_front, 5)
    except SystemExit:
        # GNOME loses the first press of the virtual mouse.
        pointer.click()
        wait_for("window in front", is_front, 5)
    time.sleep(0.7)
    after = layout()["spaces"][0]
    check(f"a click shows its agent, and the notification goes: tab {before['shown']} to {after['shown']}, {shown()}",
          (before["shown"], after["shown"]) == (1, 0) and after["tabs"][0]["focused"] == first and shown() == [])
    screenshot("clicked")
    stop()
    say("blocked", ends=2)
    minimise()
    wait_for("notification", shown, 5)
    wait_for("end of the notification", lambda: not shown(), 5)
    check("a question goes when its agent ends", True)
    come_back()
    say("working", "working", "working", "working", "done")
    pointer.key(CTRL, SHIFT, ord("b"))
    pointer.type(f"{SITE}/page/still")
    pointer.key(ENTER)
    wait_for("page", page_processes, 5)
    left, top = page_corner()
    pointer.move(left + 100, top + 300)
    pointer.click()
    time.sleep(6)
    states = activities()
    check(f"no notification while the user is in a page: {shown()}, {states}", shown() == [] and "Done" in states)
    pointer.key(CTRL, SHIFT, ord("j"))
    time.sleep(0.5)
    stop()
    corner = window()
    pick_rename(pointer, corner[0] + SIDEBAR + GAP + 60, corner[1] + TOP // 2)
    pointer.type("fix login")
    pointer.key(ENTER)
    time.sleep(0.5)
    say("working", "working", "working", "done")
    pointer.move(left + 100, top + 300)
    pointer.click()
    other = start("other", sys.executable, "-c", "import gi; gi.require_version('Gtk', '4.0'); from gi.repository import Gtk\n"
                  "app = Gtk.Application(); app.connect('activate', lambda app: Gtk.ApplicationWindow(application=app, title='other').present()); app.run()")
    wait_for("other window", lambda: shell_eval("global.display.focus_window?.title") == "other", 5)
    wayland = shell_eval("global.display.focus_window.get_client_type()")
    wait_for("notification", shown, 8)
    check(f"one while the user is in another program's window (type {wayland}), with a page open here: {shown()}",
          len(shown()) == 1 and wayland == "0")
    check(f"it has the name that the user gave the tab: {shown()}", shown() == [["fix login", "Done · notices"]])
    other.kill()
    come_back()
    check(f"it goes, also when the page gets the keyboard: {shown()}", shown() == [])
    screenshot("named")
    app.kill()
    gone("kill -9")


def open_settings(pointer):
    """Opens the dialog with the gear. Returns where it begins on screen."""
    left, top, width, height = window()
    click_at(pointer, left + 8 + 12, top + height - 20)
    return left + (width - 800) // 2, top + (height - 600) // 2


def pick_theme(pointer, dialog, number):
    """Presses a theme in the open dialog. There are four in a row, and the 13 dark ones come first."""
    group, at = (1, number - 13) if number > 12 else (0, number)
    x, y = dialog
    row = y + 20 + 24 + (at // 4) * 73 + group * (4 * 73 + 38)
    click_at(pointer, x + 160 + 20 + 148 * (at % 4) + 70, row + 25)


# Behind everything, a pane, and the red of terminals.
THEMES = {"catppuccin-macchiato": ["1e2030", "24273a", "ed8796"], "tokyo-night": ["16161e", "1a1b26", "f7768e"], "github-light": ["f6f8fa", "ffffff", "cf222e"]}


# Answers instead of the services, and never says what the sign-in was.
CURL = """#!/usr/bin/python3
import json, pathlib, sys
here = pathlib.Path(__file__).parent
name = next(name for name in ("anthropic", "chatgpt", "opencode") if name in sys.argv[-1])
fits = json.loads((here / "headers").read_text())[name] == sys.stdin.read()
with open(here / "log", "a") as log:
    print(json.dumps([name, fits, sys.argv[1:]]), file=log)
print((here / name).read_text(), end="")
"""


def usage(pointer):
    """The card with what is left of the plans, with made-up sign-ins and services."""
    home, fake = pathlib.Path(os.environ["HOME"]), new_folder("services", curl=CURL)
    (fake / "curl").chmod(0o755)
    now, log = time.time(), fake / "log"
    zulu = lambda hours: time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(now + hours * 3600 + 30))
    sign_ins = {
        ".claude/.credentials.json": {"claudeAiOauth": {"accessToken": "made-up-claude", "refreshToken": "made-up-other", "expiresAt": (now + 3600) * 1000}},
        ".codex/auth.json": {"tokens": {"access_token": "made-up-codex", "account_id": "made-up-account"}},
        ".pi/agent/auth.json": {"opencode-go": {"type": "api", "key": "made-up-pi"}},
    }
    bearer = "Authorization: Bearer made-up-"
    (fake / "headers").write_text(json.dumps({
        "anthropic": f"{bearer}claude\nanthropic-beta: oauth-2025-04-20\n",
        "chatgpt": f"{bearer}codex\nChatGPT-Account-Id: made-up-account\n",
        "opencode": f"{bearer}pi\n",
    }))
    for name, said in {
        "anthropic": {"five_hour": {"utilization": 92, "resets_at": f"{zulu(2)}.123456+00:00"}, "seven_day": {"utilization": 83.4, "resets_at": f"{zulu(80)}+00:00"}},
        "chatgpt": {"rate_limit": {"primary_window": {"used_percent": 0, "reset_at": now + 5 * 3600, "limit_window_seconds": 18000}, "secondary_window": {"used_percent": 100, "reset_at": now + 600, "limit_window_seconds": 604800}}},
        "opencode": {"usage": {"rolling": {"percent": 20, "resetsAt": f"{zulu(1)}Z"}, "weekly": {"percent": 45, "resetsAt": f"{zulu(48)}Z"}, "monthly": {"percent": 70, "resetsAt": f"{zulu(500)}Z"}}},
    }.items():
        (fake / name).write_text(f"{json.dumps(said)}\n200 ")
    asked = lambda: [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
    names = lambda: sorted(name for name, _, _ in asked())

    def sign_in(kept):
        for file, text in sign_ins.items():
            (home / file).unlink(missing_ok=True)
            if file in kept:
                (home / file).parent.mkdir(parents=True, exist_ok=True)
                (home / file).write_text(json.dumps(text))

    def opened():
        # GNOME makes the virtual mouse when it is first used, which loses a first press.
        pointer.move(1900, 990)
        time.sleep(1)
        app = terminal(pointer, folder, PATH=f"{fake}:{os.environ['PATH']}")
        press()
        return app

    def press():
        left, top, _, height = window()
        click_at(pointer, left + 8 + 24 + 4 + 12, top + height - 20)

    def seen():
        """Which of red and yellow the card has, or None if it is not there."""
        left, top, _, height = window()
        area = picture(left + 8 + 20, top + height - 40 - 420, SIDEBAR, 420)
        data, wide, step = area.get_pixels(), area.get_rowstride(), area.get_n_channels()
        colours = {data[y * wide + x * step:][:3].hex() for y in range(area.get_height()) for x in range(area.get_width())}
        return [name for name, colour in {"red": "ed8796", "yellow": "eed49f"}.items() if colour in colours]

    folder = new_folder("plans")
    sign_in([])
    app = opened()
    screenshot("signed out")
    check(f"without a sign-in nothing is asked: {asked()}", asked() == [])
    pointer.key(ESCAPE)
    pointer.type("touch escaped")
    pointer.key(ENTER)
    check("Escape closes the card and gives the keys back", soon((folder / "escaped").exists, True))
    kill(app)

    sign_in(sign_ins)
    app = opened()
    all_three = ["anthropic", "chatgpt", "opencode"]
    check(f"each service is asked once: {soon(names, all_three)}", names() == all_three)
    colours = soon(seen, ["red", "yellow"])
    settled(1)
    screenshot("limits")
    check(f"with its own sign-in, which is no argument: {asked()}", all(fits for _, fits, _ in asked()) and "made-up" not in str(asked()))
    safe = lambda said: said[:4] == ["-q", "--silent", "--proto", "=https"] and not {"-L", "--location", "-v", "--verbose"} & set(said)
    check("without the user's own curl settings, only with https, and to no other address", all(safe(said) for _, _, said in asked()))
    check(f"what is nearly used up has another colour: {colours}", colours == ["red", "yellow"])
    press()
    was = soon(seen, [])
    press()
    check(f"the gauge closes the card and opens it again with what it had: {was}, {seen()}", was == [] and seen() == ["red", "yellow"])
    time.sleep(1)
    check(f"without asking again within a minute: {names()}", names() == all_three)
    press()
    pointer.key(CTRL, SHIFT, ord("b"))
    pointer.type(f"{SITE}/page/still")
    pointer.key(ENTER)
    wait_for("page", page_processes, 5)
    time.sleep(1)
    press()
    was = soon(seen, ["red", "yellow"])
    left, top, width, height = window()
    click_at(pointer, left + width - 100, top + height // 2)
    check(f"a press on a page closes it: {was}, {soon(seen, [])}", was == ["red", "yellow"] and seen() == [])
    kill(app)

    log.unlink()
    sign_ins[".claude/.credentials.json"]["claudeAiOauth"]["expiresAt"] = (now - 60) * 1000
    sign_in(sign_ins)
    (fake / "chatgpt").write_text('{"error": "made-up-secret"}\n429 30')
    (fake / "opencode").write_text("\n401 ")
    app = opened()
    soon(names, ["chatgpt", "opencode"])
    settled(1)
    screenshot("problems")
    check(f"a sign-in that is too old is not sent: {names()}", names() == ["chatgpt", "opencode"])
    kill(app)
    sign_in([])


def themes(pointer):
    """The theme of the settings, in the window and in terminals."""
    config = pathlib.Path(os.environ["XDG_CONFIG_HOME"], "knui/config.toml")
    folder = new_folder("colours", red="clear; printf '\\033[41m%2000s\\033[0m\\n'\n")
    pixel = lambda x, y: bytes(picture(x, y, 1, 1).get_pixels()[:3]).hex()

    def colours():
        left, top, _, _ = window()
        # At the right of the settings, which cover the middle.
        pane = left + SIDEBAR + GAP + 950
        return [pixel(left + 3, top + 100), pixel(pane, top + 500), pixel(pane, top + TOP + 28 + 60)]

    app = terminal(pointer, folder)
    pointer.type("sh red")
    pointer.key(ENTER)
    seen = soon(colours, THEMES["catppuccin-macchiato"])
    check(f"without settings it has the first theme: {seen}", seen == THEMES["catppuccin-macchiato"] and not config.exists())
    # GNOME makes the virtual mouse when it is first used, which loses a first press.
    pointer.move(1900, 990)
    time.sleep(1)
    dialog = open_settings(pointer)
    # Between the sections and the edge, where nothing else is.
    in_dialog = lambda: pixel(dialog[0] + 80, dialog[1] + 400)
    screenshot("settings")
    check(f"the gear opens the settings: {in_dialog()}", in_dialog() == "24273a")
    pick_theme(pointer, dialog, 14)
    seen = soon(colours, THEMES["github-light"])
    screenshot("picked")
    check(f"a theme there changes the window and the terminal that runs: {seen}", seen == THEMES["github-light"])
    check(f"and it is saved: {config.read_text()}", config.read_text() == 'theme = "github-light"\n')
    check(f"while the dialog stays: {in_dialog()}", in_dialog() == "ffffff")
    pointer.key(ESCAPE)
    pointer.type("touch escaped")
    pointer.key(ENTER)
    check("Escape closes it and gives the keys back", soon((folder / "escaped").exists, True))
    kill(app)
    app = terminal(pointer, folder)
    seen = soon(colours, THEMES["github-light"])
    check(f"it is still there after a restart: {seen}", seen == THEMES["github-light"])
    dialog = open_settings(pointer)
    was = in_dialog()
    config.write_text('theme = "tokyo-night"  # mine\n')
    seen = soon(colours, THEMES["tokyo-night"])
    screenshot("edited")
    check(f"an edited file changes them too: {seen}", seen == THEMES["tokyo-night"])
    seen = was, soon(in_dialog, "1a1b26")
    check(f"and the open dialog: {seen}", seen == ("ffffff", "1a1b26"))
    # It runs since the last theme.
    was = programs()
    pick_theme(pointer, dialog, 14)
    seen = soon(colours, THEMES["github-light"])
    check(f"a pick keeps the comments and the programs: {config.read_text()}", seen == THEMES["github-light"] and config.read_text() == 'theme = "github-light"  # mine\n' and programs() == was)
    RIGHT = 0xFF53
    said = []
    # Also over the end, to the first one.
    for name in ("gruvbox-light", "rose-pine-dawn", "solarized-light", "catppuccin-macchiato"):
        pointer.key(RIGHT)
        said.append(soon(config.read_text, f'theme = "{name}"  # mine\n') == f'theme = "{name}"  # mine\n')
    pointer.key(UP)
    seen = soon(config.read_text, 'theme = "solarized-light"  # mine\n')
    check(f"the arrows take the next one and the one before: {said}, {seen}", all(said) and "solarized-light" in seen)
    config.chmod(0o400)
    pick_theme(pointer, dialog, 14)
    seen = soon(colours, THEMES["github-light"])
    settled(0.5)
    screenshot("not saved")
    config.chmod(0o600)
    check(f"what can't be saved still counts: {seen}", seen == THEMES["github-light"] and "solarized-light" in config.read_text())
    # Beside the dialog.
    click_at(pointer, dialog[0] + 800 + 100, dialog[1] + 300)
    pointer.type("touch pressed")
    pointer.key(ENTER)
    check("a press elsewhere closes it too", soon((folder / "pressed").exists, True))
    config.write_text('theme = "nope"\n')
    bar = lambda: pixel(right_side() - 40, window()[1] + TOP + 12)
    seen = soon(bar, "f6f8fa"), colours()[0]
    screenshot("typo")
    check(f"with a wrong name the last theme stays, and a line over the pane says why: {seen}", seen == ("f6f8fa", "f6f8fa"))
    kill(app)
    app = terminal(pointer, folder)
    screenshot("unknown")
    left, top, width, _ = window()
    seen = pixel(left + 3, top + 100), pixel(left + width - 40, top + TOP + 12)
    check(f"with an unknown theme it has the first one, and a line over the pane says so: {seen}", seen == ("1e2030", "1e2030"))
    # The panel, which leaves the dialog less room.
    pointer.key(CTRL, SHIFT, ord("g"))
    settled(1)
    open_settings(pointer)
    screenshot("beside the panel")
    pointer.key(RIGHT)
    seen = soon(config.read_text, 'theme = "catppuccin-mocha"\n')
    check(f"beside the panel the arrows work too: {seen}", "catppuccin-mocha" in seen)
    pointer.key(ESCAPE)
    pointer.type("exit")
    pointer.key(ENTER)
    settled(2)
    open_settings(pointer)
    screenshot("no space")
    pointer.key(RIGHT)
    seen = soon(config.read_text, 'theme = "catppuccin-frappe"\n')
    check(f"and without a space: {seen}", "catppuccin-frappe" in seen)


def deed(pointer, space, name, held=0):
    """Picks what a right click on a space offers, with the mouse, or with Enter that is held for so many seconds."""
    left, top, _, _ = window()
    folder = pathlib.Path(layout()["spaces"][space]["folder"])
    # That one of a worktree is a file. The folders of the tests are in the repository of Knui.
    git = next(git for git in (folder / ".git" for folder in (folder, *folder.parents)) if git.exists())
    # A line is before what closes.
    down = {"New worktree": 0, "Open worktree": 28, "Remove worktree": 65, "Close space": 93 if git.is_file() else 65}
    x, y = left + 60, top + TOP + 32 + 4 + 33 * space + 16
    click_at(pointer, x, y, 0x111)
    screenshot(f"menu-{'worktree' if git.is_file() else 'space'}")
    at = x + 60, y + 5 + down[name] + 14
    if not held:
        return click_at(pointer, *at)
    pointer.move(*at)
    settled(0.3)
    with pointer.held(ENTER):
        time.sleep(held)


def in_repository(pointer):
    """Opens a space of a folder and one of a repository, for what a right click on a space offers."""
    first, second = new_folder("first"), new_folder("second")
    git = lambda *words: subprocess.run(["git", "-C", second, *words], check=True, capture_output=True, text=True).stdout
    git("init", "-q", "-b", "main")
    for name, value in ("user.name", "a"), ("user.email", "a@example.com"), ("commit.gpgsign", "false"):
        git("config", name, value)
    git("commit", "-q", "--allow-empty", "-m", "first")
    trees = K / ".local/r/h/.knui"
    shutil.rmtree(trees, ignore_errors=True)
    trees /= "worktrees/second"
    app = start("app", str(APP), str(first), str(second))
    wait_for("shells", lambda: len(programs()) == 2)
    # GNOME makes the virtual mouse at the first move, and loses a press that follows too soon.
    pointer.move(1900, 1000)
    pointer.key(ESCAPE)
    time.sleep(1.5)
    names = lambda: [space["name"] for space in layout()["spaces"]]

    def open_other(space, pick):
        """Opens the worktree that `pick` chooses in the list for a space."""
        deed(pointer, space, "Open worktree")
        settled(1)
        now = lambda: (names(), layout()["shown"])
        before = now()
        pick()
        soon(lambda: now() != before, True)
        settled(1.5)
        return now()

    return app, git, trees, names, functools.partial(deed, pointer), open_other


def worktrees(pointer):
    """Worktrees that open from the menu of a space, and what goes wrong with that."""
    app, git, trees, names, deed, open_other = in_repository(pointer)
    first, second = (K / ".local/r/h" / name for name in ("first", "second"))
    left, top, _, _ = window()
    deed(1, "Open worktree")
    settled(1)
    screenshot("only")
    pointer.key(ESCAPE)
    deed(1, "New worktree")
    settled(0.5)
    screenshot("new")
    pointer.type("no good")
    screenshot("typed")
    pointer.key(ENTER)
    time.sleep(1.5)
    screenshot("failed")
    check(f"git says why there is no worktree: {names()}", names() == ["first", "second"] and not trees.exists())
    pointer.key(ESCAPE)
    pointer.type("touch escape")
    pointer.key(ENTER)
    wait_for("keys back in the terminal", lambda: (first / "escape").exists(), 5)
    deed(1, "New worktree")
    click_at(pointer, left + SIDEBAR + 40, top + TOP + 100)
    pointer.type("touch press")
    pointer.key(ENTER)
    wait_for("keys back in the terminal", lambda: (first / "press").exists(), 5)
    check("Escape and a press beside the dialog give the keys back to the terminal", True)
    deed(1, "New worktree")
    pointer.type("fix/login")
    pointer.key(ENTER)
    wait_for("space of the worktree", lambda: len(programs()) == 3, 10)
    soon(lambda: layout()["shown"], 2)
    settled(1)
    screenshot("made")
    space = layout()["spaces"][-1]
    branch = subprocess.run(["git", "-C", space["folder"], "branch", "--show-current"], check=True, capture_output=True, text=True).stdout.strip()
    check(f"a new worktree opens as a space, with its branch: {names()}, {space['folder']}, {branch}",
          names() == ["first", "second", "fix-login"] and space["folder"] == str(trees / "fix-login") and branch == "fix/login" and layout()["shown"] == 2)

    # While git works, the user hides the dialog and types another branch: that stays, and what went wrong shows too.
    hook = second / ".git/hooks/post-checkout"
    hook.write_text("#!/bin/sh\nsleep 6\nseq 1 40 >&2\necho no install >&2\nexit 1\n")
    hook.chmod(0o755)
    deed(1, "New worktree")
    pointer.type("slow")
    pointer.key(ENTER)
    settled(0.5)
    screenshot("works")
    pointer.key(ESCAPE)
    deed(1, "New worktree")
    pointer.type("typed ")
    wait_for("space of the slow worktree", lambda: len(programs()) == 4, 10)
    settled(1)
    screenshot("both")
    hook.unlink()
    pointer.key(CTRL, SHIFT, ord("w"))
    wait_for("closed space of the slow worktree", lambda: len(programs()) == 3, 5)
    check(f"a hook that fails doesn't hide its worktree: {names()}", names() == ["first", "second", "fix-login"] and (trees / "slow/.git").exists())
    screenshot("hook")
    bar = lambda: bytes(picture(left + SIDEBAR + 20, top + TOP + 80, 200, 28).get_pixels())
    was = bar()
    click_at(pointer, right_side() - 16 - 15, top + TOP + 4 + 80)
    settled(0.5)
    check("what git said is in a line over the panes until OK", bar() != was)
    screenshot("hidden")
    deed(1, "New worktree")
    pointer.key(CTRL, SHIFT, ord("t"))
    wait_for("new terminal", lambda: len(programs()) == 4, 5)
    settled(1)
    pointer.type("exit")
    pointer.key(ENTER)
    wait_for("keys in the new terminal", lambda: len(programs()) == 3, 5)
    check("a shortcut takes the field for a branch away", True)
    deed(2, "Close space")
    wait_for("closed space", lambda: len(programs()) == 2, 5)
    check(f"the menu of a space closes it: {names()}", names() == ["first", "second"])
    three = ["first", "second", "fix-login"]

    def with_keys():
        screenshot("list")
        pointer.key(0xFF54)
        settled(0.3)
        screenshot("chosen")
        pointer.key(ENTER)

    def with_mouse():
        _, _, wide, high = window()
        # The first line of the list is in the middle of the window, but for half a dialog.
        click_at(pointer, left + wide // 2, top + high // 2 - 240 + 16 + 16 + 10 + 32 + 10 + 22)

    def typed():
        pointer.type("fix")
        settled(0.3)
        screenshot("filtered")
        pointer.key(ENTER)
    opened = [open_other(1, with_keys), open_other(2, with_mouse), open_other(1, typed)]
    check(f"a worktree that is there opens too, and only once: {opened}", opened == [(three, 2), (three, 1), (three, 2)])
    app.kill()
    gone("kill -9")

    app = start("app", str(APP), str(new_folder("third")))
    wait_for("fourth shell", lambda: len(programs()) == 4, 10)
    settled(1)
    deed(1, "New worktree")
    pointer.type("other")
    pointer.key(ENTER)
    wait_for("fifth shell", lambda: len(programs()) == 5, 10)
    settled(1)
    screenshot("nested")
    every = ["first", "second", "fix-login", "third", "other"]
    now = lambda: every[layout()["shown"]]

    def line(number, x=60):
        """Clicks a line of the spaces, and says which space shows then."""
        left, top, _, _ = window()
        click_at(pointer, left + x, top + TOP + 32 + 4 + 33 * number + 16)
        settled(0.7)
        return now()

    seen = names(), [line(at) for at in range(5)]
    check(f"worktrees are under their repository, whenever they were opened: {seen}", seen == (every, ["first", "second", "fix-login", "other", "third"]))
    ways = []
    for key in (0xFF55, 0xFF55, 0xFF56, 0xFF56, 0xFF56):
        pointer.key(CTRL, SHIFT, key)
        settled(0.7)
        ways.append(now())
    check(f"the keys for the next space follow that order: {ways}", ways == ["other", "fix-login", "other", "third", "first"])
    seen = [line(1, 256 - 8 - 8 - 6), line(2), line(3)]
    screenshot("folded")
    check(f"an arrow folds them: {seen}", seen == ["first", "third", "third"])
    pointer.key(CTRL, SHIFT, 0xFF55)
    settled(0.7)
    screenshot("folded-shown")
    seen = now(), line(2), line(3), line(1, 256 - 8 - 8 - 6), line(3)
    check(f"but the shown one stays in sight: {seen}", seen == ("other", "other", "third", "third", "other"))

    # A page would cover the dialog.
    pointer.key(CTRL, SHIFT, ord("b"))
    pointer.type(f"{SITE}/page/still")
    pointer.key(ENTER)
    wait_for("page", page_processes, 5)
    time.sleep(1)
    left, top, _, high = window()
    middle = lambda: bytes(picture(left + SIDEBAR + 20, top + high // 2 - 60, 200, 120).get_pixels())
    was = middle()
    deed(1, "New worktree")
    settled(0.5)
    screenshot("beside")
    seen = middle() != was
    click_at(pointer, right_side() - 100, top + high // 2)
    settled(0.5)
    pointer.type("touch stray")
    pointer.key(ENTER)
    time.sleep(0.5)
    stray = [folder for folder in (second, *trees.iterdir()) if (folder / "stray").exists()]
    check(f"the dialog is beside a page, and a press on that closes it and gives it the keyboard: {stray}", seen and middle() == was and not stray)
    app.kill()
    gone("kill -9")


def removal(pointer):
    """A worktree from the first to the last day, by mouse and keyboard only."""
    app, git, trees, names, deed, open_other = in_repository(pointer)
    tree, two = trees / "fix-login", ["first", "second"]

    deed(1, "New worktree")
    pointer.type("fix/login")
    pointer.key(ENTER)
    wait_for("space of the worktree", lambda: len(programs()) == 3, 10)
    settled(1)
    deed(2, "Close space")
    wait_for("closed space", lambda: len(programs()) == 2, 5)
    check(f"closing its space keeps a worktree: {names()}", names() == two and tree.exists())
    check(f"and it opens again: {open_other(1, lambda: (pointer.type('fix'), pointer.key(ENTER)))}", names() == [*two, "fix-login"])
    pointer.type("echo .env > .gitignore; echo secret > .env; sleep 100")
    pointer.key(ENTER)
    time.sleep(1)
    deed(2, "Remove worktree")
    time.sleep(1)
    screenshot("asks")
    before = programs()
    pointer.key(ESCAPE)
    pointer.key(ENTER)
    time.sleep(1)
    check(f"Escape keeps a worktree with its program: {names()}", programs() == before and len(names()) == 3 and (tree / ".env").exists())
    deed(2, "Remove worktree")
    time.sleep(1)
    (tree / "late").write_text("nobody has heard of this")
    pointer.key(ENTER)
    wait_for("question again, with a new shell", lambda: len(programs()) == 3 and programs() != before, 10)
    time.sleep(1)
    screenshot("again")
    check(f"nothing goes that the question had not: {names()}", (tree / "late").exists() and (tree / ".env").exists())
    # The word at the end of the dialog.
    left, top, wide, high = window()
    click_at(pointer, left + wide // 2 + 105, top + high // 2 + 91)
    wait_for("removed worktree", lambda: not tree.exists(), 10)
    soon(names, two)
    settled(1)
    screenshot("removed")
    left_over = git("worktree", "list", "--porcelain").count("worktree "), git("branch", "--list", "fix/login").strip()
    check(f"the word for Enter deletes the folder and closes the space, and the branch stays: {names()}, {left_over}",
          names() == two and len(programs()) == 2 and left_over == (1, "fix/login"))
    app.kill()
    gone("kill -9")


def spaces(pointer):
    """Spaces, tabs and splits: they and their programs outlive the app, and agents show what they do."""
    say = "while read state; do printf '\\033]7501;state=%s\\007' $state; done"
    first, second = new_folder("first", say=say), new_folder("second", say=say)
    app = terminal(pointer, first)
    pointer.key(CTRL, SHIFT, ord("d"))
    wait_for("second terminal", lambda: len(programs()) == 2, 5)
    time.sleep(1)
    here = says(pointer, first, "pwd").strip()
    check("a split has a shell of its own, in the folder of the space", here == str(first))
    # A page beside it has the keyboard from the first key on, also while it opens and after it crashed.
    pointer.key(CTRL, SHIFT, ord("b"))
    pointer.type(f"{SITE}/page/still")
    pointer.key(ENTER)
    pointer.type("touch wrong; ")
    wait_for("page", page_processes, 5)
    time.sleep(1)
    for pid in page_processes():
        os.kill(pid, signal.SIGKILL)
    time.sleep(1)
    screenshot("crashed")
    pointer.type("touch wrong")
    pointer.key(ENTER)
    pointer.key(CTRL, SHIFT, ord("r"))
    wait_for("page again", page_processes, 5)
    time.sleep(1)
    pointer.type("touch wrong")
    pointer.key(ENTER)
    # X11 would give the keys to the page under the pointer.
    left, top = pane_corner()
    pointer.move(right_side() - 100, top + 300)
    pointer.key(CTRL, SHIFT, ord("j"))
    time.sleep(0.5)
    beside = says(pointer, first, "echo beside").strip()
    check(f"a terminal gets the keys, also with the pointer over a page: {beside}", beside == "beside")
    pointer.move(left + 100, top + 300)
    time.sleep(0.5)
    pointer.move(right_side() - 100, top + 300)
    time.sleep(0.5)
    still = says(pointer, first, "echo still").strip()
    check(f"a page doesn't take the keyboard when the pointer comes over it: {still}", still == "still")
    pointer.click()
    time.sleep(0.5)
    pointer.type("touch wrong")
    pointer.key(ENTER)
    pointer.key(CTRL, SHIFT, ord("w"))
    time.sleep(0.5)
    back = says(pointer, first, "echo right").strip()
    check(f"a page keeps the keyboard, and gives it back when it closes: {back}", back == "right" and not (first / "wrong").exists())

    pointer.key(CTRL, SHIFT, ord("t"))
    wait_for("third terminal", lambda: len(programs()) == 3, 5)
    other = subprocess.run([APP, second], capture_output=True, text=True, timeout=10)
    check("a second knui says so and quits", other.returncode != 0 and "open already" in other.stderr)
    app.kill()
    gone("kill -9")

    before, running = layout(), programs()
    app = start("app", str(APP), str(second), f"{SITE}/page/still")
    wait_for("fourth terminal", lambda: len(programs()) == 4, 10)
    check("after kill -9 and a restart the terminals run on", running.items() <= programs().items())
    check("and the layout is the same", layout()["spaces"][:1] == before["spaces"])
    time.sleep(2)

    def shows(state, *wanted):
        """What a program in the shown terminal says of itself must show in the list."""
        pointer.type(state)
        pointer.key(ENTER)
        seen = None

        def right():
            nonlocal seen
            seen = marks()
            return seen == list(wanted)
        try:
            wait_for(state, right, 8)
        except SystemExit:
            screenshot("marks")
            check(f"{state} shows {seen}, not {wanted}", False)
    pointer.type("sh say")
    pointer.key(ENTER)
    shows("working", "blue")
    shows("done", "green")
    pointer.key(CTRL, SHIFT, 0xFF56)
    time.sleep(1)
    pointer.type("sh say")
    pointer.key(ENTER)
    shows("blocked", "yellow", "green")
    check("agents show in the list, the most urgent first, and the others after them", True)

    left, top = pane_corner()
    width = right_side() - left
    pointer.key(CTRL, 0xFF55)
    time.sleep(1)
    middle = left + width // 2
    # GNOME makes the virtual mouse at the first move, and loses a press that follows too soon.
    pointer.move(middle - 100, top + 300)
    time.sleep(1)
    pointer.move(middle, top + 300)
    time.sleep(0.2)
    pointer.send("NotifyPointerButton", "(ib)", 0x110, True)
    for step in range(1, 11):
        pointer.move(middle - step * width // 40, top + 300)
        time.sleep(0.02)
    pointer.send("NotifyPointerButton", "(ib)", 0x110, False)
    time.sleep(0.5)
    share = layout()["spaces"][0]["tabs"][0]["root"]["Split"]["share"]
    check(f"the line between two panes moves with the mouse: {share:.2f}", abs(share - 0.25) < 0.01)
    screenshot("split")

    pointer.key(CTRL, ord("c"))
    for left_over in (3, 2):
        pointer.type("exit")
        pointer.key(ENTER)
        wait_for(f"{left_over} terminals", lambda: len(programs()) == left_over, 5)
        time.sleep(0.5)
    pointer.key(CTRL, SHIFT, ord("w"))
    wait_for("1 terminal", lambda: len(programs()) == 1, 5)
    pointer.key(CTRL, SHIFT, ord("w"))
    wait_for("closed space", lambda: len(layout()["spaces"]) <= 1, 5)
    check("a pane goes with its program, and a space with its last pane", True)
    for _ in range(3):
        pointer.key(CTRL, SHIFT, ord("w"))
        time.sleep(0.3)
    wait_for("no spaces", lambda: not layout()["spaces"] and not programs(), 5)
    time.sleep(0.5)
    screenshot("empty")
    app.kill()
    gone("kill -9")


def agent(pointer):
    app = terminal(pointer, new_folder("agent"))
    run_agent(pointer)
    app.kill()
    gone("kill -9")


def run_agent(pointer):
    """A real Claude Code session shows what it does. Uses the login of whoever runs this, for one short task."""
    status = lambda: activities()[0]
    # Its settings and login are the user's. It must not update itself: it would put that in this run's folder.
    home = pathlib.Path(os.path.expanduser("~" + os.environ["USER"]))
    ours = new_folder("programs") / "claude"
    ours.write_text(f"#!/bin/sh\nunset XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME XDG_CONFIG_HOME\nHOME={home} DISABLE_AUTOUPDATER=1 exec {shutil.which('claude')} \"$@\"\n")
    ours.chmod(0o755)
    settings = ours.parents[1] / ".bashrc"
    settings.write_text(f"PATH={ours.parent}:$PATH\n")
    pointer.type(f". {settings}; claude --model haiku")
    pointer.key(ENTER)
    time.sleep(8)
    screenshot("asks")
    pointer.key(ENTER)  # It asks whether to trust the folder.
    wait_for("Idle", lambda: status() == "Idle", 20)
    time.sleep(2)
    said = [("Idle", steady_marks())]
    pointer.type("Ask me with your AskUserQuestion tool: tea or coffee?")
    pointer.key(ENTER)
    for state in ("Working", "Blocked"):
        wait_for(state, lambda: status() == state, 40)
        time.sleep(0.3)
        said.append((state, steady_marks()))
        screenshot(state)
    pointer.key(ENTER)
    wait_for("the end", lambda: status() in ("Idle", "Done"), 40)
    time.sleep(0.5)
    said.append((status(), steady_marks()))
    screenshot("Done")
    print(said)
    check("a real Claude Code session shows working, blocked and done, and no coloured mark before", [seen for _, seen in said] == [[], ["blue"], ["yellow"], ["green"]])


def everything(pointer, site, seconds):
    """The whole app as it is used: an agent beside a page for a long time, a crash, and everything is there again."""
    def said(line):
        return site.read_text().splitlines().count(line)

    def visit(address):
        pointer.key(CTRL, SHIFT, ord("l"))
        time.sleep(0.5)
        pointer.type(address)
        pointer.key(ENTER)
    folder = new_folder("all")
    app = terminal(pointer, folder)
    maximise()
    pointer.key(CTRL, SHIFT, ord("b"))
    pointer.type(f"{SITE}/")
    pointer.key(ENTER)
    titled("Login")
    time.sleep(1)
    pointer.type("tester")
    pointer.key(TAB)
    pointer.type("test-only")
    pointer.key(ENTER)
    wait_for("page after login", lambda: said("home: logged in"), 10)
    visit(f"{SITE}/scroll")
    titled("Scroll test")
    pointer.key(CTRL, SHIFT, ord("j"))
    time.sleep(0.5)
    run_agent(pointer)

    widen(pointer)
    # The wheel's first notch only makes GNOME's virtual mouse.
    for y in (990, 1000):
        pointer.move(3000, y)
        time.sleep(0.5)
    pointer.notch(-1)
    time.sleep(1)
    count_updates()
    smooth(pointer)
    memory = []

    def watch(at):
        memory.append((at, memory_mb()))
        if len(memory) % 30 == 1:
            print(f"{at:.0f} s: {memory[-1][1]} MB, {memory_parts()}", flush=True)
    scroll_for(pointer, seconds, watch)
    first, last = (statistics.median(mb for at, mb in memory if begin <= at / seconds < begin + 1 / 12) for begin in (1 / 2, 11 / 12))
    check(f"memory stays flat over the second half of {seconds} s: {first:.0f} MB, then {last:.0f} MB", last < first * 1.03)
    smooth(pointer)
    screenshot("used")

    pointer.key(CTRL, SHIFT, ord("k"))
    homes = said("home: logged in")
    visit(f"{SITE}/")
    wait_for("home", lambda: said("home: logged in") > homes, 10)
    time.sleep(1)
    before, running = layout(), programs()
    app.kill()
    gone("kill -9")
    app = start("app", str(APP))
    wait_for("the page, still logged in", lambda: said("home: logged in") > homes + 1, 10)
    time.sleep(2)
    screenshot("reopened")
    check("after kill -9 the same terminals, layout and login are back", programs() == running and layout() == before)
    app.kill()
    gone("kill -9")


class Portal:
    """Stands in for the desktop's file dialog, and picks what it is told to."""
    NAME, PATH = "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop"
    XML = """<node><interface name="org.freedesktop.portal.FileChooser"><property name="version" type="u" access="read"/>""" + "".join(
        f"""<method name="{method}"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{{sv}}" direction="in"/>
        <arg type="o" direction="out"/></method>""" for method in ("OpenFile", "SaveFile")) + "</interface></node>"

    def __init__(self):
        self.picks, self.asked = [], []
        self.loop = GLib.MainLoop(GLib.MainContext.new())
        ready = threading.Event()
        threading.Thread(target=self.serve, args=(ready,), daemon=True).start()
        ready.wait()

    def serve(self, ready):
        self.loop.get_context().push_thread_default()
        flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
        self.bus = Gio.DBusConnection.new_for_address_sync(os.environ["DBUS_SESSION_BUS_ADDRESS"], flags, None, None)
        self.bus.register_object(self.PATH, Gio.DBusNodeInfo.new_for_xml(self.XML).interfaces[0], self.called, lambda *_: GLib.Variant("u", 4), None)
        # Replaces the real one, if that runs already.
        self.bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName", GLib.Variant("(su)", (self.NAME, 2)), None, 0, 5000, None)
        ready.set()
        self.loop.run()

    def called(self, _bus, sender, _path, _interface, method, args, call):
        _, title, options = args.unpack()
        self.asked.append((method, title, options))
        request = f"{self.PATH}/request/{sender[1:].replace('.', '_')}/{options['handle_token']}"
        call.return_value(GLib.Variant("(o)", (request,)))
        picked = self.picks.pop(0)
        answer = (0, {"uris": GLib.Variant("as", [path.as_uri() for path in picked])}) if picked else (1, {})
        self.bus.emit_signal(sender, request, "org.freedesktop.portal.Request", "Response", GLib.Variant("(ua{sv})", answer))


def windows(pointer):
    """The size of the windows that a page opens on a scaled desktop."""
    app = open_app(f"{SITE}/browse", "browse")
    # The virtual mouse loses its first press.
    pointer.move(1900, 990)
    pointer.key(ESCAPE)
    time.sleep(2)
    left, top = page_corner()
    app_left, app_top, app_width, app_height = window()
    middle = (left + app_left + app_width - GAP) / 2, (top + app_top + app_height - GAP) / 2
    for y, (width, height) in ((40, (600, 400)), (690, (800, 600))):
        # The pointer moves in pixels of the screen.
        click_at(pointer, (left + 100) * 1.25, (top + y) * 1.25)
        wait_for("window", lambda: "Popup" in shell_eval("global.display.focus_window?.title"), 10)
        time.sleep(1)
        screenshot(f"window-{width}")
        place = window()
        # Its title bar puts it a little lower.
        centred = all(abs(at + size / 2 - wanted) <= 30 for at, size, wanted in zip(place, place[2:], middle))
        check(f"a window of {width}x{height} has that size, in the middle of its page: {place}", place[2:] == [width, height] and centred)
        pointer.type("me")
        pointer.key(ENTER)
        titled("browse")
    kill(app)


def browse(pointer, site):
    """Everyday browsing: sign-in windows, downloads, permissions, dialogs, files, passwords and the address."""
    HOME = pathlib.Path(os.environ["HOME"])
    portal, saved = Portal(), HOME / "Downloads"
    shutil.rmtree(saved, ignore_errors=True)
    folder = new_folder("files", **{"a.txt": "one", "b.txt": "two"})
    app = open_app(f"{SITE}/browse", "browse")
    pointer.key(SHIFT)
    left, top = page_corner()
    right = right_side()
    pointer.move(left + 100, top + 600)
    settled(1)

    def hears(line):
        wait_for(line, lambda: line in site.read_text().splitlines(), 10)

    def click(x, y):
        pointer.move(x, y - 1)
        pointer.move(x, y)
        settled(0.2)
        pointer.click()
        settled(0.5)

    def row(number):
        click(left + 100, top + 40 + 60 * number)
        # The page, its site or the engine may have to answer first.
        time.sleep(1)

    visit = functools.partial(go_to, pointer)
    hears("unasked popup null")
    check("a window that nobody asked for doesn't open", True)

    row(0)
    wait_for("window to sign in", lambda: shell_eval("global.display.focus_window?.title") == f"{SITE} – Popup", 10)
    settled(0.5)
    pointer.type("me")
    pointer.key(CTRL, ord("a"))
    pointer.key(CTRL, ord("x"))
    x, y, _, _ = window()
    click_at(pointer, x + 100, y + 60, 0x111)
    settled(0.3)
    pointer.key(UP)  # To paste as plain text, as there is nothing to select.
    settled(0.2)
    screenshot("popup")
    pointer.key(ENTER)
    settled(0.3)
    pointer.key(ENTER)
    hears("opener heard me")
    titled("browse")
    settled(1)
    check("a window to sign in has the right size, names its site, has a menu, and reports back to the page", "popup of 600x400, opener true" in site.read_text())

    for name in ("report.txt", "report (1).txt"):
        row(1)
        wait_for(name, lambda: (saved / name).read_text() == "saved", 5)
    check("downloads are saved, each in a file of its own", True)
    visit(f"127.0.0.1:{PORT}/slow")
    wait_for("slow download", lambda: any(saved.glob("slow*")), 5)
    settled(1)
    screenshot("download")
    click(right - 34, top - BAR // 2)
    hears("slow download ended")
    wait_for("end of its file", lambda: not any(saved.glob("*slow*")), 5)
    check("a download can be cancelled, and leaves no file", shell_eval("global.display.focus_window.title") == "browse")

    # The page asks at the first press, and then its question is under the second.
    pointer.move(right - 110, top + 19)
    pointer.move(right - 110, top + 18)
    settled(0.2)
    pointer.click()
    time.sleep(0.15)
    pointer.click()
    time.sleep(1)
    check("the second press of a double click allows nothing", "lure yes" not in site.read_text())
    click(right - 30, top + 18)
    hears("lure NotAllowedError")

    row(2)
    screenshot("permission")
    click(right - 30, top + 18)
    hears("clipboard NotAllowedError")
    row(2)
    click(right - 110, top + 18)
    hears("clipboard yes")
    check("a site gets a permission only after a yes", True)

    row(9)
    time.sleep(1)
    pointer.key(ENTER)
    time.sleep(0.5)
    screenshot("both")
    click(right - 30, top + 18)
    time.sleep(0.5)
    pointer.key(ENTER)
    hears("both true")
    hears("location User denied Geolocation")
    check("a dialog that comes after it doesn't let Enter agree to a permission", True)

    row(8)
    settled(0.5)
    visit(f"{SITE}/page/after")
    titled("after")
    settled(0.5)
    pointer.type("a")
    hears("typed after a")
    screenshot("withdrawn")
    visit(f"{SITE}/browse")
    titled("browse")
    settled(1)
    check("a page that goes away takes its question with it", True)

    portal.picks = [[folder / "a.txt", folder / "b.txt"], None]
    row(3)
    hears("file a.txt one")
    hears("file b.txt two")
    row(3)
    wait_for("second dialog", lambda: len(portal.asked) == 2, 5)
    method, title, options = portal.asked[0]
    print(title, options.get("filters"))
    check("a page gets the files that were picked", options["multiple"] and str(PORT) in title)

    row(4)
    screenshot("prompt")
    pointer.type("somebody")
    pointer.key(ENTER)
    hears("prompt somebody")
    row(7)
    pointer.key(ESCAPE)
    hears("confirm false")
    row(7)
    pointer.key(ENTER)
    hears("confirm true")
    check("a page can ask with a dialog, and the keyboard answers it", True)

    row(5)
    screenshot("password")
    pointer.type("tester")
    pointer.key(TAB)
    pointer.type("test-only")
    pointer.key(ENTER)
    hears("private: ok")
    titled("Private")
    click(left + 15, top - BAR // 2)
    titled("browse")
    check("a server can ask for a password, and Back goes back", True)

    row(6)
    titled("linked")
    pointer.type("a")
    hears("typed linked a")
    pointer.key(CTRL, SHIFT, ord("w"))
    titled("browse")
    check("a link that asks for a page of its own gets one", True)

    visit(f"localhost:{PORT + 1}")
    time.sleep(2)
    screenshot("refused")
    check("a page that can't be loaded keeps its address", f"localhost:{PORT + 1}" in json.dumps(layout()))
    visit(f"localhost:{PORT}/page/still")
    titled("still")
    pointer.type("b")
    hears("typed still b")
    check("an address can be typed, also after one that doesn't answer", True)

    pointer.key(CTRL, SHIFT, ord("d"))
    wait_for("terminal", lambda: len(programs()) == 2, 5)
    time.sleep(1)
    click(left + 250, top - BAR // 2)
    pointer.type(f"{SITE}/browse")
    pointer.key(ENTER)
    titled("browse")
    check("a click on its address leaves the terminal for a page", True)

    def windows():
        return shell_eval("global.get_window_actors().map(a => a.meta_window.title).join()")
    time.sleep(1)
    row(0)
    wait_for("window to sign in", lambda: "Popup" in windows(), 10)
    time.sleep(0.5)
    click(left + 100, top + 650)
    pointer.key(CTRL, SHIFT, ord("w"))
    wait_for("end of the window to sign in", lambda: "Popup" not in windows(), 5)
    check("a page that closes takes its windows with it", True)

    pointer.key(CTRL, SHIFT, ord("n"))
    wait_for("space", lambda: len(layout()["spaces"]) == 2, 5)
    check("the keys for a new space work in a page too, and ask nothing", len(portal.asked) == 2)

    pointer.key(CTRL, SHIFT, ord("b"))
    pointer.type(f"{SITE}/slow")
    pointer.key(ENTER)
    wait_for("slow download", lambda: any(saved.glob("slow*")), 5)
    time.sleep(1)
    app.kill()
    gone("kill -9")
    check(f"a download that didn't end leaves no file with its name: {os.listdir(saved)}", not any(saved.glob("slow*")))


def scale_display(bus):
    """The scaling of a 1.25 desktop: X11 programs draw at twice the size and GNOME shrinks them."""
    def config(method, args=None):
        name = "org.gnome.Mutter.DisplayConfig"
        return bus.call_sync(name, "/org/gnome/Mutter/DisplayConfig", name, method, args, None, 0, 5000, None).unpack()
    serial, monitors, *_ = config("GetCurrentState")
    layout = [(0, 0, 1.25, 0, True, [("Meta-0", monitors[0][1][0][0], {})])]
    config("ApplyMonitorsConfig", GLib.Variant("(uua(iiduba(ssa{sv}))a{sv})", (serial, 1, layout, {})))
    time.sleep(2)
    # In a full session, GNOME's settings daemon does this.
    subprocess.run(["xrdb", "-merge"], input="Xft.dpi: 192\n", text=True, check=True)


def main():
    threading.Thread(target=guard, daemon=True).start()
    start("pipewire", "pipewire")
    # Without this profile it takes the sound card away from the user's programs.
    start("wireplumber", "wireplumber", "--profile", "policy")
    subprocess.run(["gsettings", "set", "org.gnome.mutter", "experimental-features", "['scale-monitor-framebuffer', 'xwayland-native-scaling']"], check=True)
    start("shell", "gnome-shell", "--headless", "--unsafe-mode", "--wayland-display=knui-0", "--virtual-monitor", "3840x2160@60")
    os.environ["WAYLAND_DISPLAY"] = "knui-0"
    site = start("site", sys.executable, "-u", str(K / "tests/pages/server.py"), str(PORT))
    pointer = None

    def ready():
        nonlocal pointer
        pointer = Input()
        return True
    wait_for("display", ready)
    wait_for("XWayland", lambda: shell_env("DISPLAY"), 15)
    os.environ.update(DISPLAY=shell_env("DISPLAY"), XAUTHORITY=shell_env("XAUTHORITY"))
    if SCALED:
        scale_display(pointer.bus)
        pointer = Input()  # The display change ended the first one's stream.

    if SCENARIO == "terminals":
        return terminals(pointer)
    if SCENARIO == "tabs":
        return tabs(pointer)
    if SCENARIO == "scripts":
        return scripts(pointer)
    if SCENARIO == "changes":
        return changes(pointer)
    if SCENARIO == "panel":
        return panel(pointer, site.log)
    if SCENARIO == "spaces":
        return spaces(pointer)
    if SCENARIO == "usage":
        return usage(pointer)
    if SCENARIO == "themes":
        return themes(pointer)
    if SCENARIO == "worktrees":
        return worktrees(pointer)
    if SCENARIO == "removal":
        return removal(pointer)
    if SCENARIO == "notices":
        return notices(pointer)
    if SCENARIO == "agent":
        return agent(pointer)
    if SCENARIO == "all":
        return everything(pointer, site.log, int(sys.argv[2]) if len(sys.argv) > 2 else 7200)
    if SCENARIO == "login":
        return login(pointer, site.log)
    if SCENARIO == "agents":
        return agents(pointer, site.log)
    if SCENARIO == "mcp":
        return mcp(pointer, site.log)
    if SCENARIO == "use":
        return use(pointer, site.log)
    if SCENARIO == "lend":
        return lend(pointer, site.log)
    if SCENARIO == "pictures":
        return pictures(pointer, site.log)
    if SCENARIO == "windows":
        return windows(pointer)
    if SCENARIO == "ads":
        return ads(pointer, site.log)
    if SCENARIO == "closing":
        return closing(site.log)
    if SCENARIO == "browse":
        return browse(pointer, site.log)
    if SCENARIO == "look":
        return look(pointer, site.log)
    if SCENARIO == "pages":
        return pages(pointer, site.log)
    page = SITE + "/scroll", "Scroll test"
    app = open_app(*page)
    if SCENARIO == "sandbox":
        sandbox()
        kill(app)
        gone("kill -9")
        refusal(page[0])
    elif SCENARIO == "exit":
        close_window()
        gone("quit")
        open_app(*page).kill()
        gone("kill -9")
        os.killpg(open_app(*page).pid, signal.SIGINT)
        gone("Ctrl-C")
        for wait in (0, 0.05, 0.1, 0.2, 0.4):
            app = start("app", str(APP), page[0])
            wait_for("engine", engine_runs)
            time.sleep(wait)
            app.kill()
            gone(f"kill -9 {wait} s into the engine's start")
        with open(pathlib.Path(os.environ["XDG_DATA_HOME"]) / "knui/web/knui.lock") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            app = start("app", str(APP), page[0])
            wait_for("engine", engine_runs)
            time.sleep(0.5)
            app.kill()
            gone("kill -9 while another engine has the profile")
            app = start("app", str(APP), page[0])
            wait_for("engine", engine_runs)
            wait_for("engine to give up", lambda: "the web engine quit" in app.log.read_text(), 5)
            check("with its profile in use it says so and keeps its window", "another Knui is using" in app.log.read_text() and app.poll() is None)
    elif SCENARIO == "reopen":
        for _ in range(10):
            kill(app)
            app = open_app(*page)
        check("the page appeared at every start", True)
    else:
        # On a scaled desktop, X11 programs draw at twice the size.
        scale = "scale 2" if SCALED else "scale 1"
        heard = lambda word: [line for line in site.log.read_text().splitlines() if line.startswith(word)]
        check(f"pages are as big as the app: {scale}", soon(lambda: heard("scale"), [scale]) == [scale])
        # GNOME only makes the virtual mouse and keyboard when they are first used, which loses a first press.
        pointer.move(1900, 990)
        pointer.key(ESCAPE)
        time.sleep(1)
        size = f"size {PANEL - 2 * GAP} {window()[3] - TOP - BAR - GAP}"
        check(f"and have their size from the start: {heard('size')}", heard("size") == [size])
        menus_in_place(pointer)
        maximise()
        menus_in_place(pointer)
        widen(pointer)
        # GNOME only makes the virtual mouse and its wheel when they are first used, so the app can't
        # know of them before. Then the pointer leaves the page and returns.
        for y in (990, 1000):
            pointer.move(1900, y)
            time.sleep(0.5)
        pointer.notch(-1)
        time.sleep(0.5)
        for y in (50, 1000):
            pointer.move(1900, y)
            time.sleep(0.5)
        screenshot("before")
        if SCENARIO == "soak":
            scroll_for(pointer, int(sys.argv[2]), lambda t: print(f"{t:.0f} s: {memory_mb()} MB, {memory_parts()}", flush=True))
        else:
            scroll_speed(pointer)


def menus_in_place(pointer):
    """Each + opens its menu just below it: that of the tabs ends where its button does, that of the panel starts there.
    A right click in a page opens one at the pointer, or as near as the screen lets it."""
    left, top, width, height = window()
    side = left + panel_side()
    places = {}
    # The pointer moves in pixels of the screen.
    scale = 1.25 if SCALED else 1

    def place():
        return shell_eval("""(m => { const r = m.meta_window.get_frame_rect(); return `${r.x} ${r.y} ${r.width} ${r.height}`; })(
          global.get_window_actors().find(a => a.meta_window.is_override_redirect() && a.visible))""")
    # The tab before the + of the panel is 96 wide.
    for name, middle in (("tabs", side - GAP - 12), ("panel", side + GAP + 96 + 4 + 12)):
        click_at(pointer, middle * scale, (top + TOP // 2) * scale)
        screenshot(f"menu-{name}")
        wait_for("menu", place, 5)
        found = place().rsplit(" ", 1)[0]
        pointer.key(ESCAPE)
        x = middle + 12 - 220 if name == "tabs" else middle - 12
        places[name] = found, f"{x} {top + TOP // 2 + 12 + 4} 220"
    check(f"each + has its menu below it: {places}", all(found == wanted for found, wanted in places.values()))
    page_x, page_y = page_corner()
    for x, y in ((page_x + 100, page_y + 200), (left + width - GAP - 30, top + height - GAP - 10)):
        click_at(pointer, x * scale, y * scale, 0x111)
        time.sleep(0.3)
        screenshot("menu-page")
        wait_for("menu of the page", place, 5)
        found = tuple(map(int, place().split()))
        pointer.key(ESCAPE)
        time.sleep(0.3)
        screen = shell_eval("(r => `${r.width} ${r.height}`)(global.display.get_monitor_geometry(0))")
        wide, high = map(int, screen.split())
        fits = found[0] + found[2] <= wide and found[1] + found[3] <= high
        near = all(0 <= at - start <= length for at, start, length in zip((x, y), found, found[2:]))
        exact = found[:2] == (x, y) or x + found[2] > wide or y + found[3] > high
        check(f"a right click at {x, y} opens the page's menu there: {found} on {screen}", fits and near and exact)


def maximise():
    shell_eval("global.display.focus_window.maximize()")
    time.sleep(2)
    frame, work, screen = shell_eval("""(w => { const a = w.get_work_area_current_monitor(), f = w.get_frame_rect(),
      m = global.display.get_monitor_geometry(0), s = global.display.get_monitor_scale(0);
      return `${f.width}x${f.height} ${a.width}x${a.height} ${m.width * s}x${m.height * s}@${s}`; })(global.display.focus_window)""").split()
    scale = "1.25" if SCALED else "1"
    check(f"the window ({frame}) fills the screen ({screen})", frame == work and screen == f"3840x2160@{scale}")


def close_window():
    shell_eval("global.display.focus_window.delete(global.get_current_time())")


def shell_eval(code):
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    ok, out = bus.call_sync("org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell", "Eval",
                            GLib.Variant("(s)", (code,)), None, 0, 5000, None).unpack()
    return out.strip('"') if ok and out != "null" else ""


def shell_env(name):
    return shell_eval(f"imports.gi.GLib.getenv('{name}')")


def closing(site):
    """A page can save as it closes, also when that is because the app ends, and the engine ends without a crash."""
    page = f"{SITE}/closing", "Closing"
    for how, end in (("quit", lambda app: close_window()), ("Ctrl-C", lambda app: os.killpg(app.pid, signal.SIGINT)), ("kill -9", lambda app: app.kill())):
        app = open_app(*page)
        time.sleep(1)
        end(app)
        gone(how)
        check(f"no process of the engine crashed after {how}", "exit_code=139" not in app.log.read_text())
        visits = len(site.read_text().splitlines())
        app = open_app(*page)
        wait_for("visit", lambda: len(site.read_text().splitlines()) > visits, 5)
        saved = site.read_text().splitlines()[-1]
        check(f"after {how}, the page had {saved}", saved == "saved as it closed: beforeunload visibilitychange pagehide")
        app.kill()
        gone("kill -9")


def ads(pointer, site):
    """The rules for ads decide what a page loads and shows, from the first page after the start, unless its site is allowed to have ads."""
    rules = pathlib.Path(os.environ["XDG_DATA_HOME"]) / "knui/adblock"
    rules.mkdir(parents=True)
    (rules / "ublock.txt").write_text("||cdn.localhost^*replaced.js$script,redirect=noop.js\n")
    (rules / "easylist.txt").write_text("||ads.localhost^\n||ads.localhost^$popup\n" + "".join(f"{host}##.sponsored\n{host}##+js(deny-ads.js)\n" for host in ("127.0.0.1", "localhost")))
    noop = {"name": "noop.js", "aliases": [], "kind": {"mime": "application/javascript"}, "content": "KCgpPT57fSkoKTs="}
    deny = {"name": "deny-ads.js", "aliases": [], "kind": {"mime": "application/javascript"},
            "content": base64.b64encode(b'function denyAds() { Object.defineProperty(window, "adsAllowed", { value: false }); }').decode()}
    (rules / "resources.json").write_text(json.dumps([noop, deny]))

    def said_after(act):
        """What the page says when all of it has loaded or failed."""
        before = len(site.read_text())
        act()
        said = lambda: site.read_text()[before:]
        wait_for("page", lambda: said().count(" loaded") + said().count(" failed") >= 6 and "still-shown" in said(), 15)
        time.sleep(0.3)
        return said()

    def blocks(said):
        return "ad: " not in said and "box hidden, adsAllowed false" in said and "still-sponsored" not in said \
            and "empty frame, adsAllowed false" in said

    def allows(said):
        return "ad: script" in said and "ad: worker" in said and "box shows, adsAllowed true" in said and "still-sponsored" in said \
            and "empty frame, adsAllowed undefined" in said

    said = said_after(lambda: open_app(f"{SITE}/ads", "Ads"))
    check("ads don't load: not a script, frame, fetch or redirect, nor from a sandboxed frame or a worker",
          "ad: " not in said and all(f"{what} failed" in said for what in ("ad", "fetch", "redirect", "worker")))
    check("what is no ad loads, and a harmless file in place of one that the page needs", "harmless loaded" in said and "replaced loaded" in said)
    check("the first page hides what the rules say, before its own scripts run, and so does a frame without scripts or address", blocks(said))

    press_shield = lambda: press_sign(pointer)

    def popup():
        """What becomes of a popup that the page opens at a click."""
        before = len(site.read_text())
        left, top = page_corner()
        click_at(pointer, left + 350, top + 30)
        wait_for("popup", lambda: "popup " in site.read_text()[before:], 5)
        return site.read_text()[before:]

    # GNOME makes the virtual mouse at the first move, and loses a click that follows too soon.
    pointer.move(*page_corner())
    time.sleep(1)
    check("a click opens no popup with an ad", "popup stopped" in popup())
    screenshot("blocked")
    check("the shield allows the ads of the site", allows(said_after(press_shield)) and "popup opened" in popup())
    screenshot("allowed")
    kill(children[-1])
    gone("kill -9")
    check("it still does after a restart", allows(said_after(lambda: open_app(f"{SITE}/ads", "Ads"))))
    check("and blocks them again", blocks(said_after(press_shield)))
    press_shield()
    kill(children[-1])
    gone("kill -9")
    check("another site has none", blocks(said_after(lambda: open_app(f"http://localhost:{PORT}/ads", "Ads"))))
    kill(children[-1])
    gone("kill -9")

    shutil.rmtree(rules)
    said = said_after(lambda: open_app(f"{SITE}/ads", "Ads"))
    check("without rules everything loads, and the app says so", allows(said) and "blocks no ads" in children[-1].log.read_text())
    children[-1].kill()
    gone("kill -9")


def look(pointer, site):
    """The bar of a page switches it between light and dark, for its tab alone."""
    NEXT, PREVIOUS = 0xFF56, 0xFF55
    # No ads are blocked here, so its button is the last one.
    app = start("app", str(APP), f"{SITE}/look/one", f"{SITE}/look/two")

    def documents(name):
        """The looks that each document of the page had, the newest last."""
        seen = {}
        for line in site.read_text().splitlines():
            if line.startswith(f"look {name} "):
                _, _, document, *looks = line.split()
                seen.setdefault(document, []).append(looks)
        return list(seen.values())

    def loads(name, act):
        """What a new document of the page looks like at first."""
        before = len(documents(name))
        act()
        wait_for(f"{name} again", lambda: len(documents(name)) > before, 15)
        titled(name)
        settled(0.5)
        return documents(name)[-1][0]

    # For CSS and for scripts.
    LIGHT, DARK = ["light", "light"], ["dark", "dark"]
    reload = lambda: pointer.key(CTRL, SHIFT, ord("r"))
    titled("one", 20)
    opened = time.monotonic()
    pointer.key(SHIFT)
    # GNOME makes the virtual mouse at the first move.
    pointer.move(*page_corner())
    time.sleep(1)
    screenshot("light")
    check("a page is light at first", documents("one") == [[LIGHT]])
    press_sign(pointer, 2)
    seen = soon(lambda: documents("one"), [[LIGHT, DARK]])
    screenshot("dark")
    check(f"a press makes it dark without loading it again: {seen}", seen == [[LIGHT, DARK]])
    press_sign(pointer, 2)
    seen = soon(lambda: documents("one"), [[LIGHT, DARK, LIGHT]])
    check(f"and the next one light again: {seen}", seen == [[LIGHT, DARK, LIGHT]])
    press_sign(pointer, 2)
    soon(lambda: documents("one")[-1][-1], DARK)
    check("it stays dark after a reload", loads("one", reload) == DARK)
    check("and on another site", loads("one", lambda: go_to(pointer, f"localhost:{PORT}/look/one")) == DARK)

    pointer.key(CTRL, NEXT)
    titled("two")
    wait_for("second page", lambda: documents("two"))
    settled(0.5)
    screenshot("other")
    check("another tab stays light", loads("two", reload) == LIGHT and documents("two") == [[LIGHT], [LIGHT]])
    before = documents("one")
    pointer.key(CTRL, PREVIOUS)
    titled("one")
    settled(0.5)
    check("a page is still dark after it was hidden", documents("one") == before and before[-1] == [DARK] and loads("one", reload) == DARK)

    def hang():
        go_to(pointer, f"{SITE}/look/hung")
        titled("hung")
        settled(0.5)
        pointer.type("h")
        time.sleep(1)

    pointer.key(CTRL, NEXT)
    titled("two")
    for what, name, act in (("can go to another address", "two", lambda: go_to(pointer, f"{SITE}/look/two")), ("can be loaded again", "hung", reload)):
        hang()
        before = len(documents(name))
        act()
        check(f"a page whose script hangs {what}", soon(lambda: len(documents(name)) > before, True))
        titled(name)
    loads("stuck", lambda: go_to(pointer, f"{SITE}/look/stuck"))
    pointer.type("h")
    time.sleep(1)
    before = len(documents("two"))
    go_to(pointer, f"{SITE}/look/two")
    check("so can one that doesn't want to hear of its end", soon(lambda: len(documents("two")) > before, True))
    titled("two")
    # Two pages back from there, over one that hangs.
    loads("one", lambda: go_to(pointer, f"{SITE}/look/one"))
    hang()
    left, top = page_corner()
    pointer.move(left + 14, top - BAR // 2)
    pointer.move(left + 15, top - BAR // 2)
    settled(0.2)
    for _ in range(2):
        pointer.click()
    seen = soon(lambda: shell_eval("global.display.focus_window?.title"), "two")
    check(f"each press of Back on it counts: {seen}", seen == "two")
    loads("asks", lambda: go_to(pointer, f"{SITE}/look/asks"))
    pointer.type("c")
    settled(1)
    loads("two", lambda: go_to(pointer, f"{SITE}/look/two"))
    check("a page that asks something goes on with a No", soon(lambda: "went on after false" in site.read_text(), True))
    loads("busy", lambda: go_to(pointer, f"{SITE}/look/busy"))
    go_to(pointer, f"{SITE}/look/nothing")
    wait_for("late answer", lambda: "nothing" in site.read_text().splitlines())
    ticks = lambda: site.read_text().splitlines().count("tick")
    before = ticks()
    check("a busy page goes on if the next address answers late and has nothing to show", soon(lambda: ticks() > before + 5, True))
    loads("two", lambda: go_to(pointer, f"{SITE}/look/two"))
    hang()
    hanging = engine_cpu(1)
    pointer.key(CTRL, SHIFT, ord("w"))
    titled("one")
    time.sleep(2)
    closed = engine_cpu(1)
    check(f"a page whose script hangs ends with its tab: {hanging:.0f}% CPU, then {closed:.0f}%", hanging > 80 and closed < 20)

    kill_pages()
    time.sleep(1)
    press_sign(pointer, 2)
    begin, before = time.monotonic(), len(documents("one"))
    reload()
    wait_for("one again", lambda: len(documents("one")) > before)
    took = time.monotonic() - begin
    check(f"one that crashed loads again at once: {took:.2f} s", took < 0.8)
    titled("one")
    check("and can be switched", soon(lambda: documents("one")[-1][-1], LIGHT) == LIGHT)
    press_sign(pointer, 2)
    soon(lambda: documents("one")[-1][-1], DARK)
    kill_pages()
    time.sleep(1)
    go_to(pointer, f"{SITE}/look/slow")
    check("and runs the scripts of a site that answers late", soon(lambda: len(documents("slow")), 1) == 1)
    loads("one", lambda: go_to(pointer, f"{SITE}/look/one"))
    # It is only started again by itself after 10 s.
    time.sleep(max(0, opened + 11 - time.monotonic()))
    loads("one", lambda: os.kill(engine_process(), signal.SIGKILL))
    seen = soon(lambda: documents("one")[-1][-1], DARK)
    check("and it is dark again after the engine crashed", seen == DARK)
    app.kill()
    gone("kill -9")


def log_in(pointer, said):
    """Logs in on the page that shows."""
    left, top = page_corner()
    # GNOME makes the virtual mouse at the first move, and loses a click that follows too soon.
    pointer.move(left + 600, top + 300)
    time.sleep(1)

    def click(x, y):
        pointer.move(left + x, top + y - 1)
        pointer.move(left + x, top + y)
        time.sleep(0.2)
        pointer.click()
        time.sleep(0.3)
    # The password first: Chromium offers names it remembers over that field.
    for y, text in ((120, "test-only"), (60, "tester")):
        click(190, y)
        pointer.type(text)
    screenshot("typed")
    logins, homes = said("login: ok"), said("home: logged in")
    click(190, 180)
    wait_for("page after login", lambda: said("login: ok") > logins and said("home: logged in") > homes, 10)


def agents(pointer, site):
    """The pages for coding agents have logins of their own."""
    def said(line):
        return site.read_text().splitlines().count(line)

    def end(app):
        """Ends the app and its server, so that the layout can be changed."""
        kill(app)
        for pid, _ in test_processes("knui-server"):
            os.kill(pid, signal.SIGKILL)
        gone("kill -9")

    # GNOME makes the virtual keyboard at the first key, which the app then can't see: press Shift.
    pointer.key(SHIFT)
    time.sleep(0.5)
    # Chromium then only finds the folders of its profiles once they are there.
    data = pathlib.Path(os.environ["XDG_DATA_HOME"])
    link = data.with_name("link")
    link.unlink(missing_ok=True)
    link.symlink_to(data)
    os.environ["XDG_DATA_HOME"] = str(link)

    NEXT, PREVIOUS = 0xFF56, 0xFF55
    app = open_app(f"{SITE}/", "Login")
    log_in(pointer, said)
    titled("Home")
    end(app)

    saved = layout()
    page = saved["spaces"][0]["panel"]["views"][0]["Page"]
    file = pathlib.Path(os.environ["XDG_STATE_HOME"], "knui/layout.json")
    page["agents"] = True
    file.write_text(json.dumps(saved))
    app = start("app", str(APP))
    titled("Login", 20)
    check("a page for agents doesn't have the logins of the user", True)
    end(app)

    # Another address, where the user isn't logged in.
    url = f"http://localhost:{PORT}/"
    page["url"] = url
    file.write_text(json.dumps(saved))
    app = start("app", str(APP))
    titled("Login", 20)
    log_in(pointer, said)
    titled("Home")
    kill(app)
    app = start("app", str(APP))
    titled("Home", 20)
    check("and keeps its own after a restart", True)
    kill(app)
    app = open_app(url, "Login")
    pages = lambda: [view["Page"]["agents"] for view in layout()["spaces"][0]["panel"]["views"]]
    check("the user gets a page of their own at the same address, without the login", soon(pages, [True, False]) == [True, False])
    pointer.key(CTRL, PREVIOUS)
    titled("Home")
    os.kill(engine_process(), signal.SIGKILL)
    end(app)
    app = start("app", str(APP))
    titled("Home", 20)
    pointer.key(CTRL, NEXT)
    titled("Login")
    check("and both stay as they are after the engine crashed", True)
    end(app)


class Agent:
    """A coding agent with Knui's MCP server."""

    def __init__(self, name):
        self.process = subprocess.Popen([APP.with_name("knui-mcp")], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        children.append(self.process)
        self.asked = 0
        self.call("initialize", protocolVersion="2025-06-18", capabilities={}, clientInfo={"name": name, "version": "1"})
        self.send(method="notifications/initialized")

    def send(self, **message):
        self.process.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        self.process.stdin.flush()

    def call(self, method, **params):
        self.asked += 1
        self.send(id=self.asked, method=method, params=params)
        return json.loads(self.process.stdout.readline())["result"]

    def use(self, tool, **arguments):
        """What a tool says, and whether it did what it was asked."""
        said = self.call("tools/call", name=tool, arguments=arguments)
        return not said.get("isError"), said["content"][0]["text"]

    def picture(self, page):
        """What a page shows to it."""
        said = self.call("tools/call", name="screenshot", arguments={"page": page})
        check(f"an agent takes a picture of page {page}: {said['content'][0]['text'][:60]}", not said.get("isError"))
        picture = said["content"][1]
        check("which is a JPEG", picture["type"] == "image" and picture["mimeType"] == "image/jpeg")
        path = OUT / f"picture-{self.asked}.jpg"
        path.write_bytes(base64.b64decode(picture["data"]))
        return GdkPixbuf.Pixbuf.new_from_file(str(path))

    def open(self, url):
        """The number of the page that it opens."""
        ok, said = self.use("open", url=url)
        check(f"an agent opens a page: {said}", ok)
        return int(said.split()[1])

    def read(self, page, least=None):
        """Reads a page once it is there, or a text is."""
        read = lambda: self.use("read", page=page)
        wait_for(f"text of page {page}", lambda: (seen := read())[0] and (not least or least in seen[1]), 10)
        return read()[1]

    def refused(self, page, *words):
        """It can't read a page, and hears why but not where that is."""
        ok, why = self.use("read", page=page)
        check(f"page {page} can't be read: {why}", not ok and all(word in why for word in words) and "localhost" not in why)

    def number(self, page, what):
        """The number of an element that a page shows, such as 'button "Send"'."""
        line = next((line for line in self.read(page, what).splitlines() if line.lstrip().startswith("[") and f"] {what}" in line), None)
        check(f"page {page} shows {what}", line)
        return line.split("[")[1].split("]")[0]

    def click(self, page, what):
        """Clicks what a page shows, and tells what came of it."""
        return self.use("click", page=page, element=self.number(page, what))

    def type(self, page, what, text, **more):
        return self.use("type", page=page, element=self.number(page, what), text=text, **more)

    def leave(self):
        self.process.stdin.close()
        self.process.wait(5)


def mcp(pointer, site):
    """Coding agents open and read pages, as far as the user allows it."""
    said = lambda line: site.read_text().splitlines().count(line)
    saved = pathlib.Path(os.environ["HOME"]) / "Downloads"
    shutil.rmtree(saved, ignore_errors=True)
    portal = Portal()
    agent = Agent("Tester")
    tools = [tool["name"] for tool in agent.call("tools/list")["tools"]]
    check(f"an agent finds the tools: {tools}", sorted(tools) == ["click", "close", "list", "open", "read", "screenshot", "type"])
    ok, why = agent.use("list")
    check(f"with the window closed it hears so: {why}", not ok and "window is closed" in why)

    mine = new_folder("mine")
    app = terminal(pointer, mine)
    views = lambda: [view.get("Page") for view in layout()["spaces"][0]["panel"]["views"]]
    answer = lambda aside: click_at(pointer, right_side() - aside, page_corner()[1] + 18)
    allow, refuse = lambda: answer(110), lambda: answer(30)

    for url in ("file:///etc/passwd", "javascript:alert(1)", "about:blank", "example.com"):
        ok, why = agent.use("open", url=url)
        check(f"{url} doesn't open", not ok and "http://" in why)
    first = agent.open(f"{SITE}/")
    agent.refused(first, "hasn't answered")
    ok, why = agent.use("open", url=f"http://localhost:{PORT}/")
    check("nor does anything else before the user answers", not ok and "hasn't answered" in why)
    settled(1)
    here = says(pointer, mine, "pwd").strip()
    check("the keyboard is still in the shell", here == str(mine))
    screenshot("question")
    check("nothing loads before the user allows it", said("home: logged out") == 0 and [page["url"] for page in views()] == ["about:blank"])
    # GNOME makes the virtual mouse at the first move, and loses a click that follows too soon.
    pointer.move(right_side() - 110, page_corner()[1] + 17)
    time.sleep(1)
    allow()
    text = agent.read(first, "Log in")
    print(text)
    check("then the agent reads the page", 'button "Log in"' in text and text.count("textbox") == 2 and text.index("data") < text.index('page "Login"') and f"{SITE}/" in text and "data" in text)
    here = says(pointer, mine, "pwd").strip()
    check("and the keyboard is back in the shell", here == str(mine))

    second = agent.open(f"{SITE}/elsewhere")
    wait_for("other site", lambda: said("loaded elsewhere"), 5)
    settled(0.5)
    agent.refused(second, "another site")
    agent.refused(second, "hasn't answered")
    check("nor where it is", "elsewhere" not in agent.use("list")[1] and "localhost" not in agent.use("list")[1])
    settled(1)
    screenshot("elsewhere")
    refuse()
    agent.refused(second, "Not now")
    ok, why = agent.use("open", url=f"http://localhost:{PORT}/")
    check("the user isn't asked twice", not ok and "Not now" in why)
    other = Agent("Other")
    ok, why = other.use("read", page=first)
    check("another agent has to be allowed itself", not ok and f"{SITE}/" not in other.use("list")[1])
    other.leave()

    agent.open(f"{SITE}/file")
    wait_for("download", lambda: said("file asked for"), 5)
    settled(1)
    check("a page of an agent saves no files", not saved.exists() or not any(saved.iterdir()))
    agent.read(agent.open(f"{SITE}/browse"), "Sign in")
    left, top = page_corner()
    count = lambda: int(shell_eval("global.get_window_actors().length"))
    before = count()
    for row in (0, 3):
        click_at(pointer, left + 100, top + 40 + 60 * row)
        time.sleep(1)
    check("and opens no windows and no dialogs for files", count() == before and not portal.asked)

    third = Agent("Third")
    click_at(pointer, *(place + 100 for place in pane_corner()))
    waits = third.open(f"http://localhost:{PORT}/")
    settled(0.5)
    click_at(pointer, left + 100, top + 300)
    pointer.key(CTRL, SHIFT, ord("w"))
    is_there = lambda number: number in [page["id"] for page in views()]
    wait_for("closed page", lambda: not is_there(waits), 5)
    ok, why = third.use("open", url=f"http://localhost:{PORT}/")
    check("to close the page of a question is a no", not ok and "Not now" in why)
    third.open(f"http://127.0.0.1:{PORT + 1}/")
    settled(0.5)
    screenshot("behind")
    third.leave()
    third = Agent("Third")
    click_at(pointer, *(place + 100 for place in pane_corner()))
    long = "accounts.example.com.oauth.signin.v2.identifier.and-much-more-of-this-name.localhost"
    third.open(f"http://{long}:{PORT}/")
    settled(0.5)
    screenshot("long")
    third.leave()
    third = Agent("Third")
    nobody = third.open(f"http://127.0.0.1:{PORT + 1}/")
    settled(1)
    allow()
    settled(1)
    third.refused(nobody, "can't be reached")
    third.leave()

    click_at(pointer, *(place + 100 for place in pane_corner()))
    hangs = agent.open(f"{SITE}/hang")
    settled(1.5)
    agent.refused(hangs, "didn't answer")
    engine = engine_process()
    threading.Timer(1, os.kill, (engine, signal.SIGKILL)).start()
    agent.refused(hangs, "engine stopped")
    wait_for("another engine", engine_process, 10)

    pointer.key(CTRL, SHIFT, ord("b"))
    settled(0.5)
    pointer.type(f"{SITE}/page/mine")
    pointer.key(ENTER)
    titled("mine")
    settled(0.5)
    own = views()
    number = next(page["id"] for page in own if page["url"].endswith("/page/mine"))
    agent.refused(number, "no such page")
    ok, pages = agent.use("list")
    print(pages)
    check("a page of the user isn't for agents", f"{SITE}/browse" in pages and "mine" not in pages and "may not use: 3" in pages)
    behind = agent.open(f"{SITE}/page/behind")
    pointer.type("a")
    wait_for("letter", lambda: said("typed mine a"), 5)
    agent.refused(behind, "isn't open yet")
    check("a page of an agent doesn't take the place of one that has the keyboard", shell_eval("global.display.focus_window.title") == "mine")

    third = Agent("Third")
    waits = third.open(f"http://localhost:{PORT}/log/early")
    third.leave()
    check("a question goes with its agent", soon(lambda: is_there(waits), False) is False)
    third = Agent("Third")
    waits = third.open(f"http://localhost:{PORT}/log/early")
    wait_for("saved page", lambda: is_there(waits), 5)
    kill(app)
    app = start("app", str(APP))
    wait_for("window", lambda: shell_eval("global.display.focus_window?.title"), 20)
    agent.use("list")
    ok, pages = agent.use("list")
    check(f"after a restart nothing is allowed: {pages}", ok and "no page that you may use" in pages)
    pointer.key(CTRL, 0xFF56)
    settled(2)
    check("and what the user hadn't allowed didn't load", said("early") == 0)

    click_at(pointer, *(place + 100 for place in pane_corner()))
    hangs = agent.open(f"{SITE}/hang")
    settled(1)
    allow()
    time.sleep(2)
    threading.Timer(1, close_window).start()
    agent.refused(hangs, "Knui was closed")
    gone("quit")
    check("the engine stops in time while an agent waits", "did not stop in time" not in app.log.read_text())


def use(pointer, site):
    """An agent clicks and types in its own pages, and logs in there."""
    said = lambda line: site.read_text().splitlines().count(line)
    hears = lambda what, line, times=1: check(what, soon(lambda: said(line), times) == times)
    saved = pathlib.Path(os.environ["HOME"]) / "Downloads"
    shutil.rmtree(saved, ignore_errors=True)
    portal = Portal()
    mine = new_folder("mine")
    app = terminal(pointer, mine)
    agent = Agent("Tester")
    page = agent.open(f"{SITE}/")
    # GNOME makes the virtual mouse at the first move, and loses a click that follows too soon.
    pointer.move(right_side() - 110, page_corner()[1])
    time.sleep(1)
    click_at(pointer, right_side() - 110, page_corner()[1] + 18)
    ok, why = agent.type(page, "textbox", "tester")
    check(f"an agent types: {why}", ok)
    password = agent.read(page).split("] textbox")[1].split("[")[-1]
    check("and sends the form with Enter", agent.use("type", page=page, element=password, text="test-only", enter=True)[0])
    check("that logs it in", "Logged in" in agent.read(page, "Logged in"))
    ok, why = agent.use("click", page=page, element=password)
    check(f"a number of the page before counts no more: {why}", not ok and "any more" in why)
    for element in ("", "17", "x-y", "3f09ab-99999999"):
        ok, why = agent.use("click", page=page, element=element)
        check(f"nor is {element!r} one: {why}", not ok and "ead" in why)

    form = agent.open(f"{SITE}/form")
    text = agent.read(form, "Send")
    print(text)
    screenshot("form")
    check("a page can't show a number itself", '"[aaaaaa-17] button' in text and "\n[aaaaaa" not in text)
    agent.type(form, 'textbox "Name"', "Zoë & co")
    hears("typing replaces what is there", "input name Zoë & co")
    agent.type(form, 'textbox "Note"', "one\ntwo")
    check("a text can have lines", 'textbox "Note" "one two"' in agent.read(form))
    ok, why = agent.type(form, 'combobox "Colour"', "Green")
    hears("typing in a list picks", "input colour Green")
    agent.click(form, 'option "Red"')
    hears("and so does a click on what is in it", "input colour Red")
    ok, why = agent.type(form, 'combobox "Colour"', "Blue")
    check(f"but not what can't be chosen: {why}", not ok and "no such choice" in why)
    agent.click(form, 'checkbox "Agree"')
    hears("a click checks a box", "input agree true")
    check("which the page then shows", "(checked)" in agent.read(form))
    agent.type(form, 'textbox "Letter"', "Hello")
    check("an editor takes text", soon(lambda: 'textbox "Letter" "Hello"' in agent.read(form), True))
    agent.type(form, 'Date "Day"', "2027-01-02")
    hears("a date can be typed", "input day 2027-01-02")
    check("and doesn't get into the editor", 'textbox "Letter" "Hello"' in agent.read(form))
    ok, why = agent.type(form, 'Date "Day"', "tomorrow")
    check(f"what is no date changes nothing: {why}", not ok and "take that" in why and "2027" in agent.read(form))
    agent.type(form, 'textbox "Search"', "knui", enter=True)
    hears("a field hears Enter", "search Enter knui")
    hears("and that it has the keyboard", "search has the keyboard")
    agent.click(form, 'button "Menu"')
    check("a menu that opens at the press opens", "Choice" in agent.read(form, "Choice"))
    agent.click(form, 'button "Choice"')
    hears("and stays open for a choice", "chosen")
    hears("a field hears that it lost the keyboard", "search has it no more")
    agent.click(form, 'button "Far"')
    hears("a click scrolls to what is far down", "far true")
    once = agent.number(form, 'button "Once"')
    agent.use("click", page=form, element=once)
    ok, why = agent.use("click", page=form, element=once)
    check(f"what the page removed can't be clicked: {why}", not ok and "any more" in why)
    ok, why = agent.type(form, 'button "Far"', "text")
    check(f"nor can a button be typed in: {why}", not ok and "no field" in why)
    check("what is disabled has no number", '] button "Off"' not in agent.read(form) and 'button "Off" (disabled)' in agent.read(form))
    check("the page couldn't mislead it", said("tricked") == 0)

    count = lambda: (int(shell_eval("global.get_window_actors().length")), len(layout()["spaces"][0]["panel"]["views"]))
    before = count()
    agent.click(form, 'button "Window"')
    hears("a click opens no window", "window null")
    agent.click(form, 'link "New page"')
    agent.click(form, 'link "Download"')
    agent.click(form, 'button "Upload')
    settled(1)
    check("nor a tab or a dialog, and saves no file", count() == before and not portal.asked and not (saved.exists() and any(saved.iterdir())))
    here = says(pointer, mine, "pwd").strip()
    check("all that leaves the keyboard in the shell", here == str(mine))

    begin = time.monotonic()
    ok, why = agent.click(form, 'button "Confirm"')
    check(f"a dialog is for the user: {why}", not ok and "dialog" in why and time.monotonic() - begin < 3)
    settled(1)
    screenshot("dialog")
    ok, why = agent.use("read", page=form)
    check(f"and holds up all else: {why}", not ok and "dialog" in why)
    click_at(pointer, right_side() - 92, page_corner()[1] + 18)
    check("until they answered", "Send" in agent.read(form, "Send"))
    hears("as they like", "sure true")
    far = agent.number(form, 'button "Far"')
    agent.click(form, 'button "Later"')
    ok, why = agent.use("click", page=form, element=far)
    check(f"a click that waits for the page hears of a dialog: {why}", not ok and "dialog" in why)
    settled(0.5)
    pointer.key(ENTER)
    hears("the user answers that", "later undefined")
    time.sleep(3)
    check("and the click isn't done after all", said("far true") == 1)
    agent.click(form, 'button "Send"')
    check("a click sends a form", "page/sent?name=" in agent.read(form, "page/sent"))
    # Else the page that has the keyboard since the dialog would stay before the new one.
    click_at(pointer, *(place + 100 for place in pane_corner()))
    other = agent.open(f"{SITE}/form")
    agent.type(other, 'textbox "Alone"', "text", enter=True)
    check("Enter sends a form without a button", "page/sent?elements=text" in agent.read(other, "page/sent"))
    other = agent.open(f"{SITE}/form")
    agent.click(other, 'button "Leave"')
    wait_for("other site", lambda: said("loaded elsewhere"), 5)
    settled(0.5)
    agent.refused(other, "another site")
    ok, why = agent.use("click", page=other, element=once)
    check(f"nothing is clicked on another site: {why}", not ok and "hasn't answered" in why)

    ids = lambda: [view["Page"]["id"] for view in layout()["spaces"][0]["panel"]["views"]]
    closes = lambda number, who=agent: who.use("close", page=number)
    ok, why = closes(other)
    check(f"an agent closes its page, also one that asks: {why}", ok and soon(lambda: other in ids(), False) is False)
    there = f"http://localhost:{PORT}/page/there"
    asked = agent.open(there)
    agent.refused(asked, "hasn't answered")
    check("which is no answer of the user", closes(asked)[0] and closes(agent.open(there))[0])
    ok, why = closes(other)
    check(f"what is closed can't be closed again: {why}", not ok and "no such page" in why)
    second = Agent("Second")
    second.refused(form, "is at another site now")
    ok, why = closes(form, second)
    check(f"nor can another agent close it: {why}", not ok and "no such page" in why and form in ids())
    check("the agent that opened it can", closes(form)[0])
    ok, why = second.use("open", url=f"{SITE}/page/second")
    check(f"which is no answer to the other one either: {why}", ok and "only once the user allows it" in why)
    second.leave()
    last = ids()[-1]
    while (opened := agent.use("open", url=f"{SITE}/page/more"))[0]:
        last = int(opened[1].split()[1])
    check(f"there is place for ten pages: {opened[1]}", soon(lambda: len(ids()), 10) == 10 and "Close one" in opened[1])
    check("and for another once one is closed", closes(last)[0])
    last = agent.open(f"{SITE}/page/last")
    agent.read(last, "page/last")
    here = says(pointer, mine, "pwd").strip()
    check("the keyboard is still in the shell", here == str(mine))
    click_at(pointer, page_corner()[0] + 100, page_corner()[1] + 300)
    titled("last")
    ok, why = closes(last)
    check(f"a page that has the user's keyboard stays: {why}", not ok and "keyboard" in why and last in ids())
    click_at(pointer, *(place + 100 for place in pane_corner()))
    settled(0.5)
    check("until they leave it", closes(last)[0] and soon(lambda: last in ids(), False) is False)
    kill(app)


def pictures(pointer, site):
    """An agent sees its pages, also those out of sight."""
    said = lambda line: site.read_text().splitlines().count(line)
    colours = {"red": (255, 0, 0), "green": (0, 128, 0), "blue": (0, 0, 255), "yellow": (255, 255, 0)}

    def middle(what, taken, colour):
        at = taken.get_rowstride() * (taken.get_height() // 2) + taken.get_n_channels() * (taken.get_width() // 2)
        seen = tuple(taken.get_pixels()[at:at + 3])
        check(f"{what}: {taken.get_width()}x{taken.get_height()} {seen}", all(abs(a - b) < 12 for a, b in zip(seen, colours[colour])))
        return taken.get_width(), taken.get_height()

    def told():
        """Whether the first page was told that it is in sight, each time."""
        settled(0.5)
        words = agent.read(first, "Told:").replace('"', " ").split()
        return [word for word in words if word in ("visible", "hidden")]

    shows = lambda what, page, colour: middle(what, agent.picture(page), colour)
    app = terminal(pointer, new_folder("mine"))
    agent = Agent("Tester")
    first = agent.open(f"{SITE}/colour/red")
    ok, why = agent.use("screenshot", page=first)
    check(f"there is no picture before the user allows it: {why}", not ok)
    pointer.move(right_side() - 110, page_corner()[1])
    time.sleep(1)
    click_at(pointer, right_side() - 110, page_corner()[1] + 18)
    agent.read(first, "Next")
    in_sight = shows("a page in sight shows", first, "red")
    second = agent.open(f"{SITE}/colour/green")
    agent.read(second, "Next")
    settled(1)
    check("a page behind another has the same size", shows("and shows", first, "red") == in_sight)
    shows("the one before it shows too", second, "green")
    screenshot("before")
    check("a page behind goes elsewhere", agent.click(first, 'link "Next"')[0])
    shows("its picture right after that is new", first, "blue")
    check(f"after which it is out of sight again: {told()}", told()[-2:] == ["visible", "hidden"])
    check("a click after it is done", agent.click(first, 'button "Paint"')[0])
    shows("and shows", first, "yellow")
    left, top = page_corner()
    middle("while the user still sees the other", picture(left, top, 400, 400), "green")

    def meanwhile(tab):
        """What the first page is told in the end if the user goes to a tab while it loads for a picture."""
        agent.click(first, 'button "Load"')
        taken = []
        asks = threading.Thread(target=lambda: taken.append(agent.use("screenshot", page=first)[0]))
        asks.start()
        time.sleep(0.4)
        click_at(pointer, left + 35 + 110 * tab, top - BAR - TOP // 2)
        check("the picture still waits", not taken)
        asks.join()
        check("and is taken", taken == [True])
        settled(1)
        return told()[-1]

    check("a page that the user shows during its picture stays in sight", meanwhile(0) == "visible")
    middle("on the screen too", picture(left, top, 400, 400), "yellow")
    check("and one that they leave is out of sight after it", meanwhile(1) == "hidden")
    middle("behind the other", picture(left, top, 400, 400), "green")
    pointer.key(CTRL, SHIFT, ord("g"))
    settled(1)
    check("the panel can be hidden", picture(left + 200, top + 200, 9, 9).get_pixels()[1] < 90)
    shows("a page of a hidden panel shows", second, "green")
    agent.click(second, 'link "Next"')
    shows("also right after it went elsewhere", second, "blue")
    pointer.key(CTRL, SHIFT, ord("g"))
    settled(1)
    agent.click(first, 'button "Leave"')
    wait_for("other site", lambda: said("loaded elsewhere"), 5)
    settled(0.5)
    ok, why = agent.use("screenshot", page=first)
    check(f"there is none of another site: {why}", not ok and "another site" in why)
    noise = agent.open(f"{SITE}/noise")
    agent.read(noise)
    maximise()
    widen(pointer)
    settled(1)
    taken = agent.picture(noise)
    size = max(path.stat().st_size for path in OUT.glob("picture-*.jpg"))
    check(f"a big page fits in a picture: {taken.get_width()}x{taken.get_height()}, {size / 1e6:.1f} MB", size < 5e6)
    hung = agent.open(f"{SITE}/hang")
    wait_for("page that hangs", lambda: "open yet" not in agent.use("screenshot", page=hung)[1], 15)
    time.sleep(1)
    started = time.monotonic()
    ok, why = agent.use("screenshot", page=hung)
    check(f"nor of a page that hangs: {why}", not ok and time.monotonic() - started < 15)
    kill(app)


def lend(pointer, site):
    """The user lends agents a page of their own, for the site that it is at."""
    said = lambda line: site.read_text().splitlines().count(line)
    saved = pathlib.Path(os.environ["HOME"]) / "Downloads"
    shutil.rmtree(saved, ignore_errors=True)
    portal = Portal()
    saves = lambda: saved.exists() and any(saved.iterdir())
    agent = Agent("Tester")
    # GNOME makes the virtual keyboard at the first key, which the app then can't see: press Shift.
    pointer.key(SHIFT)
    app = open_app(f"{SITE}/page/mine", "mine")
    left, top = page_corner()
    pointer.move(left, top)
    time.sleep(1)
    number = layout()["spaces"][0]["panel"]["views"][0]["Page"]["id"]
    robot = lambda: press_sign(pointer)
    allow = right_side() - 110, top + 30

    def visit(path, title):
        go_to(pointer, f"{SITE}/{path}")
        titled(title)
        # A press just after a page came to another site doesn't count.
        time.sleep(0.7)

    def ends(act, within, tool="read", **more):
        """Whether an agent that uses a page that is busy hears soon after an act that it may not."""
        heard = []
        asks = threading.Thread(target=lambda: heard.append((*agent.use(tool, page=number, **more), time.monotonic())))
        asks.start()
        time.sleep(1)
        act()
        begin = time.monotonic()
        asks.join(20)
        ok, why, at = heard[0]
        return not ok and "any more" in why and at < begin + within

    robot()
    settled(1)
    screenshot("lend")
    agent.refused(number, "no such page")
    robot()
    pointer.click()
    pointer.move(*allow)
    pointer.click()
    time.sleep(1)
    pointer.type(" ")
    settled(0.5)
    agent.refused(number, "no such page")
    check("an answer that comes too soon allows nothing, nor does the next space", soon(lambda: said("typed mine  "), 1) == 1)
    click_at(pointer, *allow)
    check("the user can lend a page of their own", "page \"mine\"" in agent.read(number))
    ok, pages = agent.use("list")
    check(f"which the list says: {pages}", ok and f"{SITE}/page/mine (the user's own" in pages)
    ok, why = agent.use("close", page=number)
    check(f"but not to close: {why}", not ok and "can't close others" in why)
    other = Agent("Other")
    check("to all agents", other.use("read", page=number)[0])
    other.leave()
    screenshot("lent")
    pointer.type("b")
    wait_for("letter", lambda: said("typed mine  b"), 5)
    check("and the keyboard is back in the page", True)

    go_to(pointer, f"{SITE}/file")
    wait_for("download", lambda: said("file asked for"), 5)
    settled(1)
    check("then it saves no files", not saves())
    visit("browse", "browse")
    count = lambda: int(shell_eval("global.get_window_actors().length"))
    before = count()
    for row in (0, 3):
        click_at(pointer, left + 100, top + 40 + 60 * row)
        time.sleep(1)
    check("and opens no windows and no dialogs for files", count() == before and not portal.asked)

    go_to(pointer, f"{SITE}/elsewhere")
    wait_for("other site", lambda: said("loaded elsewhere"), 5)
    settled(0.5)
    agent.refused(number, "no such page")
    visit("page/mine", "mine")
    agent.refused(number, "no such page")
    check("a page that went to another site is the user's again, also when it is back", True)
    robot()
    check("the user is told once what it means", agent.use("read", page=number)[0])
    pointer.click()
    pointer.click()
    settled(1)
    agent.refused(number, "no such page")
    check("a double click on the robot only takes the page back", True)

    time.sleep(0.5)
    robot()
    visit("hang", "Hang")
    check("another site ends what an agent does", ends(lambda: go_to(pointer, f"{SITE}/elsewhere"), 3))
    wait_for("other site", lambda: said("loaded elsewhere") == 2, 5)
    pointer.click()
    settled(1)
    agent.refused(number, "no such page")
    check("a press that comes just after doesn't lend the page there", shell_eval("global.display.focus_window.title") == "elsewhere")

    visit("form", "Form")
    robot()
    pages = lambda: len(layout()["spaces"][0]["panel"]["views"])
    link = agent.number(number, 'link "New page"')
    click_at(pointer, left + 300, top + 500)
    agent.use("click", page=number, element=link)
    settled(1)
    check("an agent's click opens no tab, also just after one of the user", pages() == 1)
    far = agent.number(number, 'button "Far"')
    agent.click(number, 'button "Load"')
    pointer.move(left + PANEL - 1 - 2 * GAP - 18, top - BAR // 2)
    check("a press ends a click that waits for the page", ends(pointer.click, 0.2, "click", element=far))
    time.sleep(3)
    check("so that it never comes", said("far true") == 0)
    robot()
    visit("hang", "Hang")
    check("another press ends it at once", ends(pointer.click, 0.2))
    agent.refused(number, "no such page")
    time.sleep(0.5)
    robot()
    check("the page is lent again", f"{SITE}/hang" in agent.use("list")[1])
    os.kill(engine_process(), signal.SIGKILL)
    time.sleep(1)
    wait_for("another engine", engine_process, 10)
    visit("page/mine", "mine")
    agent.refused(number, "no such page")
    check("another engine lends nothing", True)
    robot()
    agent.read(number)
    robot()
    agent.refused(number, "no such page")
    click_at(pointer, *(place + 100 for place in pane_corner()))
    of_agent = agent.open(f"{SITE}/page/agent")
    settled(1)
    pointer.move(left + PANEL - 1 - 2 * GAP - 18, top - BAR // 2)
    check("an agent closes its page before the user's", agent.use("close", page=of_agent)[0])
    time.sleep(0.2)
    pointer.click()
    settled(1)
    agent.refused(number, "no such page")
    check("a press that was for the closed page doesn't lend the one that shows then", True)
    pointer.click()
    check("but a later one does", "page \"mine\"" in agent.read(number))
    pointer.click()
    settled(0.5)
    click_at(pointer, left + 300, top + 300)
    go_to(pointer, f"{SITE}/file")
    check("and the page saves files again", soon(saves, True))
    kill(app)


def login(pointer, site):
    """A login must outlive the app, however it ends. Each address has cookies of its own."""
    def said(line):
        return site.read_text().splitlines().count(line)

    # GNOME makes the virtual keyboard at the first key, which the app then can't see: press Shift.
    pointer.key(0xFFE1)
    time.sleep(0.5)
    for host, how in (("127.0.0.1", "kill -9"), ("localhost", "Ctrl-C")):
        url = f"http://{host}:{PORT}/"
        app = open_app(url, "Login")
        homes = said("home: logged in")
        log_in(pointer, said)
        check("typing, clicks and login", True)
        begin = time.time()
        if how == "Ctrl-C":
            os.killpg(app.pid, signal.SIGINT)
            wait_for("closed window", lambda: not shell_eval("global.display.focus_window?.title"), 5)
        else:
            kill(app)
        app = open_app(url, "Home")
        check(f"still logged in {time.time() - begin:.1f} s after {how}", said("home: logged in") > homes + 1)
        kill(app)
        gone("kill -9")


try:
    main()
finally:
    stop_all()
