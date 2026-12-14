//! 通知正文不进入配置或日志。当前 Windows 用户解密，B 站 UID 隔离不同账号。
use crate::lua::{BusyGuard, Lua};
use std::{
    ffi::c_int,
    fs,
    io::{self, Read, Write},
    path::PathBuf,
};
use windows::Win32::{
    Foundation::{HLOCAL, LocalFree},
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

const LIMIT: usize = 4 * 1024 * 1024;

fn crypt(bytes: &[u8], uid: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    let blob = |data: &[u8]| CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let input = blob(bytes);
    let scope = blob(uid);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: 输入与账号附加熵在调用期间只读且长度均有界；输出由 DPAPI 分配，复制后用 LocalFree 释放。
    unsafe {
        let flags = CRYPTPROTECT_UI_FORBIDDEN;
        if protect {
            CryptProtectData(&input, None, Some(&scope), None, None, flags, &mut out)
        } else {
            CryptUnprotectData(&input, None, Some(&scope), None, None, flags, &mut out)
        }
        .map_err(|_| io::Error::other("DPAPI"))?;
        let result = if out.cbData == 0 || out.pbData.is_null() {
            Err(io::ErrorKind::InvalidData.into())
        } else {
            Ok(std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec())
        };
        let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
        result
    }
}

fn storage(root: PathBuf, uid: &str, data: Option<Vec<u8>>) -> io::Result<Vec<u8>> {
    let dir = root.join("Island/state/bilibili");
    let path = dir.join(format!("{uid}.dat"));
    let Some(data) = data else {
        let file = match fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        file.take((LIMIT + 4096) as u64).read_to_end(&mut bytes)?;
        return crypt(&bytes, uid.as_bytes(), false);
    };
    if data.is_empty() || data.len() > LIMIT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let encrypted = crypt(&data, uid.as_bytes(), true)?;
    fs::create_dir_all(dir)?;
    // 先落完整密文，再同目录替换。崩溃或磁盘写满不能截断上次的记录。
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = fs::File::create(&tmp)
        .and_then(|mut file| {
            file.write_all(&encrypted)?;
            file.sync_all()
        })
        .and_then(|_| fs::rename(&tmp, path));
    if let Err(error) = result {
        let _ = fs::remove_file(tmp);
        return Err(error);
    }
    Ok(Vec::new())
}

pub(super) extern "C-unwind" fn archive(lua: Lua) -> c_int {
    let Some(uid) = lua.text(1).ok().filter(|id| super::valid_id(id)) else {
        return lua.failure("invalid account");
    };
    let Some(root) = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    else {
        return lua.failure("no local storage");
    };
    let data = match lua.kind(2) {
        -1 | 0 => None,
        super::lua::STRING => lua.bytes(2).ok(),
        _ => return lua.failure("invalid archive"),
    };
    let result = {
        let _busy = BusyGuard::enter(lua);
        storage(root, &uid, data)
    };
    match result {
        Ok(bytes) => {
            lua.push_bytes(&bytes);
            1
        }
        Err(_) => lua.failure("notification storage unavailable"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_archive_survives_restart_and_rejects_other_accounts() {
        let root = std::env::temp_dir().join(format!("island-bili-{}", std::process::id()));
        let body = b"private-message";
        storage(root.clone(), "123", Some(body.to_vec())).unwrap();
        let file = root.join("Island/state/bilibili/123.dat");
        let raw = fs::read(&file).unwrap();
        assert!(!raw.windows(body.len()).any(|w| w == body));
        assert!(crypt(&raw, b"456", false).is_err());
        assert_eq!(storage(root.clone(), "123", None).unwrap(), body);
        assert!(storage(root.clone(), "123", Some(vec![])).is_err());
        assert_eq!(fs::read(&file).unwrap(), raw);
        storage(root.clone(), "123", Some(b"updated".to_vec())).unwrap();
        assert_eq!(storage(root.clone(), "123", None).unwrap(), b"updated");
        fs::remove_file(file).unwrap();
        fs::remove_dir(root.join("Island/state/bilibili")).unwrap();
        fs::remove_dir(root.join("Island/state")).unwrap();
        fs::remove_dir(root.join("Island")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
