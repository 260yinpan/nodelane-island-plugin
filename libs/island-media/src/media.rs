use std::{
    ffi::c_void,
    ptr,
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

use windows::{
    Foundation::IReference,
    Media::Control::{
        GlobalSystemMediaTransportControlsSession,
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionMediaProperties as MediaProperties,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
        IGlobalSystemMediaTransportControlsSessionManagerStatics as ManagerStatics,
    },
    Media::MediaPlaybackType,
    Storage::Streams::{
        DataReader, IDataReaderFactory, IInputStream, IRandomAccessStreamReference,
        InputStreamOptions,
    },
    Win32::Foundation::{
        E_ABORT, E_CHANGED_STATE, E_OUTOFMEMORY, E_UNEXPECTED, ERROR_CANCELLED, ERROR_TIMEOUT,
    },
    core::{Error, HRESULT, Interface, Result, Type, factory},
};

use crate::runtime::{Wait, nullable, required, wait_op};

pub(crate) type Manager = GlobalSystemMediaTransportControlsSessionManager;
pub(crate) type Session = GlobalSystemMediaTransportControlsSession;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Command {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Seek(f64),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Track {
    pub app_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    is_video: bool,
    pub cover: Option<Vec<u8>>,
}

pub(crate) struct Target {
    pub session_id: u64,
    pub app_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub status: String,
}

impl Target {
    pub fn check(&self, same_session: bool, track: &Track, status: &str) -> Result<()> {
        // 进度和封面异步更新，不改变播控对象；播放状态变化会改变切换命令的含义。
        if !same_session
            || self.app_id != track.app_id
            || self.title != track.title
            || self.artist != track.artist
            || self.album != track.album
            || self.status != status
            || status == "closed"
        {
            return Err(changed());
        }
        Ok(())
    }
}

pub(crate) fn changed() -> Error {
    Error::new(E_CHANGED_STATE, "media target changed")
}

// 同一应用可同时播放多份相同曲目。用原管理器和会话的 COM 身份区分，不向 Lua 暴露指针。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    System(Manager, Session),
    #[cfg(test)]
    Fixture(u32),
}

#[derive(Debug, PartialEq)]
pub(crate) struct State {
    pub source: Source,
    pub track: Arc<Track>,
    pub is_video: bool,
    pub status: &'static str,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_toggle: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
    timeline: Timeline,
}

impl State {
    pub fn position(&self) -> f64 {
        self.timeline.position_at(utc_ticks())
    }

    pub fn duration(&self) -> f64 {
        self.timeline.duration
    }
}

pub(crate) fn manager(wait: &Wait) -> Result<Manager> {
    wait.check()?;
    let factory = required(factory::<Manager, ManagerStatics>())?;
    // SAFETY: RequestAsync returns the owned operation of precisely this projected method.
    let operation = unsafe {
        factory_call(Manager::RequestAsync, |out| {
            (factory.vtable().RequestAsync)(factory.as_raw(), out)
        })
    };
    required(wait_op!(wait, operation))
}

// The generated static methods retain an agile factory for the lifetime of the process.
// Call the same ABI on a scoped factory so a DLL reload releases that reference too.
pub(crate) unsafe fn factory_call<T: Interface>(
    _projected_method: impl FnOnce() -> Result<T>,
    invoke: impl FnOnce(*mut *mut c_void) -> HRESULT,
) -> Result<T> {
    let mut out = ptr::null_mut();
    invoke(&mut out).ok()?;
    // SAFETY: The caller matched the vtable slot's owned result to its projection.
    required(unsafe { T::from_abi(out) })
}

pub(crate) fn session(manager: &Manager) -> Result<Option<Session>> {
    nullable(manager.GetCurrentSession())
}

pub(crate) fn current(wait: &Wait, previous: Option<&Source>) -> Result<Option<State>> {
    // 未订阅时也复用管理器；每次都从它获取当前会话，不能把上次会话当作当前值。
    let manager = match previous {
        Some(Source::System(manager, _)) => manager,
        _ => &manager(wait)?,
    };
    match session(manager)? {
        Some(session) => snapshot(manager, &session, wait, &mut None),
        None => Ok(None),
    }
}

fn video(kind: Result<IReference<MediaPlaybackType>>) -> bool {
    kind.and_then(|v| v.Value()).ok() == Some(MediaPlaybackType::Video)
}

fn metadata(session: &Session, wait: &Wait) -> Result<(Track, Option<MediaProperties>)> {
    let properties = nullable(wait_op!(wait, session.TryGetMediaPropertiesAsync()))?;
    let mut track = Track {
        app_id: session.SourceAppUserModelId()?.to_string_lossy(),
        ..Track::default()
    };
    if let Some(p) = &properties {
        track.title = p.Title()?.to_string_lossy();
        track.artist = p.Artist()?.to_string_lossy();
        track.album = p.AlbumTitle()?.to_string_lossy();
        track.is_video = video(p.PlaybackType());
    }
    Ok((track, properties))
}

fn track(session: &Session, wait: &Wait, cached: &mut Option<Arc<Track>>) -> Result<Arc<Track>> {
    if let Some(track) = cached {
        return Ok(track.clone());
    }
    let (mut track, properties) = metadata(session, wait)?;
    // 播放器启动时可能还没有元数据，留待下次事件重新读取。
    let Some(properties) = properties else {
        return Ok(Arc::new(track));
    };
    track.cover = optional_cover(properties.Thumbnail(), wait)?;
    let track = Arc::new(track);
    *cached = Some(track.clone());
    Ok(track)
}

pub(crate) fn snapshot(
    manager: &Manager,
    session: &Session,
    wait: &Wait,
    cached_track: &mut Option<Arc<Track>>,
) -> Result<Option<State>> {
    let track = track(session, wait, cached_track)?;
    let Some(playback) = nullable(session.GetPlaybackInfo())? else {
        return Ok(None);
    };
    let status = status_name(playback.PlaybackStatus()?)?;
    let Some(controls) = nullable(playback.Controls())? else {
        return Ok(None);
    };
    let Some(timeline) = nullable(session.GetTimelineProperties())? else {
        return Ok(None);
    };

    Ok(Some(State {
        source: Source::System(manager.clone(), session.clone()),
        // 有些播放器只在播放状态里标记视频；它独立变化，不能写回曲目缓存。
        is_video: track.is_video || video(playback.PlaybackType()),
        track,
        status,
        can_play: controls.IsPlayEnabled()?,
        can_pause: controls.IsPauseEnabled()?,
        can_toggle: controls.IsPlayPauseToggleEnabled()?,
        can_next: controls.IsNextEnabled()?,
        can_previous: controls.IsPreviousEnabled()?,
        can_seek: controls.IsPlaybackPositionEnabled()?,
        timeline: Timeline::from_ticks(
            timeline.StartTime()?.Duration,
            timeline.EndTime()?.Duration,
            timeline.Position()?.Duration,
            timeline.LastUpdatedTime()?.UniversalTime,
            status == "playing",
        ),
    }))
}

fn status_name(status: PlaybackStatus) -> Result<&'static str> {
    match status {
        PlaybackStatus::Closed => Ok("closed"),
        PlaybackStatus::Opened => Ok("opened"),
        PlaybackStatus::Changing => Ok("changing"),
        PlaybackStatus::Stopped => Ok("stopped"),
        PlaybackStatus::Playing => Ok("playing"),
        PlaybackStatus::Paused => Ok("paused"),
        _ => Err(Error::new(
            E_UNEXPECTED,
            "Unrecognized GSMTC playback status",
        )),
    }
}

fn optional_cover(
    reference: Result<IRandomAccessStreamReference>,
    wait: &Wait,
) -> Result<Option<Vec<u8>>> {
    let result = reference.and_then(|r| read_cover(&r, wait));
    wait.check()?;
    match result {
        // A player may remove its thumbnail file before we open or finish reading it.
        Err(e)
            if ![
                E_ABORT,
                E_OUTOFMEMORY,
                ERROR_TIMEOUT.to_hresult(),
                ERROR_CANCELLED.to_hresult(),
            ]
            .contains(&e.code()) =>
        {
            Ok(None)
        }
        other => other,
    }
}

const MAX_COVER_BYTES: usize = 16 * 1024 * 1024;

fn read_cover(reference: &IRandomAccessStreamReference, wait: &Wait) -> Result<Option<Vec<u8>>> {
    let stream = required(wait_op!(wait, reference.OpenReadAsync()))?;
    if stream.Size()? > MAX_COVER_BYTES as u64 {
        return Ok(None);
    }
    let input = required(stream.GetInputStreamAt(0))?;
    read_stream(&input, MAX_COVER_BYTES, wait)
}

// 封面和歌词响应都可能没有可信的长度，读取时按实际字节数限流。
pub(crate) fn read_stream(
    input: &IInputStream,
    limit: usize,
    wait: &Wait,
) -> Result<Option<Vec<u8>>> {
    let factory = required(factory::<DataReader, IDataReaderFactory>())?;
    // SAFETY: input is a live IInputStream. The successful factory call returns an owned DataReader.
    let reader = unsafe {
        factory_call(
            || DataReader::CreateDataReader(input),
            |out| (factory.vtable().CreateDataReader)(factory.as_raw(), input.as_raw(), out),
        )
    }?;
    reader.SetInputStreamOptions(InputStreamOptions::Partial)?;
    let mut bytes = Vec::new();
    loop {
        // Size can change after opening. At the limit read one byte to distinguish EOF.
        let remaining = limit - bytes.len();
        let request = remaining.saturating_add(1).min(64 * 1024) as u32;
        let loaded = wait_op!(wait, reader.LoadAsync(request))? as usize;
        if loaded > remaining {
            return Ok(None);
        }
        if loaded == 0 {
            break;
        }
        let start = bytes.len();
        bytes.try_reserve(loaded).map_err(|_| E_OUTOFMEMORY)?;
        bytes.resize(start + loaded, 0);
        reader.ReadBytes(&mut bytes[start..])?;
    }
    Ok((!bytes.is_empty()).then_some(bytes))
}

pub(crate) fn control(
    source: &Source,
    command: Command,
    target: &Target,
    wait: &Wait,
) -> Result<Option<bool>> {
    let (manager, bound) = match source {
        Source::System(manager, bound) => (manager, bound),
        #[cfg(test)]
        Source::Fixture(_) => return crate::lua::fixture::send(source, command, target),
    };
    // 读取元数据可能异步等待。等待读取完成后再核对当前会话，不重新读取封面。
    let (track, _) = metadata(bound, wait)?;
    let Some(session) = session(manager)? else {
        return Ok(None);
    };
    let status = required(bound.GetPlaybackInfo())?.PlaybackStatus()?;
    target.check(&session == bound, &track, status_name(status)?)?;
    wait_op!(
        wait,
        match command {
            Command::Play => session.TryPlayAsync(),
            Command::Pause => session.TryPauseAsync(),
            Command::Toggle => session.TryTogglePlayPauseAsync(),
            Command::Next => session.TrySkipNextAsync(),
            Command::Previous => session.TrySkipPreviousAsync(),
            Command::Seek(seconds) => {
                let start = required(session.GetTimelineProperties())?
                    .StartTime()?
                    .Duration;
                session.TryChangePlaybackPositionAsync(seek_ticks(start, seconds))
            }
        }
    )
    .map(Some)
}

const TICKS_PER_SECOND: f64 = 10_000_000.0;

fn seek_ticks(start: i64, seconds: f64) -> i64 {
    // The positive offset may span the full unsigned range when StartTime is negative.
    start.saturating_add_unsigned((seconds * TICKS_PER_SECOND).round() as u64)
}

fn utc_ticks() -> i64 {
    // WinRT DateTime counts 100 ns intervals since 1601-01-01 UTC.
    let epoch = UNIX_EPOCH - Duration::from_secs(11_644_473_600);
    let nanos = epoch.elapsed().unwrap_or_default().as_nanos();
    i64::try_from(nanos / 100).unwrap_or(i64::MAX)
}

#[derive(Debug, PartialEq, Eq)]
enum Position {
    Fixed(i128),
    // UTC tick at which the extrapolated, track-relative position would be zero.
    PlayingSince(i128),
}

#[derive(Debug, PartialEq)]
struct Timeline {
    position: Position,
    duration: f64,
}

impl Timeline {
    fn from_ticks(start: i64, end: i64, position: i64, last_updated: i64, playing: bool) -> Self {
        let relative = i128::from(position) - i128::from(start);
        Self {
            position: if playing && last_updated > 0 {
                Position::PlayingSince(i128::from(last_updated) - relative)
            } else {
                Position::Fixed(relative)
            },
            duration: (i128::from(end) - i128::from(start)).max(0) as f64 / TICKS_PER_SECOND,
        }
    }

    fn position_at(&self, now: i64) -> f64 {
        match self.position {
            Position::Fixed(ticks) => ticks.max(0) as f64 / TICKS_PER_SECOND,
            Position::PlayingSince(origin) => {
                let position = (i128::from(now) - origin).max(0) as f64 / TICKS_PER_SECOND;
                if self.duration > 0.0 {
                    position.min(self.duration)
                } else {
                    position
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn state(status: &'static str, position: i64, updated: i64) -> State {
        State {
            source: Source::Fixture(1),
            is_video: false,
            track: Arc::new(Track {
                app_id: "test.player".into(),
                title: "曲名".into(),
                artist: "artist".into(),
                album: "album".into(),
                is_video: false,
                cover: Some(vec![0xff, 0, 0x81]),
            }),
            status,
            can_play: true,
            can_pause: false,
            can_toggle: true,
            can_next: false,
            can_previous: false,
            can_seek: true,
            timeline: Timeline::from_ticks(0, 900_000_000, position, updated, status == "playing"),
        }
    }

    #[test]
    fn cover_stream_preserves_binary_bytes_across_reads_and_empty_is_absent() -> Result<()> {
        use crate::{callbacks::Callbacks, runtime::Apartment};
        use windows::{
            Storage::Streams::{
                DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference,
            },
            Win32::System::Com::COINIT_MULTITHREADED,
            core::Interface,
        };

        let _apartment = Apartment::init(COINIT_MULTITHREADED)?;
        let callbacks = Callbacks::new()?;
        let wait = Wait::new(&callbacks, None);
        for len in [0, 3, 2 * 64 * 1024 + 17] {
            let data: Vec<u8> = (0..len).map(|i| (i * 127) as u8).collect();
            let stream = InMemoryRandomAccessStream::new()?;
            if !data.is_empty() {
                let writer = DataWriter::CreateDataWriter(&stream.GetOutputStreamAt(0)?)?;
                writer.WriteBytes(&data)?;
                assert_eq!(wait_op!(&wait, writer.StoreAsync())? as usize, data.len());
                writer.DetachStream()?;
            }
            let reference = RandomAccessStreamReference::CreateFromStream(&stream)?.cast()?;
            assert_eq!(
                optional_cover(Ok(reference), &wait)?,
                (!data.is_empty()).then_some(data)
            );
        }
        let stream = InMemoryRandomAccessStream::new()?;
        stream.SetSize(MAX_COVER_BYTES as u64 + 1)?;
        let reference = RandomAccessStreamReference::CreateFromStream(&stream)?.cast()?;
        assert_eq!(optional_cover(Ok(reference), &wait)?, None);
        Ok(())
    }

    #[test]
    fn streamed_cover_accepts_exact_eof_and_rejects_one_extra_byte() -> Result<()> {
        use crate::{callbacks::Callbacks, runtime::Apartment};
        use windows::{
            Storage::Streams::InMemoryRandomAccessStream, Win32::System::Com::COINIT_MULTITHREADED,
        };

        let _apartment = Apartment::init(COINIT_MULTITHREADED)?;
        let callbacks = Callbacks::new()?;
        let stream = InMemoryRandomAccessStream::new()?;
        for size in [4, 5] {
            stream.SetSize(size)?;
            let bytes = read_stream(
                &stream.GetInputStreamAt(0)?,
                4,
                &Wait::new(&callbacks, None),
            )?;
            assert_eq!(bytes, (size == 4).then(|| vec![0; 4]));
        }
        Ok(())
    }

    #[test]
    fn lost_artwork_is_optional_but_cancellation_and_timeout_interrupt_the_snapshot() -> Result<()>
    {
        use crate::{
            callbacks::Callbacks,
            runtime::{Apartment, Event},
        };
        use windows::Win32::{
            Foundation::{E_FAIL, ERROR_FILE_NOT_FOUND},
            System::Com::COINIT_MULTITHREADED,
        };
        let _apartment = Apartment::init(COINIT_MULTITHREADED)?;
        let callbacks = Callbacks::new()?;
        let stop = Event::new(true)?;
        let wait = Wait::new(&callbacks, Some(&stop));
        for hr in [E_FAIL, ERROR_FILE_NOT_FOUND.to_hresult()] {
            assert_eq!(optional_cover(Err(hr.into()), &wait)?, None);
        }
        for hr in [E_ABORT, E_OUTOFMEMORY, ERROR_TIMEOUT.to_hresult()] {
            assert_eq!(
                optional_cover(Err(hr.into()), &wait).unwrap_err().code(),
                hr
            );
        }
        stop.signal();
        assert_eq!(
            optional_cover(Err(E_FAIL.into()), &wait)
                .unwrap_err()
                .code(),
            E_ABORT
        );
        Ok(())
    }

    #[test]
    fn only_a_successful_null_interface_is_absent() {
        use windows::Win32::Foundation::{E_POINTER, S_OK};
        assert_eq!(nullable(Ok(7)).unwrap(), Some(7));
        assert_eq!(nullable::<u8>(Err(Error::empty())).unwrap(), None);
        assert_eq!(
            nullable::<u8>(Err(E_POINTER.into())).unwrap_err().code(),
            E_POINTER
        );
        // SAFETY: The stub emulates a successful RequestAsync with its output still null.
        let result = unsafe { factory_call(Manager::RequestAsync, |_| S_OK) };
        assert_eq!(result.unwrap_err().code(), E_POINTER);
    }

    #[test]
    fn maps_all_six_playback_states() {
        for (status, name) in [
            (PlaybackStatus::Closed, "closed"),
            (PlaybackStatus::Opened, "opened"),
            (PlaybackStatus::Changing, "changing"),
            (PlaybackStatus::Stopped, "stopped"),
            (PlaybackStatus::Playing, "playing"),
            (PlaybackStatus::Paused, "paused"),
        ] {
            assert_eq!(status_name(status).unwrap(), name);
        }
        assert_eq!(
            status_name(PlaybackStatus(99)).unwrap_err().code(),
            E_UNEXPECTED
        );
    }

    #[test]
    fn timeline_is_relative_to_start_and_advances_only_during_playback() {
        let second = 10_000_000;
        let timeline = Timeline::from_ticks(-2 * second, 8 * second, second, 20 * second, true);
        assert_eq!(timeline.duration, 10.0);
        assert_eq!(timeline.position_at(22 * second), 5.0);
        assert_eq!(timeline.position_at(19 * second), 2.0);
        assert_eq!(timeline.position_at(second), 0.0);
        assert_eq!(timeline.position_at(40 * second), 10.0);
        let paused = Timeline::from_ticks(-2 * second, 8 * second, second, 20 * second, false);
        assert_eq!(paused.position_at(22 * second), 3.0);
        for updated in [0, -second] {
            let timeline = Timeline::from_ticks(0, 0, second, updated, true);
            assert_eq!(timeline.position_at(22 * second), 1.0);
        }
    }

    #[test]
    fn timeline_handles_empty_ranges_and_extreme_ticks() {
        let unknown_duration = Timeline::from_ticks(5, -1, -3, 1, true);
        assert_eq!(unknown_duration.duration, 0.0);
        assert_eq!(unknown_duration.position_at(1), 0.0);
        assert_eq!(unknown_duration.position_at(10_000_001), 0.9999992);
        let paused = Timeline::from_ticks(10, 20, 30, 1, false);
        assert_eq!(paused.position_at(12), 20.0 / TICKS_PER_SECOND);
        let full_range = Timeline::from_ticks(i64::MIN, i64::MAX, i64::MAX, 1, true);
        assert_eq!(full_range.duration, u64::MAX as f64 / TICKS_PER_SECOND);
        assert_eq!(full_range.position_at(i64::MAX), full_range.duration);
        let last_tick = Timeline::from_ticks(i64::MAX - 1, i64::MAX, i64::MAX, 0, false);
        assert_eq!(last_tick.position_at(0), 1.0 / TICKS_PER_SECOND);
    }

    #[test]
    fn seek_adds_the_offset_before_saturating() {
        assert_eq!(seek_ticks(-10_000_000, 1.25), 2_500_000);
        assert_eq!(seek_ticks(10, 0.000_000_06), 11);
        assert_eq!(seek_ticks(i64::MAX - 2, 0.0), i64::MAX - 2);
        assert_eq!(
            seek_ticks(i64::MIN, (1_u64 << 63) as f64 / TICKS_PER_SECOND),
            0
        );
        assert_eq!(seek_ticks(i64::MAX - 1, 1.0), i64::MAX);
        assert_eq!(seek_ticks(i64::MIN, f64::MAX), i64::MAX);
    }
}
