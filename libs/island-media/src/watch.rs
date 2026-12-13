use std::{
    collections::BTreeMap,
    ffi::{CStr, CString},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::{
        CurrentSessionChangedEventArgs, MediaPropertiesChangedEventArgs,
        PlaybackInfoChangedEventArgs, SessionsChangedEventArgs, TimelinePropertiesChangedEventArgs,
    },
    Win32::System::{Com::COINIT_MULTITHREADED, Threading::INFINITE},
    core::{Interface, Result, RuntimeType},
};

use crate::{
    callbacks::Callbacks,
    lua::Host,
    media::{self, Manager, Session, State},
    runtime::{Apartment, Event, Wait, wait_for},
};

pub(crate) type Snapshot = Arc<std::result::Result<Option<State>, String>>;

#[derive(Default)]
struct Route {
    subscribers: usize,
    pending: bool,
}

#[derive(Default)]
struct Shared {
    published: Mutex<Option<Snapshot>>,
    routes: Mutex<BTreeMap<CString, Route>>,
}

impl Shared {
    fn read(&self) -> Option<Snapshot> {
        // Errors deduplicate notifications, but cannot answer a later current() call.
        self.published
            .lock()
            .expect("media cache lock")
            .as_ref()
            .filter(|snapshot| snapshot.is_ok())
            .cloned()
    }

    fn add(&self, name: CString) {
        let mut routes = self.routes.lock().expect("media routes lock");
        let route = routes.entry(name).or_default();
        route.subscribers += 1;
        route.pending = true;
    }

    fn remove(&self, name: &CStr) -> bool {
        let mut routes = self.routes.lock().expect("media routes lock");
        if let Some(route) = routes.get_mut(name) {
            route.subscribers -= 1;
            if route.subscribers == 0 {
                routes.remove(name);
            }
        }
        routes.is_empty()
    }

    fn publish(&self, value: Result<Option<State>>, post: impl Fn(&CStr) -> bool) {
        let snapshot = Arc::new(value.map_err(|e| e.to_string()));
        let old = self
            .published
            .lock()
            .expect("media cache lock")
            .replace(snapshot.clone());
        // Compare artwork outside the lock used by current().
        self.notify(old.as_ref() != Some(&snapshot), post);
    }

    fn notify(&self, changed: bool, post: impl Fn(&CStr) -> bool) {
        let mut routes = self.routes.lock().expect("media routes lock");
        // Keep cancellation ordered with posts. A rejected post stays pending for the next event.
        for (name, route) in routes.iter_mut() {
            if changed || route.pending {
                route.pending = !post(name);
            }
        }
    }
}

pub(crate) struct Worker {
    shared: Arc<Shared>,
    stop: Arc<Event>,
    added: Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(host: Host, event: CString) -> Result<Self> {
        let stop = Event::new(true)?;
        let added = Event::new(false)?;
        let shared = Arc::new(Shared::default());
        shared.add(event);
        let worker_stop = stop.clone();
        let subscribed = added.clone();
        let output = shared.clone();
        let thread = thread::Builder::new()
            .name("island.media".into())
            .spawn(move || {
                loop {
                    let Err(error) = listen(&worker_stop, &subscribed, &output, host) else {
                        break;
                    };
                    if worker_stop.signaled() {
                        break;
                    }
                    output.publish(Err(error), |name| host.post(name));
                    if !matches!(wait_for([&worker_stop, &subscribed], INFINITE), Ok(1)) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            shared,
            stop,
            added,
            thread: Some(thread),
        })
    }

    pub fn add(&self, name: CString) {
        self.shared.add(name);
        self.added.signal();
    }

    pub fn remove(&self, name: &CStr) -> bool {
        self.shared.remove(name)
    }

    pub fn cached(&self) -> Option<Snapshot> {
        self.shared.read()
    }

    pub fn retry_listen(&self) {
        self.added.signal();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.signal();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Revoke<S> = fn(&S, i64) -> Result<()>;

struct Events<S> {
    source: S,
    tokens: Vec<(i64, Revoke<S>)>,
}

impl<S: Interface + RuntimeType + 'static> Events<S> {
    fn new(source: S) -> Self {
        Self {
            source,
            tokens: Vec::new(),
        }
    }

    fn subscribe<A: Interface + RuntimeType + 'static>(
        &mut self,
        handler: TypedEventHandler<S, A>,
        add: impl FnOnce(&S, &TypedEventHandler<S, A>) -> Result<i64>,
        revoke: Revoke<S>,
    ) -> Result<()> {
        let token = add(&self.source, &handler)?;
        self.tokens.push((token, revoke));
        Ok(())
    }
}

impl<S> Drop for Events<S> {
    fn drop(&mut self) {
        for (token, revoke) in self.tokens.drain(..) {
            let _ = revoke(&self.source, token);
        }
    }
}

fn bind_session(
    session: Session,
    callbacks: &Callbacks,
    changed: &Arc<Event>,
    playback: &Arc<Event>,
) -> Result<Events<Session>> {
    let mut events = Events::new(session);
    events.subscribe(
        callbacks.changed::<_, MediaPropertiesChangedEventArgs>(changed.clone())?,
        |s, h| s.MediaPropertiesChanged(h),
        Session::RemoveMediaPropertiesChanged,
    )?;
    events.subscribe(
        callbacks.changed::<_, PlaybackInfoChangedEventArgs>(playback.clone())?,
        |s, h| s.PlaybackInfoChanged(h),
        Session::RemovePlaybackInfoChanged,
    )?;
    events.subscribe(
        callbacks.changed::<_, TimelinePropertiesChangedEventArgs>(playback.clone())?,
        |s, h| s.TimelinePropertiesChanged(h),
        Session::RemoveTimelinePropertiesChanged,
    )?;
    Ok(events)
}

fn listen(stop: &Event, added: &Event, shared: &Shared, host: Host) -> Result<()> {
    let _apartment = Apartment::init(COINIT_MULTITHREADED)?;
    let callbacks = Callbacks::new()?;
    let changed = Event::new(false)?;
    let playback = Event::new(false)?;
    let mut manager = Events::new(media::manager(&Wait::new(&callbacks, Some(stop)))?);
    manager.subscribe(
        callbacks.changed::<_, SessionsChangedEventArgs>(changed.clone())?,
        |m, h| m.SessionsChanged(h),
        Manager::RemoveSessionsChanged,
    )?;
    manager.subscribe(
        callbacks.changed::<_, CurrentSessionChangedEventArgs>(changed.clone())?,
        |m, h| m.CurrentSessionChanged(h),
        Manager::RemoveCurrentSessionChanged,
    )?;
    let mut bound: Option<Events<Session>> = None;
    let mut track = None;
    loop {
        let wait = Wait::new(&callbacks, Some(stop));
        wait.check()?;
        // A failed manager cannot deliver future session changes. Reactivate it on retry.
        let session = media::session(&manager.source)?;
        let binding = if bound.as_ref().map(|b| &b.source) != session.as_ref() {
            bound.take();
            track = None;
            session
                .map(|s| bind_session(s, &callbacks, &changed, &playback))
                .transpose()
                .map(|events| bound = events)
        } else {
            Ok(())
        };
        let value = binding.and_then(|()| match &bound {
            Some(bound) => media::snapshot(&manager.source, &bound.source, &wait, &mut track),
            None => Ok(None),
        });
        if stop.signaled() {
            return Ok(());
        }
        if !matches!(value, Ok(Some(_))) {
            track = None;
        }
        let retry = value.is_err();
        shared.publish(value, |name| host.post(name));
        loop {
            match wait_for([stop, &changed, &playback, added], INFINITE)? {
                0 => return Ok(()),
                1 => {
                    track = None;
                    break;
                }
                2 => break,
                _ if retry => break,
                _ => shared.notify(false, |name| host.post(name)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notify_on_new_subscriptions_and_retry_rejected_posts() {
        use super::*;
        use crate::media::tests::state;
        use std::cell::Cell;
        let shared = Shared::default();
        shared.add(c"media".to_owned());
        shared.publish(Ok(None), |_| false);
        let count = Cell::new(0);
        let post = |_: &CStr| {
            count.set(count.get() + 1);
            true
        };
        shared.publish(Ok(None), post);
        assert_eq!(count.get(), 1);
        assert!(matches!(&*shared.read().unwrap(), Ok(None)));
        shared.publish(Ok(None), post);
        assert_eq!(count.get(), 1, "reads must not rearm identical snapshots");
        shared.add(c"media".to_owned());
        shared.notify(false, post);
        assert_eq!(count.get(), 2);
        assert!(!shared.remove(c"media"));
        shared.publish(Ok(Some(state("paused", 0, 0))), |_| false);
        shared.notify(false, post);
        assert_eq!(count.get(), 3, "retry even if an earlier post succeeded");
        assert!(shared.remove(c"media"));
        shared.publish(Ok(None), post);
        assert_eq!(count.get(), 3);
    }

    #[test]
    fn track_controls_and_timeline_changes_notify_even_without_reads() {
        use super::*;
        use crate::media::tests::state;
        use std::cell::Cell;
        let shared = Shared::default();
        shared.add(c"media".to_owned());
        let sent = Cell::new(0);
        let publish = |state, expected| {
            shared.publish(Ok(Some(state)), |_| {
                sent.set(sent.get() + 1);
                true
            });
            assert_eq!(sent.get(), expected);
        };
        publish(state("playing", 10, 100), 1);
        publish(state("playing", 20, 110), 1); // advancing on the same timeline
        publish(state("playing", 50, 110), 2); // seek
        publish(state("paused", 50, 110), 3);
        publish(state("paused", 50, 120), 3); // a paused position ignores the timestamp
        let mut changed = state("paused", 50, 120);
        changed.can_seek = false;
        publish(changed, 4);
        let next_track = || {
            let mut s = state("paused", 50, 120);
            s.can_seek = false;
            Arc::get_mut(&mut s.track).unwrap().title = "next".into();
            s
        };
        publish(next_track(), 5);
        let mut artwork = next_track();
        Arc::get_mut(&mut artwork.track).unwrap().cover = None;
        publish(artwork, 6);
        let mut same_track = next_track();
        Arc::get_mut(&mut same_track.track).unwrap().cover = None;
        same_track.source = media::Source::Fixture(2);
        publish(same_track, 7);
    }

    #[test]
    fn current_reads_live_after_activation_failure_then_resumes_cached_reads()
    -> windows::core::Result<()> {
        use super::*;
        use crate::{Module, media::tests::state};
        use std::cell::Cell;
        use windows::Win32::Foundation::E_FAIL;
        let shared = Arc::new(Shared::default());
        let added = Event::new(false)?;
        let mut module = Module {
            worker: Some(Worker {
                shared: shared.clone(),
                stop: Event::new(true)?,
                added: added.clone(),
                thread: None,
            }),
            ..Module::new(None)?
        };
        shared.add(c"media".to_owned());
        let notified = Cell::new(false);
        shared.publish(Err(E_FAIL.into()), |_| {
            notified.set(true);
            true
        });
        assert!(
            notified.get(),
            "startup failure still delivers the first notification"
        );
        assert!(shared.read().is_none());
        let recovered = module.current(|_, _| Ok(Some(state("paused", 0, 0))));
        assert!(matches!(&*recovered, Ok(Some(s)) if s.status == "paused"));
        assert_eq!(
            wait_for([&added], 0)?,
            0,
            "live query should wake the listener"
        );
        let playing = state("playing", 0, 0);
        module.bind(Some(&playing.source));
        shared.publish(Ok(Some(playing)), |_| true);
        let cached = module.current(|_, _| panic!("ready cache queried the system"));
        assert!(matches!(&*cached, Ok(Some(s)) if s.status == "playing"));
        shared.publish(Err(E_FAIL.into()), |_| true);
        let current = module.current(|_, previous| match previous {
            Some(_) => Err(E_FAIL.into()),
            None => Ok(None),
        });
        assert!(matches!(&*current, Ok(None)));
        assert_eq!(wait_for([&added], 0)?, 0, "断连后首次回读应恢复监听");
        Ok(())
    }
}
