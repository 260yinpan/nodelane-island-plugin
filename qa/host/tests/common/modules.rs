#[path = "cdylib.rs"]
mod cdylib;
use std::{path::PathBuf, sync::LazyLock};

/// Build the distribution DLLs even when Cargo only built cdylib test harnesses.
pub fn artifacts() -> impl Iterator<Item = (&'static str, PathBuf)> {
    const NAMES: [&str; 6] = ["utf8", "http", "process", "media", "power", "devices"];
    static DIR: LazyLock<PathBuf> = LazyLock::new(|| cdylib::build(&NAMES, false));
    NAMES
        .into_iter()
        .map(|name| (name, DIR.join(format!("island_{name}.dll"))))
}
