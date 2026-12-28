//! Servers of the test's own, in the folder of the environment variable `KNUI_TEST_DIR`. Unix sockets
//! need a short path. Tests are skipped without it.

use std::path::PathBuf;
use std::{env, fs};

/// The folder, once this process and those it starts only see those servers.
pub fn folder() -> Option<PathBuf> {
    let Some(folder) = env::var_os("KNUI_TEST_DIR").map(PathBuf::from) else {
        println!("skipped: no KNUI_TEST_DIR");
        return None;
    };
    let runtime = folder.join("r");
    fs::create_dir_all(&runtime).unwrap();
    // SAFETY: called before any other thread starts.
    unsafe {
        env::set_var("XDG_RUNTIME_DIR", &runtime);
        env::set_var("XDG_STATE_HOME", folder.join("s"));
        env::set_var("XDG_CONFIG_HOME", folder.join("c"));
    }
    Some(folder)
}
