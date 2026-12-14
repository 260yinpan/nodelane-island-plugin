#[path = "cdylib.rs"]
pub(super) mod cdylib;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::LazyLock,
};

pub fn install_stdlib(lib: &Path) -> io::Result<()> {
    const NAMES: [&str; 4] = ["utf8", "http", "json", "process"];
    static DIR: LazyLock<PathBuf> = LazyLock::new(|| cdylib::build(&NAMES, false));
    fs::create_dir_all(lib)?;
    for name in NAMES {
        fs::copy(
            DIR.join(format!("island_{name}.dll")),
            lib.join(format!("{name}.dll")),
        )?;
    }
    Ok(())
}
