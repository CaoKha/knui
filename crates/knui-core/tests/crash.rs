//! Kills the app and knui-server at random moments. Whatever was going on, the next start must find
//! every pane with exactly one running terminal, and the programs that ran before still running.

mod private;
mod service;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{self, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use knui_core::wire::{self, Hello, State, Terminal, Terminals};
use knui_core::{Core, Direction, Palette, PaneId};
use service::{Random, Service};

const ROUNDS: u32 = 90;
const SETTLE: Duration = Duration::from_secs(10);
const MOST_PANES: usize = 8;

fn start() -> (Core, Receiver<()>) {
    let (wake, woken) = mpsc::sync_channel(1);
    let core = Core::start(
        env!("CARGO_BIN_EXE_knui-server").into(),
        BTreeMap::new(),
        Palette::default(),
        Arc::new(move || {
            let _ = wake.try_send(());
        }),
    );
    (core, woken)
}

fn terminal() -> Vec<String> {
    vec!["cat".into()]
}

/// The app: opens, splits and closes panes until it is killed.
fn misbehave(seed: u64, closed: &Path) -> ! {
    let mut random = Random(seed);
    let (mut core, woken) = start();
    loop {
        core.update();
        if let Some(workspace) = core.workspace_mut() {
            let panes: Vec<PaneId> = workspace.layout().panes().map(|pane| pane.id).collect();
            let some =
                (!panes.is_empty()).then(|| panes[random.below(panes.len() as u64) as usize]);
            match (random.below(4), some) {
                (0, Some(pane)) => {
                    // Written first, so the test knows which programs may be gone.
                    fs::write(closed.join(pane.0.to_string()), "").unwrap();
                    workspace.change().close(pane);
                }
                _ if panes.len() >= MOST_PANES => {}
                (1, Some(pane)) => {
                    workspace.change().split(pane, Direction::Down, terminal());
                }
                (2, Some(pane)) => {
                    workspace.change().open_tab(pane, terminal());
                }
                _ => {
                    workspace
                        .change()
                        .open_space("s".into(), "/".into(), terminal());
                }
            }
            core.update();
        }
        let _ = woken.recv_timeout(Duration::from_millis(random.below(100)));
    }
}

/// The process of each pane, as the server says.
fn running() -> BTreeMap<PaneId, u32> {
    let mut server = UnixStream::connect(wire::socket()).unwrap();
    wire::send(&mut server, &Hello::List).unwrap();
    let terminals: Terminals<'_> = wire::receive(&mut server).unwrap();
    let process = |(pane, terminal): (PaneId, Cow<'_, Terminal>)| match terminal.state {
        State::Running { pid } => (pane, pid),
        _ => panic!("{pane:?} is {terminal:?}"),
    };
    terminals.into_iter().map(process).collect()
}

/// Opens the app and waits until it has what its layout says. Also returns how many programs were lost at
/// their start, which a user starts again by hand.
fn settle() -> (HashSet<PaneId>, usize) {
    let (mut core, woken) = start();
    let deadline = Instant::now() + SETTLE;
    let mut lost = HashSet::new();
    loop {
        core.update();
        let workspace = core.workspace().filter(|workspace| workspace.is_settled());
        if let Some(workspace) = workspace {
            assert_eq!(core.problem(), None);
            let panes: HashSet<PaneId> = workspace.layout().panes().map(|pane| pane.id).collect();
            let failed = panes.iter().filter(|pane| {
                let state = workspace
                    .terminal(**pane)
                    .map(|terminal| &terminal.known.state);
                matches!(state, Some(State::Failed(why)) if why.contains("died while it started"))
            });
            let failed: Vec<PaneId> = failed.copied().collect();
            if failed.is_empty() {
                return (panes, lost.len());
            }
            let workspace = core.workspace_mut().expect("it was there above");
            for pane in failed {
                if lost.insert(pane) {
                    workspace.restart(pane);
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "not settled: {:?}",
            core.problem()
        );
        let _ = woken.recv_timeout(Duration::from_millis(100));
    }
}

fn main() {
    if let Some(seed) = env::var_os("KNUI_TEST_SEED") {
        let closed = env::var_os("KNUI_TEST_CLOSED").unwrap();
        misbehave(seed.to_str().unwrap().parse().unwrap(), Path::new(&closed));
    }
    let Some((service, folder)) = Service::prepare("crash") else {
        return;
    };
    let closed = folder.join("closed");
    fs::create_dir_all(&closed).unwrap();
    let seed = u64::from(process::id()) << 8 | 1;
    println!("seed {seed}");
    let mut random = Random(seed);
    let mut before: BTreeMap<PaneId, u32> = BTreeMap::new();
    let (mut kept, mut servers_killed, mut by_hand) = (0, 0, 0);
    for round in 0..ROUNDS {
        let mut app = Command::new(env::current_exe().unwrap())
            .env(
                "KNUI_TEST_SEED",
                (random.below(u64::MAX - 1) + 1).to_string(),
            )
            .env("KNUI_TEST_CLOSED", &closed)
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(random.below(400)));
        if round % 3 == 2 {
            service.kill();
            servers_killed += 1;
            thread::sleep(Duration::from_millis(random.below(900)));
        }
        app.kill().unwrap();
        app.wait().unwrap();

        let (panes, lost) = settle();
        by_hand += lost;
        let now = running();
        assert_eq!(
            now.keys().copied().collect::<HashSet<_>>(),
            panes,
            "round {round}"
        );
        for (pane, process) in &before {
            if !closed.join(pane.0.to_string()).exists() {
                assert_eq!(
                    now.get(pane),
                    Some(process),
                    "round {round}: {pane:?} lost its program"
                );
                kept += 1;
            }
        }
        before = now;
    }
    println!(
        "PASS: {ROUNDS} kills of the app and {servers_killed} of the server: each pane had its one terminal, and {kept} times a program was still the same. {by_hand} were lost at their start"
    );
}
