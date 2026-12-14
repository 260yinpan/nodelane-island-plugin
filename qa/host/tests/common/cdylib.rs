#[path = "../../cargo_profile.rs"]
mod cargo_profile;
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
};

// cargo test 只生成测试程序。显式构建所需 DLL，并让同一工作树内的用例共享产物。
pub fn build(names: &[&str], test_exports: bool) -> PathBuf {
    const TRIPLE: &str = "x86_64-pc-windows-msvc";
    let exe = std::env::current_exe().unwrap();
    let profile = cargo_profile::profile(&exe).file_name().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut target = root.join("target");
    let mut cargo = Command::new(env!("CARGO"));
    cargo.current_dir(&root);
    if test_exports {
        // 夹具开放测试导出，不能污染加载、卸载测试用的发行 DLL。
        target.push(format!("{}-fixture", names.join("-")));
        cargo.arg("rustc");
    } else {
        cargo.arg("build");
    }
    cargo
        .args(["--locked", "--lib", "--target", TRIPLE, "--target-dir"])
        .arg(&target)
        .arg("--profile")
        .arg(if profile == "debug" {
            OsStr::new("dev")
        } else {
            profile
        });
    for name in names {
        cargo.arg("-p").arg(format!("island-{name}"));
    }
    if test_exports {
        cargo.args(["--", "--cfg", "test"]);
    }
    let output = cargo.output().unwrap();
    assert!(
        output.status.success(),
        "构建 {names:?} 失败：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    target.join(TRIPLE).join(profile)
}
