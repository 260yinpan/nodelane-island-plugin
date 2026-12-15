//! 专用会话按凭据槽中的随机标识隔离，授权目录只使用标识摘要。
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf, Prefix},
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{
            BCRYPT_SHA256_ALG_HANDLE, BCryptHash, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN,
            CryptProtectData, CryptUnprotectData,
        },
    },
    core::{GUID, PCWSTR},
};

type Result<T> = std::result::Result<T, &'static str>;
const UNAVAILABLE: &str = "unavailable";
const MAX_BLOB: usize = 16 * 1024;
const FILE: &str = "authorization";
const REPARSE: u32 = 0x400;

pub fn valid(id: &str) -> bool {
    let Some(id) = id.strip_prefix("v2:") else {
        return false;
    };
    id.len() == 36
        && id.bytes().enumerate().all(|(i, ch)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                ch == b'-'
            } else {
                ch.is_ascii_hexdigit()
            }
        })
}

fn local(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
}

enum Access {
    Existing,
    Create,
}

fn directory(id: &str, access: Access) -> Result<PathBuf> {
    if !valid(id) {
        return Err(UNAVAILABLE);
    }
    let mut hash = [0u8; 32];
    // SAFETY: 系统提供 SHA-256 伪句柄，输入和摘要均在调用期间有效。
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, id.as_bytes(), &mut hash) }
        .ok()
        .map_err(|_| UNAVAILABLE)?;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let leaf = URL_SAFE_NO_PAD.encode(hash);
    let create = matches!(access, Access::Create);
    let mut path = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| local(p))
        .ok_or(UNAVAILABLE)?;
    for name in ["Island", "state", "nodeseek", &leaf] {
        path.push(name);
        if create {
            match fs::create_dir(&path) {
                Ok(()) => (),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
                _ => return Err(UNAVAILABLE),
            }
        }
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() && meta.file_attributes() & REPARSE == 0 => (),
            Err(e) if !create && e.kind() == ErrorKind::NotFound => (),
            _ => return Err(UNAVAILABLE),
        }
    }
    Ok(path)
}

pub fn browser_folder(id: &str) -> Result<PathBuf> {
    let path = directory(id, Access::Create)?.join("web");
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_dir() && m.file_attributes() & REPARSE == 0 => Ok(path),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(path),
        _ => Err(UNAVAILABLE),
    }
}

fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: 对当前独占缓冲区逐字节清零，避免在释放前被优化掉。
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}

// 只保留官网根路径适用的附属 Cookie。授权本身必须由登录窗口确认，不能由响应替换。
#[derive(Default, PartialEq)]
pub struct Cookies(Vec<u8>);

impl Drop for Cookies {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl Cookies {
    pub fn browser(&mut self, domain: &str, name: &str, value: &[u16], until: u64) {
        let sub = if domain.starts_with('.') {
            "TRUE"
        } else {
            "FALSE"
        };
        // 插件只发 HTTPS，导入时把适用范围收紧到安全连接。
        let mut line = format!("{domain}\t{sub}\t/\tTRUE\t{until}\t{name}\t");
        line.reserve(value.len());
        for &ch in value {
            if ch > 127 {
                wipe(&mut line.into_bytes());
                return;
            }
            line.push(ch as u8 as char);
        }
        self.add(&line);
        wipe(&mut line.into_bytes());
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        std::str::from_utf8(&self.0)
            .expect("已校验 Cookie 行")
            .lines()
    }

    // 使用 libcurl 的 Netscape 内存格式；不创建明文 Cookie 文件。
    pub fn add(&mut self, line: &str) {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        let mut fields = line.split('\t');
        let [
            Some(domain),
            Some(sub),
            Some("/"),
            Some(secure),
            Some(end),
            Some(name),
            Some(value),
        ] = std::array::from_fn(|_| fields.next())
        else {
            return;
        };
        if fields.next().is_some()
            || !matches!(
                (domain, sub),
                ("www.nodeseek.com", "FALSE") | (".nodeseek.com" | ".www.nodeseek.com", "TRUE")
            )
            || !matches!(secure, "TRUE" | "FALSE")
            || end.parse::<u64>().is_err()
            || matches!(name, "" | "session" | "token" | "sortBy")
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c))
            || value.is_empty()
            || !value.bytes().all(|c| c.is_ascii_graphic() && c != b';')
            || name.len() + value.len() > 4096
            || self.0.len() + line.len() + 1 > 8192
        {
            return;
        }
        self.0.extend(line.as_bytes());
        self.0.push(b'\n');
    }
}

pub struct Grant {
    auth: Vec<u8>,
    pub cookies: Cookies,
}

impl Drop for Grant {
    fn drop(&mut self) {
        wipe(&mut self.auth);
    }
}

impl Grant {
    // 首八字节是站点给出的到期时间。零代表只在当前工作线程中保留。
    pub fn new(name: &str, value: &[u16], until: u64, agent: &str) -> Result<Self> {
        if !matches!(name, "session" | "token") || value.is_empty() || value.len() > 4096 {
            return Err("unauthorized");
        }
        let mut raw = Vec::with_capacity(10 + name.len() + value.len() + agent.len());
        raw.extend(until.to_le_bytes());
        raw.extend(name.as_bytes());
        raw.push(b'=');
        let mut grant = Self {
            auth: raw,
            cookies: Cookies::default(),
        };
        for &ch in value {
            let byte = u8::try_from(ch).map_err(|_| "invalid")?;
            if byte == 0 {
                return Err("invalid");
            }
            grant.auth.push(byte);
        }
        grant.auth.push(0);
        grant.auth.extend(agent.as_bytes());
        grant.headers()?;
        Ok(grant)
    }

    pub fn headers(&self) -> Result<(&str, &str)> {
        let (time, data) = self.auth.split_at_checked(8).ok_or(UNAVAILABLE)?;
        let end = u64::from_le_bytes(time.try_into().map_err(|_| UNAVAILABLE)?);
        if end > 0
            && end
                <= SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(|_| UNAVAILABLE)?
                    .as_secs()
        {
            return Err("expired");
        }
        // 旧授权只存 Cookie；新授权用 Cookie 中不允许的 NUL 分隔登录 UA。
        let data = std::str::from_utf8(data).map_err(|_| UNAVAILABLE)?;
        let (header, agent) = data.split_once('\0').unwrap_or((data, "NodeLane Island"));
        let (name, value) = header.split_once('=').ok_or(UNAVAILABLE)?;
        if !matches!(name, "session" | "token")
            || agent.trim().is_empty()
            || agent.len() > 1024
            || !agent.bytes().all(|c| c.is_ascii_graphic() || c == b' ')
            || value.is_empty()
            || value.len() > 4096
            || !value
                .bytes()
                .all(|c| c.is_ascii_graphic() && !matches!(c, b';' | b',' | b'"' | b'\\'))
        {
            return Err(UNAVAILABLE);
        }
        Ok((header, agent))
    }

    pub fn save(&self, id: &str) -> Result<()> {
        self.save_with(id, &self.cookies)
    }

    pub fn save_with(&self, id: &str, cookies: &Cookies) -> Result<()> {
        self.headers()?;
        if self.auth.starts_with(&[0u8; 8]) {
            return revoke(id, "unauthorized");
        }
        // 临时 Cookie 只在当前工作线程有效，不能因有长期登录授权而一并持久化。
        let mut raw = Vec::with_capacity(self.auth.len() + cookies.0.len());
        raw.extend(&self.auth);
        for line in cookies.lines() {
            if line.split('\t').nth(4) != Some("0") {
                raw.push(b'\n');
                raw.extend(line.as_bytes());
            }
        }
        let cipher = protect(id, &raw, true);
        wipe(&mut raw);
        replace(id, &cipher?)
    }

    fn decode(auth: Vec<u8>) -> Result<Self> {
        let mut grant = Self {
            auth,
            cookies: Cookies::default(),
        };
        // 跳过二进制时间戳；旧授权只有第一行。
        let data = grant.auth.get(8..).ok_or(UNAVAILABLE)?;
        if let Some(offset) = data.iter().position(|c| *c == b'\n') {
            for line in std::str::from_utf8(&data[offset + 1..])
                .map_err(|_| UNAVAILABLE)?
                .lines()
            {
                grant.cookies.add(line);
            }
            wipe(&mut grant.auth[8 + offset..]);
            grant.auth.truncate(8 + offset);
        }
        grant.headers()?;
        Ok(grant)
    }
}

fn protect(id: &str, bytes: &[u8], seal: bool) -> Result<Vec<u8>> {
    if !valid(id) || bytes.is_empty() || bytes.len() > MAX_BLOB {
        return Err(UNAVAILABLE);
    }
    let input = |s: &[u8]| CRYPT_INTEGER_BLOB {
        cbData: s.len() as u32,
        pbData: s.as_ptr().cast_mut(),
    };
    let entropy = input(id.as_bytes());
    let data = input(bytes);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI 同步借用输入，按当前用户和专属标识保护，不启用机器共享或提示框。
    unsafe {
        if seal {
            CryptProtectData(
                &data,
                PCWSTR::null(),
                Some(&entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &data,
                None,
                Some(&entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
        .map_err(|_| UNAVAILABLE)?;
        if out.pbData.is_null() {
            return Err(UNAVAILABLE);
        }
        let buffer = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let copy = buffer.to_vec();
        wipe(buffer);
        let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
        Ok(copy)
    }
}

fn replace(id: &str, data: &[u8]) -> Result<()> {
    let dir = directory(id, Access::Create)?;
    let temp = dir.join(format!("{:?}.tmp", GUID::new().map_err(|_| UNAVAILABLE)?));
    let mut file = fs::File::create_new(&temp).map_err(|_| UNAVAILABLE)?;
    let write = file.write_all(data).and_then(|_| file.sync_all());
    drop(file);
    write
        .and_then(|_| fs::rename(&temp, dir.join(FILE)))
        .map_err(|_| {
            let _ = fs::remove_file(temp);
            UNAVAILABLE
        })
}

pub fn load(id: &str) -> Result<Grant> {
    let path = directory(id, Access::Existing)?.join(FILE);
    let file = fs::File::options()
        .read(true)
        .custom_flags(0x0020_0000) // FILE_FLAG_OPEN_REPARSE_POINT
        .open(path)
        .map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                "unauthorized"
            } else {
                UNAVAILABLE
            }
        })?;
    let meta = file.metadata().map_err(|_| UNAVAILABLE)?;
    if !meta.is_file() || meta.file_attributes() & REPARSE != 0 {
        return Err(UNAVAILABLE);
    }
    let mut raw = Vec::new();
    file.take(MAX_BLOB as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| UNAVAILABLE)?;
    match raw.as_slice() {
        b"blocked" => Err("blocked"),
        b"expired" => Err("expired"),
        b"unauthorized" => Err("unauthorized"),
        _ => Grant::decode(protect(id, &raw, false)?),
    }
}

pub fn revoke(id: &str, reason: &'static str) -> Result<()> {
    let marker = match reason {
        "blocked" => b"blocked".as_slice(),
        "expired" => b"expired".as_slice(),
        _ => b"unauthorized".as_slice(),
    };
    if let Err(error) = replace(id, marker) {
        remove(&directory(id, Access::Existing)?.join(FILE))?;
        return Err(error);
    }
    Ok(())
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        _ => Err(UNAVAILABLE),
    }
}

pub fn clear(id: &str) -> Result<()> {
    let dir = directory(id, Access::Existing)?;
    remove(&dir.join(FILE))?;
    // 仅删除用户指定的专属目录，不枚举其他配置和浏览器。
    match fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        _ => Err(UNAVAILABLE),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn check_storage(id: &str) {
        assert!(!local(Path::new(r"\\example.invalid\share")));
        let guid = id.strip_prefix("v2:").unwrap();
        assert!(directory(guid, Access::Create).is_err());
        assert!(clear(guid).is_err());
        let dir = directory(id, Access::Create).unwrap();
        assert!(!dir.to_string_lossy().contains(id));
        let file = dir.join(FILE);
        let value = "synthetic-only".encode_utf16().collect::<Vec<_>>();
        let mut legacy = u64::MAX.to_le_bytes().to_vec();
        legacy.extend(b"session=synthetic-only");
        Grant::decode(legacy).unwrap().save(id).unwrap();
        assert_eq!(
            load(id).unwrap().headers(),
            Ok(("session=synthetic-only", "NodeLane Island"))
        );
        let mut grant = Grant::new("session", &value, u64::MAX, "test client/1").unwrap();
        grant
            .cookies
            .browser(".nodeseek.com", "theme", &value, 4102444800);
        grant
            .cookies
            .browser("www.nodeseek.com", "draft", &value, 0);
        grant
            .cookies
            .browser("other.invalid", "other", &value, 4102444800);
        for name in ["token", "session", "sortBy", "bad\r\nname"] {
            grant
                .cookies
                .browser(".nodeseek.com", name, &value, 4102444800);
        }
        assert_eq!(grant.cookies.lines().count(), 2);
        grant.save(id).unwrap();
        let mut cipher = fs::read(&file).unwrap();
        assert!(!cipher.windows(14).any(|v| v == b"synthetic-only"));
        let loaded = load(id).unwrap();
        assert_eq!(
            loaded.headers(),
            Ok(("session=synthetic-only", "test client/1"))
        );
        assert_eq!(
            loaded.cookies.lines().collect::<Vec<_>>(),
            [".nodeseek.com\tTRUE\t/\tTRUE\t4102444800\ttheme\tsynthetic-only"]
        );
        let other = format!("v2:{:?}", GUID::new().unwrap());
        replace(&other, &cipher).unwrap();
        assert!(load(&other).is_err());
        clear(&other).unwrap();
        cipher[0] ^= 1;
        replace(id, &cipher).unwrap();
        assert!(load(id).is_err());
        grant.save(id).unwrap();
        Grant::new("session", &value, 0, "test")
            .unwrap()
            .save(id)
            .unwrap();
        assert!(matches!(load(id), Err("unauthorized")));
        grant.save(id).unwrap();
        let lock = dir.join("web.lock");
        let held = fs::File::options()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(lock)
            .unwrap();
        assert!(clear(id).is_err());
        assert!(matches!(load(id), Err("unauthorized")));
        drop(held);
        clear(id).unwrap();
        clear(id).unwrap();
        assert!(!dir.exists());
    }
}
