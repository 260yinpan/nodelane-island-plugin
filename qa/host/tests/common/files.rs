#[path = "temp.rs"]
pub mod temp;
use std::fs;
pub use temp::TempDir as Files;

impl Files {
    pub fn shadow() -> Self {
        // 同时覆盖非 ASCII、空格和可能被命令行展开的字符。
        Self::with_plugins("Island 影子 🐚 & %TEMP%;")
    }

    pub fn with_plugins(prefix: &str) -> Self {
        let files = Self::in_temp(prefix).unwrap();
        fs::create_dir(files.dir.join("plugins")).unwrap();
        files
    }

    pub fn plugin(&self, id: &str, body: &str) {
        fs::write(
            self.dir.join("plugins").join(format!("{id}.lua")),
            format!("--[[\n==IslandPlugin==\n@id {id}\n@name {id}\n@version 1\n@api 1\n==/IslandPlugin==\n]]\n{body}"),
        )
        .unwrap();
    }
}
