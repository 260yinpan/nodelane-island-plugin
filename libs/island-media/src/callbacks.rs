//! Only system COM proxies leave this private STA. Revoking an event by itself can
//! leave a queued Invoke or a final Release on a Windows thread pool thread. Joining
//! the apartment disconnects even proxies retained by an unresponsive async operation.

use std::{
    ffi::c_void,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};
use windows::{
    Foundation::TypedEventHandler,
    Win32::{
        Foundation::{E_NOINTERFACE, E_POINTER, RPC_E_DISCONNECTED, S_OK},
        System::{
            Com::{COINIT_APARTMENTTHREADED, COWAIT_DISPATCH_CALLS, CoWaitForMultipleHandles},
            Threading::INFINITE,
        },
    },
    core::{
        AgileReference, GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, Result, RuntimeType,
    },
};

use crate::runtime::{Apartment, Event, required};

type Request = Box<dyn FnOnce() + Send>;

pub(crate) struct Callbacks {
    requests: Option<mpsc::Sender<Request>>,
    wake: Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Callbacks {
    pub fn new() -> Result<Self> {
        let wake = Event::new(false)?;
        let signal = wake.clone();
        let (tx, rx) = mpsc::channel::<Request>();
        let (started, result) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("island.media callbacks".into())
            .spawn(move || {
                let apartment = Apartment::init(COINIT_APARTMENTTHREADED);
                let _ = started.send(apartment.as_ref().map(|_| ()).map_err(Clone::clone));
                let Ok(_apartment) = apartment else { return };
                loop {
                    match rx.try_recv() {
                        Ok(request) => request(),
                        Err(mpsc::TryRecvError::Disconnected) => break,
                        Err(mpsc::TryRecvError::Empty) => {
                            // SAFETY: COM dispatches apartment calls while waiting on our owned event.
                            if unsafe {
                                CoWaitForMultipleHandles(
                                    COWAIT_DISPATCH_CALLS.0 as u32,
                                    INFINITE,
                                    &[signal.handle()],
                                )
                            }
                            .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            })?;
        let callbacks = Self {
            requests: Some(tx),
            wake,
            thread: Some(thread),
        };
        result.recv().map_err(|_| RPC_E_DISCONNECTED)??;
        Ok(callbacks)
    }

    pub fn changed<S: Interface + RuntimeType + 'static, A: Interface + RuntimeType + 'static>(
        &self,
        event: Arc<Event>,
    ) -> Result<TypedEventHandler<S, A>> {
        // SAFETY: Both arguments to Invoke are COM interface pointers for this event.
        unsafe { self.proxy::<TypedEventHandler<S, A>, *mut c_void>(event) }
    }

    // SAFETY: D must be a WinRT completion handler whose Invoke takes an operation and AsyncStatus.
    pub unsafe fn completion<D: Interface + 'static>(&self, event: Arc<Event>) -> Result<D> {
        // SAFETY: AsyncStatus is represented by i32 in both completion handler interfaces.
        unsafe { self.proxy::<D, i32>(event) }
    }

    unsafe fn proxy<D: Interface + 'static, A: 'static>(&self, event: Arc<Event>) -> Result<D> {
        let (tx, rx) = mpsc::channel();
        let request = Box::new(move || {
            let object = Box::new(SignalDelegate {
                vtable: (&Vtable::<A>::VALUE as *const Vtable<A>).cast(),
                iid: D::IID,
                refs: AtomicU32::new(1),
                event,
            });
            // SAFETY: Only the two typed constructors call this method. The first word
            // is D's four-slot vtable and the initial reference transfers to D.
            let delegate = unsafe { D::from_raw(Box::into_raw(object).cast()) };
            let _ = tx.send(AgileReference::new(&delegate));
        });
        self.requests
            .as_ref()
            .expect("callback apartment is live")
            .send(request)
            .map_err(|_| RPC_E_DISCONNECTED)?;
        self.wake.signal();
        let reference = rx.recv().map_err(|_| RPC_E_DISCONNECTED)?;
        required(reference.and_then(|reference| reference.resolve()))
    }
}

impl Drop for Callbacks {
    fn drop(&mut self) {
        self.requests.take();
        self.wake.signal();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

// The projection's ordinary delegates advertise IAgileObject. This delegate deliberately
// exposes just its typed IID and IUnknown so COM serializes every call on its owning STA.
#[repr(C)]
struct SignalDelegate {
    vtable: *const c_void,
    iid: GUID,
    refs: AtomicU32,
    event: Arc<Event>,
}

#[repr(C)]
struct Vtable<A> {
    unknown: IUnknown_Vtbl,
    invoke: unsafe extern "system" fn(*mut c_void, *mut c_void, A) -> HRESULT,
}

impl<A> Vtable<A> {
    const VALUE: Self = Self {
        unknown: IUnknown_Vtbl {
            QueryInterface: query,
            AddRef: retain,
            Release: release,
        },
        invoke: invoke::<A>,
    };
}

unsafe extern "system" fn query(
    this: *mut c_void,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM supplies a referenced object, a readable IID and a writable result slot.
    unsafe {
        if *iid == IUnknown::IID || *iid == (*this.cast::<SignalDelegate>()).iid {
            retain(this);
            *out = this;
            S_OK
        } else {
            *out = ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn retain(this: *mut c_void) -> u32 {
    // SAFETY: AddRef always borrows an existing reference to this allocation.
    unsafe {
        (*this.cast::<SignalDelegate>())
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    let object = this.cast::<SignalDelegate>();
    // SAFETY: Each Release consumes one reference. Only the final owner reconstructs the box.
    unsafe {
        let count = (*object).refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if count == 0 {
            drop(Box::from_raw(object));
        }
        count
    }
}

unsafe extern "system" fn invoke<A>(this: *mut c_void, _: *mut c_void, _: A) -> HRESULT {
    // SAFETY: The invoking COM reference keeps this event alive for the call.
    unsafe { (*this.cast::<SignalDelegate>()).event.signal() };
    S_OK
}

#[cfg(test)]
mod tests {
    #[test]
    fn queries_reuse_the_sta_and_module_drop_disconnects_retained_proxies()
    -> windows::core::Result<()> {
        use super::*;
        use crate::media::Manager;
        use windows::{
            Media::Control::CurrentSessionChangedEventArgs,
            Win32::System::Com::COINIT_MULTITHREADED,
        };
        let _apartment = Apartment::init(COINIT_MULTITHREADED)?;
        let mut module = crate::Module::new(None)?;
        assert!(module.callbacks.is_none());
        module.query(|_, _| Ok(()))?;
        let callbacks = module.callbacks.as_ref().unwrap();
        let signal = Event::new(true)?;
        let proxy = callbacks.changed::<Manager, CurrentSessionChangedEventArgs>(signal.clone())?;
        module.query(|_, _| Ok(()))?;
        proxy.Invoke(None, None)?;
        assert!(signal.signaled());
        drop(module);
        assert_eq!(
            Arc::strong_count(&signal),
            1,
            "COM retained the native delegate"
        );
        assert!(proxy.Invoke(None, None).is_err());
        drop(proxy);
        Ok(())
    }
}
