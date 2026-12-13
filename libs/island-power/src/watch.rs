//! Only a COM proxy leaves the subscription's STA. Even a publisher holding an old
//! copy of that proxy cannot enter this DLL after the STA disconnects and exits.

use crate::{
    lua::Host,
    status::{Apartment, Manager},
};
use std::{
    ffi::{CString, c_void},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
};
use windows::{
    Foundation::EventHandler,
    Win32::{
        Foundation::{E_UNEXPECTED, HANDLE},
        System::{
            Com::{CoDisconnectObject, CoWaitForMultipleHandles},
            Threading::{CreateEventW, INFINITE, SetEvent},
            WinRT::RO_INIT_SINGLETHREADED,
        },
    },
    core::{
        AgileReference, Error, HRESULT, IInspectable, IUnknown, IUnknown_Vtbl, Interface, Result,
        implement, interface,
    },
};

type Handler = EventHandler<IInspectable>;

// EventHandler::new implements IAgileObject. Use the very same delegate ABI
// with standard STA marshaling so Invoke *and Release* run on the joined thread.
#[interface("c50898f6-c536-5f47-8583-8b2c2438a13b")]
unsafe trait IPowerChanged: IUnknown {
    fn invoke(&self, sender: *mut c_void, args: *mut c_void) -> HRESULT;
}
const _: () = assert!(IPowerChanged::IID.to_u128() == Handler::IID.to_u128());

#[implement(IPowerChanged, Agile = false)]
struct PowerChanged(Box<dyn Fn()>);

impl IPowerChanged_Impl for PowerChanged_Impl {
    unsafe fn invoke(&self, _: *mut c_void, _: *mut c_void) -> HRESULT {
        (self.0)();
        HRESULT(0)
    }
}

struct CallbackThread {
    stop: Arc<OwnedHandle>,
    thread: Option<JoinHandle<()>>,
}

impl CallbackThread {
    fn start(
        create: impl FnOnce() -> Result<PowerChanged> + Send + 'static,
    ) -> Result<(Self, Handler)> {
        // SAFETY: CreateEventW returns a new unnamed kernel event owned by these two threads.
        let stop = Arc::new(unsafe {
            OwnedHandle::from_raw_handle(CreateEventW(None, true, false, None)?.0)
        });
        let thread_stop = stop.clone();
        let (ready, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("Island PowerManager".into())
            .spawn(move || {
                let run = || -> Result<()> {
                    let _sta = Apartment::enter(RO_INIT_SINGLETHREADED)?;
                    let local: IPowerChanged = create()?.into();
                    let handler = local.cast::<Handler>()?;
                    let reference = AgileReference::new(&handler)?;
                    if ready.send(Ok(reference)).is_ok() {
                        // SAFETY: On this STA, COM dispatches incoming proxy calls while blocked
                        // on the owned stop event. No timeout, polling or Lua access.
                        unsafe {
                            let _ = CoWaitForMultipleHandles(
                                0,
                                INFINITE,
                                &[HANDLE(thread_stop.as_raw_handle())],
                            );
                            CoDisconnectObject(&*local, None)?;
                        }
                    }
                    Ok(())
                };
                if let Err(e) = run() {
                    let _ = ready.send(Err(e));
                }
            })?;
        let worker = Self {
            stop,
            thread: Some(thread),
        };
        let reference = rx.recv().map_err(|_| Error::from(E_UNEXPECTED))??;
        Ok((worker, reference.resolve()?))
    }
}

impl Drop for CallbackThread {
    fn drop(&mut self) {
        // SAFETY: This object owns a live stop event until the worker has exited.
        unsafe { SetEvent(HANDLE(self.stop.as_raw_handle())) }.expect("owned stop event is valid");
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Remove = unsafe extern "system" fn(*mut c_void, i64) -> HRESULT;

pub(crate) struct Subscription {
    manager: Manager,
    tokens: Vec<(Remove, i64)>,
    _worker: CallbackThread,
    // Drop apartment-bound values and join the worker before balancing RoInitialize.
    _apartment: Apartment,
}

impl Subscription {
    pub fn start(host: Host, event: CString) -> Result<Self> {
        let apartment = Apartment::caller()?;
        let manager = Manager::open()?;
        let (worker, proxy) = CallbackThread::start(move || {
            let source = Manager::open()?;
            let notify = host.notify_changes(event, source.snapshot()?);
            Ok(PowerChanged(Box::new(move || {
                if let Ok(next) = source.snapshot() {
                    notify(next);
                }
            })))
        })?;

        let mut sub = Self {
            manager,
            tokens: Vec::with_capacity(5),
            _worker: worker,
            _apartment: apartment,
        };
        sub.register(proxy)?;
        Ok(sub)
    }

    // Consume the apartment's proxy here so its Release also precedes rollback
    // and RoUninitialize if registration fails partway through.
    fn register(&mut self, proxy: Handler) -> Result<()> {
        let api = self.manager.0.vtable();
        for (add, remove) in [
            (
                api.RemainingChargePercentChanged,
                api.RemoveRemainingChargePercentChanged,
            ),
            (api.BatteryStatusChanged, api.RemoveBatteryStatusChanged),
            (
                api.PowerSupplyStatusChanged,
                api.RemovePowerSupplyStatusChanged,
            ),
            (
                api.EnergySaverStatusChanged,
                api.RemoveEnergySaverStatusChanged,
            ),
            (
                api.RemainingDischargeTimeChanged,
                api.RemoveRemainingDischargeTimeChanged,
            ),
        ] {
            let mut token = 0;
            // SAFETY: Each add receives an EventHandler<IInspectable> proxy valid in the
            // factory's apartment. Record each successful token before the next fallible call.
            unsafe { add(self.manager.0.as_raw(), proxy.as_raw(), &mut token).ok()? };
            self.tokens.push((remove, token));
        }
        // A transition between the initial snapshot and the final registration also counts.
        proxy.Invoke(None, None)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        for (remove, token) in self.tokens.drain(..).rev() {
            // SAFETY: This is the matching remove slot, original factory, apartment and token.
            // Always revoke the others and disconnect the STA even if a source already went away.
            unsafe {
                let _ = remove(self.manager.0.as_raw(), token);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows::Win32::{Foundation::WAIT_OBJECT_0, System::Threading::WaitForSingleObject};

    #[test]
    fn cancellation_joins_an_inflight_invoke_and_disconnects_retained_publisher_proxies()
    -> Result<()> {
        let _caller = Apartment::caller()?;
        let (entered, invoking) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (dropped, destroyed) = mpsc::channel();
        struct OnDrop(mpsc::Sender<thread::ThreadId>);
        impl Drop for OnDrop {
            fn drop(&mut self) {
                let _ = self.0.send(thread::current().id());
            }
        }
        let (worker, stale_proxy) = CallbackThread::start(move || {
            let lifetime = OnDrop(dropped);
            Ok(PowerChanged(Box::new(move || {
                let _keep_alive = &lifetime;
                let _ = entered.send(thread::current().id());
                let _ = resume.recv_timeout(Duration::from_secs(10));
            })))
        })?;
        let owner = worker.thread.as_ref().unwrap().thread().id();
        let reference = AgileReference::new(&stale_proxy)?;
        let caller = thread::spawn(move || -> Result<()> {
            let _apartment = Apartment::caller()?;
            reference.resolve()?.Invoke(None, None)
        });
        assert_eq!(
            invoking.recv_timeout(Duration::from_secs(5)).unwrap(),
            owner
        );
        let stop = worker.stop.clone();
        let closer = thread::spawn(move || drop(worker));
        // SAFETY: stop is a retained handle to the actual cancellation event.
        let signaled = unsafe { WaitForSingleObject(HANDLE(stop.as_raw_handle()), 5_000) };
        assert_eq!(signaled, WAIT_OBJECT_0);
        assert!(!closer.is_finished());
        release.send(()).unwrap();
        caller.join().unwrap()?;
        closer.join().unwrap();
        assert_eq!(destroyed.try_recv().unwrap(), owner);
        assert!(stale_proxy.Invoke(None, None).is_err());
        Ok(())
    }
}
