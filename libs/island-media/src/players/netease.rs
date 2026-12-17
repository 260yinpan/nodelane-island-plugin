//! 网易云 3.x 可关闭 SMTC，或只上报播控。日志事件与本地快照移植自
//! netease-cloudmusic-detector、Wisland v1.3.0 的 services/netease.py（MIT，随包附许可）。
mod cleardesk;

use super::{Bridge, LocalControl, LocalTarget, Playback, Profile, STANDARD, Supplement};
use crate::{
    media::{Command, Manager, Source, State, Track, changed},
    timeline::{Timeline, now},
};
use serde_json::Value;
use std::{
    env,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    os::windows::io::AsRawHandle,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HANDLE},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_NOTIFY_CHANGE_FILE_NAME,
            FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification,
            FindFirstChangeNotificationW, FindNextChangeNotification, GetFileInformationByHandle,
        },
    },
    core::{Error, HSTRING, Result},
};

const APP: &str = "cloudmusic.exe";
pub(super) const PROFILE: Profile = Profile {
    ids: &[
        "cloudmusic",
        "netease.cloudmusic",
        "neteasecloudmusic",
        "网易云音乐",
    ],
    supplement: Some(open),
    bridge: Some(Bridge {
        // InfLink-rs 将曲目编号写入流派。标记只用于匹配同曲，不授予播控权限。
        song_id: |p| {
            p.Genres()
                .ok()?
                .into_iter()
                .find_map(|g| song_id(&g.to_string_lossy()))
        },
        same_song,
    }),
    ..STANDARD
};

fn song_id(genre: &str) -> Option<u64> {
    let id = genre.strip_prefix("NCM-")?;
    if !id.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    id.parse().ok().filter(|&v| v > 0)
}

fn same_artist(native: &str, full: &str) -> bool {
    let native = native.trim();
    !native.is_empty()
        && (native == full
            || full.split('/').next() == Some(native)
            || native.replace(" / ", "/").replace('、', "/") == full)
}

fn same_song(native: &Track, enhanced: &Track) -> bool {
    // 客户端可能省略专辑或只写首位歌手，增强会话用「 / 」连接歌手。
    !native.title.trim().is_empty()
        && native.title.trim() == enhanced.title.trim()
        && same_artist(&native.artist, &enhanced.artist.trim().replace(" / ", "/"))
        && (native.album.is_empty() || enhanced.album.is_empty() || native.album == enhanced.album)
}

struct Log {
    reader: Arc<Reader>,
    change: Option<HANDLE>,
    probe: Option<Probe>,
}

#[derive(Debug)]
struct Reader {
    path: PathBuf,
    events: Mutex<Events>,
}

impl Reader {
    fn read(&self, now: f64) -> io::Result<MutexGuard<'_, Events>> {
        let mut events = self.events.lock().expect("NetEase log lock");
        events.read(File::open(&self.path)?, now)?;
        Ok(events)
    }

    fn for_control(&self) -> io::Result<Events> {
        // 长暂停后加载事件可能已滑出预读窗口。复制监听游标再补读，不能在校时与探测之间改写监听状态。
        let mut events = self.events.lock().expect("NetEase log lock").clone();
        events.read(File::open(&self.path)?, now())?;
        Ok(events)
    }
}

// 只缓存能力，不保留跨进程控件。切歌、窗口还原或命令回读时重新探测。
struct Probe {
    target: Arc<Target>,
    layout: bool,
    at: f64,
    toggle: bool,
    previous: bool,
    next: bool,
    seek: bool,
}

impl Log {
    fn probe(&mut self, song: &Song, refresh: bool) -> Option<&Probe> {
        let resource = song.resource;
        let host = cleardesk::host(resource.pid)?;
        let layout = !song.trial && cleardesk::can_locate_bar(host);
        let at = now();
        if refresh
            || self.probe.as_ref().is_none_or(|p| {
                // CEF 刚启动或换页时可能暂时不提供控件，不能永久记住一次失败。
                let incomplete = !p.toggle || !p.previous || !p.next || layout && !p.seek;
                p.target.resource != resource || p.layout != layout || incomplete && at - p.at >= 3.
            })
        {
            let controls = cleardesk::Controls::find(host, resource.pid);
            let can = |command| controls.as_ref().and_then(|c| c.button(command)).is_some();
            self.probe = Some(Probe {
                target: Arc::new(Target {
                    resource,
                    reader: self.reader.clone(),
                }),
                layout,
                at,
                toggle: can(Command::Toggle),
                previous: can(Command::Previous),
                next: can(Command::Next),
                seek: layout
                    && controls.is_some_and(|c| c.prepare_seek(resource.pid, 0.5).is_some()),
            });
        }
        self.probe.as_ref()
    }
}

fn open() -> Option<Box<dyn Supplement>> {
    let dir = PathBuf::from(env::var_os("LOCALAPPDATA")?).join("NetEase/CloudMusic");
    (dir.is_absolute() && dir.is_dir()).then(|| Box::new(listen(dir)) as Box<dyn Supplement>)
}

fn listen(dir: PathBuf) -> Log {
    // SAFETY: 只在缺失系统会话、时间轴或封面时监听这一层目录。先订阅再读取，避免漏掉切歌。
    let change = unsafe {
        FindFirstChangeNotificationW(
            &HSTRING::from(dir.as_path()),
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE,
        )
    }
    .ok();
    Log {
        reader: Arc::new(Reader {
            path: dir.join("cloudmusic.elog"),
            events: Mutex::default(),
        }),
        change,
        probe: None,
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        if let Some(handle) = self.change {
            // SAFETY: 每个目录通知句柄只在停止等待后释放一次。
            let _ = unsafe { FindCloseChangeNotification(handle) };
        }
    }
}

impl Supplement for Log {
    fn poll_ms(&self, readback: bool) -> Option<u32> {
        // 常驻写入句柄会合并目录通知。仅客户端运行时补读，命令后按 ClearDesk 的间隔提前取一次位置。
        cleardesk::window().map(|_| if readback { 60 } else { 300 })
    }

    fn signal(&self) -> Option<HANDLE> {
        self.change
    }

    fn rearm(&mut self) -> bool {
        // SAFETY: 本线程独占目录通知句柄，等待完成后再重新布防。
        self.change
            .is_some_and(|handle| unsafe { FindNextChangeNotification(handle) }.is_ok())
    }

    fn matched(
        &mut self,
        track: &Track,
        rate: f64,
        now: f64,
        need_timeline: bool,
        refresh: bool,
    ) -> Option<Playback> {
        let mut events = self.reader.read(now).ok()?;
        let song = events.song.as_mut()?;
        let timeline = song.matched(track)?;
        // 有系统会话时播放状态以 SMTC 为准。
        timeline.set_rate(rate, now);
        let timeline = *timeline;
        // 不持锁查询跨进程控件；仅补图或试听时跳过探测。
        let song = song.clone();
        drop(events);
        let seek = if need_timeline && !song.trial {
            self.probe(&song, refresh)
                .filter(|p| p.seek)
                .map(|p| p.target.clone() as LocalTarget)
        } else {
            None
        };
        // 同名歌曲可能收录在多张专辑。两端都给出专辑名时不能串图。
        let album = song.metadata.as_ref().map_or("", |t| t.album.as_str());
        let url = song
            .cover_url
            .filter(|_| album.is_empty() || track.album.is_empty() || album == track.album);
        Some((timeline, seek, url))
    }

    fn standalone(&mut self, manager: &Manager, refresh: bool) -> Option<State> {
        // 仅有旧日志不能激活卡片；须有同一进程的网易云主窗和实际加载的播放资源。
        cleardesk::window()?;
        let song = self.reader.read(now()).ok()?.song.clone()?;
        let timeline = song.timeline?;
        let track = song.track()?;
        let probe = self.probe(&song, refresh)?;
        Some(State {
            source: Source::Local(manager.clone(), probe.target.clone()),
            track,
            cover_url: song.cover_url,
            is_video: false,
            status: status(timeline),
            can_play: false,
            can_pause: false,
            can_toggle: probe.toggle,
            can_previous: probe.previous,
            can_next: probe.next,
            can_seek: probe.seek,
            timeline,
        })
    }
}

fn status(timeline: Timeline) -> &'static str {
    if timeline.rate == 0. {
        "paused"
    } else {
        "playing"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Resource {
    pid: u32,
    id: u64,
}

impl Resource {
    fn matches(self, native: &Track, local: &Track) -> bool {
        // 日志与 SMTC 先后顺序不固定，读进度和发送命令都要防止同名换歌。
        native.song_id.is_none_or(|id| id == self.id)
            && local.song_id == Some(self.id)
            && !local.title.is_empty()
            && local.title == native.title.trim()
            && same_artist(&native.artist, &local.artist)
    }
}

#[derive(Debug)]
struct Target {
    resource: Resource,
    reader: Arc<Reader>,
}

impl LocalControl for Target {
    fn identity(&self) -> (u32, u64) {
        (self.resource.pid, self.resource.id)
    }

    fn matches(&self, native: &Track, local: &Track) -> bool {
        self.resource.matches(native, local)
    }

    fn control(
        &self,
        command: Command,
        check: &dyn Fn(&Track, &str) -> Result<()>,
    ) -> Result<bool> {
        let resource = self.resource;
        let controls = cleardesk::host(resource.pid)
            .and_then(|host| cleardesk::Controls::find(host, resource.pid))
            .ok_or_else(|| Error::new(E_FAIL, "NetEase playback controls unavailable"))?;
        let mut events = self.reader.for_control()?;
        let validate = |song: &Song, timeline| {
            let track = song.track().ok_or_else(changed)?;
            check(&track, status(timeline))
        };
        let (song, timeline) = events.loaded(resource).ok_or_else(changed)?;
        let Command::Seek(seconds) = command else {
            validate(song, timeline)?;
            return Ok(controls.invoke(resource.pid, command, timeline.rate > 0.));
        };
        if !song.can_seek(seconds) {
            return Ok(false);
        }
        // ClearDesk 按进度条显示的整秒总长换算比例，日志多出的毫秒只用于时间轴和范围校验。
        let ratio = (seconds / timeline.duration.trunc().max(1.)).min(1.);
        let post = controls
            .prepare_seek(resource.pid, ratio)
            .ok_or_else(|| Error::new(E_FAIL, "NetEase seek bar unavailable or covered"))?;
        // CEF 布局和命中查询可能跨过切歌。只补读期间追加的事件，投递前再次核对实际资源。
        events.read(File::open(&self.reader.path)?, now())?;
        let (song, latest) = events.loaded(resource).ok_or_else(changed)?;
        if !song.can_seek(seconds) || latest.duration != timeline.duration {
            return Err(changed());
        }
        validate(song, latest)?;
        Ok(post())
    }
}

#[derive(Clone, Debug, Default)]
struct Events {
    file_id: (u32, u32, u32),
    offset: u64,
    song: Option<Song>,
    pending: Option<Song>,
}

impl Events {
    fn loaded(&self, resource: Resource) -> Option<(&Song, Timeline)> {
        let song = self.song.as_ref().filter(|s| s.resource == resource)?;
        Some((song, song.timeline?))
    }

    fn read(&mut self, mut file: File, now: f64) -> io::Result<()> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: File 在查询期间有效。NTFS 同名替换可沿用创建时间，须用卷和文件编号识别轮换。
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }?;
        let id = (
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        );
        let len = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
        // 沿用 Wisland v1.3.0 的预读上限，覆盖长暂停期间积累的后台日志，后续只读追加。
        const LIMIT: u64 = 4 * 1024 * 1024;
        if id != self.file_id || len < self.offset || len - self.offset > LIMIT {
            *self = Self {
                file_id: id,
                offset: len.saturating_sub(LIMIT),
                ..Self::default()
            };
        }
        if self.offset == len {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut bytes = Vec::new();
        file.take(len - self.offset).read_to_end(&mut bytes)?;
        // elog 高低半字节异或编码。只消费完整行，末尾半行（含半个汉字）下次从原偏移再读。
        for byte in &mut bytes {
            let high = *byte >> 4;
            *byte = ((*byte ^ high ^ 8) << 4) | (high ^ 3);
        }
        for line in bytes.split_inclusive(|&b| b == b'\n') {
            if !line.ends_with(b"\n") {
                break;
            }
            self.offset += line.len() as u64;
            if line.len() <= 64 * 1024
                && let Ok(text) = str::from_utf8(line)
            {
                self.apply(text.trim_end(), now);
            }
        }
        Ok(())
    }

    fn apply(&mut self, line: &str, now: f64) -> Option<()> {
        let (header, event) = line.strip_prefix('[')?.split_once("] 【")?;
        let mut fields = header.split(':');
        let pid = fields.next()?.parse::<u32>().ok()?;
        let tick = fields.nth(2)?.parse::<u64>().ok()?;
        // 日志用开机毫秒，部分版本仅写低 32 位。限制回溯到一天内，排除超出本次开机时长的记录。
        let ms = (now * 1000.).round() as u64;
        // 采样后、打开文件前可能刚好又追加一条事件，不能把它当成 49 天前的记录。
        let age = (ms as u32).wrapping_sub(tick as u32) as i32;
        if !(-100..=86_400_000).contains(&age) {
            return None;
        }
        let at = ms.checked_sub(age.max(0) as u64)? as f64 / 1000.;
        if event.starts_with(r#"app】,{"actionId":"exitApp"}"#) {
            self.song.take_if(|s| s.resource.pid == pid);
            self.pending.take_if(|s| s.resource.pid == pid);
            return Some(());
        }
        let (name, data) = event.strip_prefix("playing】,\"")?.split_once("\",")?;
        // 列表切歌、直接点播和重启续播分别写入不同事件，后两者不一定再写列表事件。
        if matches!(
            name,
            "playOneTrackInPlayingList" | "nativePlay" | "checkPlayPrivilege"
        ) {
            let song = Song::parse(data, pid)?;
            if name == "checkPlayPrivilege" {
                // 权限检查可能被拒绝。只补齐同曲信息，另一首须等实际加载后再接管。
                if let Some(current) = self.song.as_mut().filter(|s| s.resource == song.resource) {
                    if song.metadata.is_some() {
                        current.metadata = song.metadata;
                    }
                    if song.cover_url.is_some() {
                        current.cover_url = song.cover_url;
                    }
                } else {
                    self.pending = Some(song);
                }
            } else {
                self.pending = None;
                self.song = Some(song);
            }
            return Some(());
        }
        if name == "native播放资源load完成，开始播放" {
            let details: Value = serde_json::from_str(data).ok()?;
            let resource = Resource {
                pid,
                id: number(&details["songId"])?,
            };
            let duration = u32::try_from(number(&details["songDuration"])?).ok()?;
            if duration == 0 {
                return None;
            }
            // Wisland：资源编号变化但缺少曲目事件时，先丢弃上一首的标题和锚点。
            let (metadata, cover_url) = self
                .pending
                .take()
                .filter(|s| s.resource == resource)
                .or_else(|| self.song.take().filter(|s| s.resource == resource))
                .map(|s| (s.metadata, s.cover_url))
                .unwrap_or_default();
            // 试听时客户端仍提供进度条，但不接受整曲跳转。仅显示实际加载的片段。
            self.song = Some(Song {
                resource,
                metadata,
                cover_url,
                trial: details["freeTrialInfo"].is_object(),
                timeline: Some(Timeline::new(0., f64::from(duration) / 1000., 1., at)),
            });
            return Some(());
        }
        let song = self.song.as_mut().filter(|s| s.resource.pid == pid)?;
        match name {
            "native播放state" => {
                let (state, play_id) = data.split_once(",\"")?;
                if play_id.split_once('_')?.0.parse::<u64>().ok()? != song.resource.id {
                    return None;
                }
                let rate = match state {
                    "1" => 1.,
                    "2" => 0.,
                    _ => return None,
                };
                let timeline = song.timeline.as_mut()?;
                timeline.set_rate(rate, at);
            }
            "setPlayingPosition" => {
                let position = data.split(',').next()?.parse::<f64>().ok()?;
                let timeline = song.timeline.as_mut()?;
                if (0.0..=timeline.duration).contains(&position) {
                    *timeline = Timeline::new(position, timeline.duration, timeline.rate, at);
                }
            }
            _ => return None,
        }
        Some(())
    }
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn thumbnail(url: &str) -> Option<Arc<str>> {
    // 日志不是可信地址源。只接受网易云图片节点和普通图片路径，丢弃原参数，固定走 HTTPS 缩略图。
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (node, path) = rest.strip_prefix('p')?.split_once(".music.126.net/")?;
    let path = path.split(['?', '#']).next()?;
    if !(1..=2).contains(&node.len())
        || !node.bytes().all(|b| b.is_ascii_digit())
        || path.len() > 512
        || !matches!(path.rsplit_once('.')?.1, "jpg" | "jpeg" | "png" | "webp")
        || path
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-=/.".contains(&b))
    {
        return None;
    }
    Some(format!("https://p{node}.music.126.net/{path}?param=192y192").into())
}

#[derive(Clone, Debug)]
struct Song {
    resource: Resource,
    metadata: Option<Arc<Track>>,
    cover_url: Option<Arc<str>>,
    trial: bool,
    timeline: Option<Timeline>,
}

impl Song {
    fn can_seek(&self, seconds: f64) -> bool {
        !self.trial
            && self
                .timeline
                .is_some_and(|t| (0.0..=t.duration).contains(&seconds))
    }

    fn track(&self) -> Option<Arc<Track>> {
        if let Some(track) = &self.metadata {
            return Some(track.clone());
        }
        // 有些点播只有加载事件。按 ClearDesk 读同一进程的窗口标题，不缓存可能尚未切换的旧标题。
        let (title, artist) = cleardesk::caption(self.resource.pid)?;
        Some(Arc::new(Track {
            app_id: APP.into(),
            song_id: Some(self.resource.id),
            title,
            artist,
            ..Track::default()
        }))
    }

    fn parse(data: &str, pid: u32) -> Option<Self> {
        // checkPlayPrivilege 的首个 JSON 后还可能带参数；曲目既可嵌在 track 下也可直接给出。
        let value = serde_json::Deserializer::from_str(data)
            .into_iter::<Value>()
            .next()?
            .ok()?;
        let track = value
            .get("track")
            .filter(|t| t.is_object())
            .unwrap_or(&value);
        let artist = track["artists"]
            .as_array()?
            .iter()
            .filter_map(|a| a["name"].as_str())
            .collect::<Vec<_>>()
            .join("/");
        let title = track["name"].as_str()?.trim();
        let id = number(&track["id"])?;
        let album = &track["album"];
        Some(Self {
            resource: Resource { pid, id },
            cover_url: ["picUrl", "cover"]
                .into_iter()
                .find_map(|key| thumbnail(album[key].as_str()?)),
            metadata: (!title.is_empty() && !artist.is_empty()).then(|| {
                Arc::new(Track {
                    app_id: APP.into(),
                    song_id: Some(id),
                    title: title.into(),
                    artist,
                    album: album["name"].as_str().unwrap_or_default().into(),
                    ..Track::default()
                })
            }),
            trial: false,
            timeline: None,
        })
    }

    fn matched(&mut self, track: &Track) -> Option<&mut Timeline> {
        if !self.resource.matches(track, self.track()?.as_ref()) {
            return None;
        }
        self.timeline.as_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    fn event(at: u32, message: &str) -> String {
        format!(
            "[123:4:1216/123456:{at}:INFO:app.cpp(1)] [2026-12-16 12:34:56] 【playing】,{message}"
        )
    }

    const TRACK: &str = r#""playOneTrackInPlayingList",{"track":{"id":"75","name":"海岸线","artists":[{"name":"甲"},{"name":"乙"}],"album":{"name":"沿途","cover":"https://p3.music.126.net/test/1.jpg"},"duration":243000}}"#;
    const LOAD: &str =
        r#""native播放资源load完成，开始播放",{"songId":"75","songDuration":"30040"}"#;

    #[test]
    fn only_album_images_on_netease_nodes_are_requested() {
        for url in [
            "https://p3.music.126.net.evil.invalid/art.jpg",
            "https://p3.music.126.net@evil.invalid/art.jpg",
            "https://p3.music.126.net:8080/art.png",
            "https://p3.music.126.net/../art.jpg",
            "https://p3.music.126.net/a%2fb.jpg",
            "https://p3.music.126.net/track.mp3",
            "file:///art.jpg",
        ] {
            assert!(thumbnail(url).is_none(), "{url}");
        }
        let mut events = Events::default();
        let direct = r#""checkPlayPrivilege",{"id":75,"name":"海岸线","artists":[{"name":"甲"}],"album":{"picUrl":"http://p4.music.126.net/a_b-c==/123.jpg?old=1"}}"#;
        for line in [
            direct,
            LOAD,
            r#""checkPlayPrivilege",{"id":75,"name":"海岸线","artists":[{"name":"甲"}]}"#,
        ] {
            events.apply(&event(1000, line), 4.).unwrap();
        }
        assert_eq!(
            events.song.as_ref().unwrap().cover_url.as_deref(),
            Some("https://p4.music.126.net/a_b-c==/123.jpg?param=192y192")
        );
        events
            .apply(&event(2000, &LOAD.replace("\"75\"", "\"76\"")), 4.)
            .unwrap();
        assert!(
            events.song.unwrap().cover_url.is_none(),
            "新资源不能继承旧图"
        );
    }

    #[test]
    fn enhanced_session_marker_requires_a_positive_decimal_id() {
        assert_eq!(song_id("NCM-75"), Some(75));
        for genre in [
            "Pop",
            "NCM-",
            "NCM-0",
            "NCM-+75",
            "NCM-75x",
            "NCM-18446744073709551616",
        ] {
            assert_eq!(song_id(genre), None);
        }
    }

    #[test]
    fn direct_play_trial_and_restart_without_playlist_event() {
        let mut events = Events::default();
        let current = Resource { pid: 123, id: 75 };
        let direct =
            r#""checkPlayPrivilege",{"id":75,"name":"海岸线","artists":[{"name":"甲"}]},"extra""#;
        let trial = r#""native播放资源load完成，开始播放",{"songId":75,"songDuration":30024,"freeTrialInfo":{"start":0,"end":30}}"#;
        for line in [direct, trial, direct] {
            events.apply(&event(1000, line), 10.).unwrap();
        }
        let (song, t) = events.loaded(current).unwrap();
        assert_eq!(song.track().unwrap().artist, "甲");
        assert_eq!(t.duration, 30.024);
        assert!(!song.can_seek(12.), "试听条可显示进度，但不能投递跳转");
        let resumed = TRACK.replace("playOneTrackInPlayingList", "nativePlay");
        for (at, line) in [
            (2000, resumed.as_str()),
            (2500, LOAD),
            (3000, r#""setPlayingPosition",12"#),
            (4000, r#""native播放state",2,"75_abc""#),
        ] {
            events
                .apply(&event(at, line).replace("[123:", "[124:"), 10.)
                .unwrap();
        }
        assert!(events.loaded(current).is_none());
        let (song, t) = events
            .loaded(Resource {
                pid: 124,
                ..current
            })
            .unwrap();
        assert!(
            song.can_seek(12.) && !song.can_seek(31.),
            "短曲不能仅按时长视作试听"
        );
        assert_eq!(song.track().unwrap().artist, "甲/乙");
        assert_eq!((status(t), t.position_at(10.)), ("paused", 13.));
        events
            .apply(&event(5500, LOAD).replace("\"75\"", "\"76\""), 10.)
            .unwrap();
        assert!(
            events.song.as_ref().unwrap().metadata.is_none(),
            "仅有新资源编号时不能继承旧歌名"
        );
        let exit = event(6000, r#"{"actionId":"exitApp"}"#).replace("【playing】", "【app】");
        events.apply(&exit, 10.).unwrap();
        assert!(events.song.is_none());
    }

    #[test]
    fn checking_another_song_does_not_interrupt_the_loaded_one() {
        let mut events = Events::default();
        let current = Resource { pid: 123, id: 75 };
        events.apply(&event(1000, TRACK), 4.).unwrap();
        assert!(events.loaded(current).is_none(), "未加载前不能跳转");
        for line in [
            LOAD,
            r#""checkPlayPrivilege",{"id":76,"name":"新歌","artists":[{"name":"乙"}]}"#,
            r#""native播放state",2,"75_test""#,
            r#""setPlayingPosition",12"#,
        ] {
            events.apply(&event(1000, line), 4.).unwrap();
        }
        let (_, t) = events.loaded(current).unwrap();
        assert_eq!((status(t), t.position_at(4.)), ("paused", 12.));
        events
            .apply(&event(3000, &LOAD.replace("\"75\"", "\"76\"")), 4.)
            .unwrap();
        assert!(events.loaded(current).is_none());
        assert_eq!(events.song.unwrap().track().unwrap().title, "新歌");
    }

    #[test]
    fn preview_duration_seek_pause_resume_and_metadata_match() {
        let mut events = Events::default();
        let mut track = Track {
            title: "海岸线".into(),
            artist: "甲 / 乙".into(),
            ..Track::default()
        };
        for (ms, message) in [
            (1000, TRACK),
            (2000, LOAD),
            (3000, r#""native播放state",2,"75_test""#),
            (5000, r#""setPlayingPosition",12.75"#),
            (6000, r#""native播放state",1,"75_test""#),
        ] {
            events.apply(&event(ms, message), 10.).unwrap();
        }
        for bad in [
            r#""native播放state",2,"74_old""#,
            r#""setPlayingPosition",NaN"#,
            r#""setPlayingPosition",31"#,
            r#""native播放资源load完成，开始播放",{}"#,
        ] {
            events.apply(&event(8000, bad), 10.);
        }
        let song = events.song.as_mut().unwrap();
        let t = song.matched(&track).unwrap();
        assert_eq!(t.position_at(10.), 16.75);
        assert_eq!(t.position_at(100.), 30.04);
        track.song_id = Some(74);
        assert!(song.matched(&track).is_none(), "同名的另一版本不能沿用进度");
        track.song_id = Some(75);
        assert!(song.matched(&track).is_some());
        track.artist = "翻唱".into();
        assert!(song.matched(&track).is_none());
        track.artist = "甲".into();
        track.title = "下一首".into();
        assert!(song.matched(&track).is_none());
        events.apply(&event(9000, TRACK), 10.);
        assert!(events.song.as_ref().unwrap().timeline.is_none());
    }

    #[test]
    fn reads_complete_encoded_records_only_and_forgets_truncated_files() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("island-media-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join("cloudmusic.elog");
        let mut file = File::create_new(&path)?;
        let mut log = listen(dir.clone());
        let track = Track {
            app_id: APP.into(),
            title: "海岸线".into(),
            artist: "甲".into(),
            ..Track::default()
        };
        // 编码样本在中文字符中间拆开，下一次追加才形成完整事件。
        let text = format!("{}\r\n{}\r\n", event(1000, TRACK), event(2000, LOAD));
        let bytes: Vec<_> = text
            .bytes()
            .map(|v| {
                let high = (v & 15) ^ 3;
                (high << 4) | (high ^ (v >> 4) ^ 8)
            })
            .collect();
        let split = text.find("完成").unwrap() + 1;
        file.write_all(&bytes[..split])?;
        // Windows 可以将写入通知延迟到缓存刷盘；用写入端触发真实通知。
        file.sync_all()?;
        let handle = log.signal().unwrap();
        assert_eq!(crate::runtime::wait_handles(&[handle], 1000).unwrap(), 0);
        assert!(log.rearm());
        let read =
            |log: &mut Log, rate, at| log.matched(&track, rate, at, false, false).map(|s| s.0);
        assert!(read(&mut log, 1., 4.).is_none());
        file.write_all(&bytes[split..])?;
        file.sync_all()?;
        assert_eq!(crate::runtime::wait_handles(&[handle], 1000).unwrap(), 0);
        assert!(log.rearm());
        assert_eq!(read(&mut log, 1., 4.).unwrap().position_at(4.), 2.);
        assert_eq!(read(&mut log, 0., 5.).unwrap().position_at(6.), 3.);
        assert_eq!(read(&mut log, 0., 9.).unwrap().position_at(9.), 3.);
        // 挂在托盘暂停数小时后，冷启动仍需找到最初的加载事件。
        file.write_all(&vec![0; 2 * 1024 * 1024])?;
        let mut cold = listen(dir.clone());
        assert_eq!(read(&mut cold, 0., 9.).unwrap().duration, 30.04);
        // 有原生时间轴、没有系统封面时只借用已加载曲目的专辑图。
        let mut adapter = crate::players::Adapter {
            sources: vec![(crate::players::profile(APP), Box::new(cold))],
            ..Default::default()
        };
        let native = crate::timeline::Sample {
            position: 12.,
            duration: 243.,
            updated: 0,
        };
        let (t, local, image) = adapter.resolve(&track, false, native, 0., false, false);
        assert_eq!(
            image.as_deref(),
            Some("https://p3.music.126.net/test/1.jpg?param=192y192")
        );
        assert!(local.is_none() && t.duration == 243. && t.position_at(now()) == 12.);
        let mut other = Track {
            album: "现场版".into(),
            app_id: APP.into(),
            title: track.title.clone(),
            artist: track.artist.clone(),
            ..Track::default()
        };
        assert!(
            adapter
                .resolve(&other, false, native, 0., false, false)
                .2
                .is_none()
        );
        other.app_id = "other.cloudmusic.exe".into();
        adapter.resolve(&other, false, native, 0., false, false);
        assert!(adapter.signals().next().is_none(), "切换应用释放旧订阅");
        drop(adapter);
        // 加载事件已滑出冷启动范围，但长驻监听与播控须继续使用同一个锚点。
        file.write_all(&[0x91])?; // 编码后的换行
        assert!(read(&mut log, 0., 9.).is_some());
        file.write_all(&vec![0x91; 2 * 1024 * 1024])?;
        let current = Resource { pid: 123, id: 75 };
        assert!(log.reader.for_control()?.loaded(current).is_some());
        drop(file);
        fs::rename(&path, dir.join("previous.elog"))?;
        fs::write(&path, vec![0; bytes.len()])?;
        assert!(log.reader.for_control()?.loaded(current).is_none());
        assert!(read(&mut log, 1., 10.).is_none());
        fs::write(&path, &bytes)?;
        assert!(read(&mut log, 1., 10.).is_some());
        fs::write(&path, [])?;
        assert!(read(&mut log, 1., 10.).is_none());
        drop(log);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
