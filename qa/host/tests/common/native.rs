use std::{fs, path::Path, process::Command};

// counter 只依赖公开的 island.h；Lua C 示例另需宿主构建生成的导入库。
pub fn build_examples(dir: &Path, with_lua: bool) -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let vswhere = Path::new(&std::env::var_os("ProgramFiles(x86)").unwrap())
        .join("Microsoft Visual Studio/Installer/vswhere.exe");
    let vs = Command::new(vswhere)
        .args([
            "-latest",
            "-prerelease",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-utf8",
            "-property",
            "installationPath",
        ])
        .output()?;
    let installation = str::from_utf8(&vs.stdout)?.trim();
    assert!(
        vs.status.success() && !installation.is_empty(),
        "未找到 VS x64 C++ 工具"
    );
    let mut script = String::from(concat!(
        "@echo off\r\ncall \"%VCVARS%\" >nul || exit /b 1\r\n",
        "cl /nologo /W4 /WX /utf-8 /LD /MD /I\"%HOST%\\sdk\\include\" \"%EXAMPLES%\\native_counter\\counter.c\" /link /out:counter.dll || exit /b 1\r\n",
    ));
    if with_lua {
        script.push_str(concat!(
            "cl /nologo /W4 /WX /LD /MD /I\"%HOST%\\third_party\\luajit\\src\" sdk_probe.c \"%HOST%\\sdk\\lib\\lua51.lib\" /link /out:sdk_probe.dll || exit /b 1\r\n",
            "cl /nologo /W4 /WX /LD /MD /I\"%HOST%\\third_party\\luajit\\src\" \"%EXAMPLES%\\lua_c\\add.c\" \"%HOST%\\sdk\\lib\\lua51.lib\" /link /out:add.dll\r\n",
        ));
    }
    fs::write(dir.join("build.cmd"), script)?;
    let output = Command::new("cmd.exe")
        .args(["/d", "/c", r".\build.cmd"])
        .current_dir(dir)
        .env(
            "VCVARS",
            Path::new(installation).join("VC/Auxiliary/Build/vcvars64.bat"),
        )
        .env("HOST", root.join("../island"))
        .env("EXAMPLES", root.join("sdk/examples"))
        .output()?;
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
