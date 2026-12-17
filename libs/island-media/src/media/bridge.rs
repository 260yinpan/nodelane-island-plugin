//! 双会话适配：只在系统当前应用内查找同曲增强会话，标记和曲目匹配规则由播放器提供。
use super::{Manager, PlaybackStatus, Session, Wait, metadata, players, sample, video};
use windows::core::Result;

pub fn pair(manager: &Manager, current: &Session) -> Option<[Session; 2]> {
    // GetCurrentSession 与 GetSessions 可能为同一会话返回不同的 COM 对象，不能靠指针排除自身。
    let id = current.SourceAppUserModelId().ok()?;
    if !players::has_bridge(&id.to_string_lossy()) {
        return None;
    }
    let mut matching = manager
        .GetSessions()
        .ok()?
        .into_iter()
        .filter(|s| s.SourceAppUserModelId().is_ok_and(|other| other == id));
    let pair = [matching.next()?, matching.next()?];
    matching.next().is_none().then_some(pair)
}

pub fn find(current: &Session, pair: &[Session; 2], wait: &Wait) -> Option<Session> {
    let (native, _) = metadata(current, wait).ok()?;
    if native.song_id.is_some() {
        return None;
    }
    // 只有一条带标记时，才能确定增强会话的身份。切歌期间两侧信息不同步时保留系统选择。
    let mut matched = None;
    for session in pair {
        let (track, _) = metadata(session, wait).ok()?;
        if track.song_id.is_some() {
            if matched.is_some() || !players::same_song(&native, &track) {
                return None;
            }
            matched = Some(session.clone());
        }
    }
    matched
}

fn usable(current: &Session, other: &Session) -> Result<bool> {
    let primary = current.GetPlaybackInfo()?;
    let candidate = other.GetPlaybackInfo()?;
    let status = primary.PlaybackStatus()?;
    Ok(
        matches!(status, PlaybackStatus::Playing | PlaybackStatus::Paused)
            && candidate.PlaybackStatus()? == status
            && !video(primary.PlaybackType())
            && !video(candidate.PlaybackType())
            && (!primary.Controls()?.IsPlaybackPositionEnabled()?
                || sample(current)?.duration == 0.)
            && candidate.Controls()?.IsPlaybackPositionEnabled()?
            && sample(other)?.duration > 0.,
    )
}

pub fn preferred<'a>(current: &'a Session, other: Option<&'a Session>) -> &'a Session {
    // 状态和时间轴独立通知；每次重查权限，增强会话未就绪或断开时回到原生会话。
    other
        .filter(|s| usable(current, s).unwrap_or(false))
        .unwrap_or(current)
}

pub(super) fn resolve(manager: &Manager, current: &Session, wait: &Wait) -> Session {
    let other = pair(manager, current).and_then(|p| find(current, &p, wait));
    preferred(current, other.as_ref()).clone()
}
