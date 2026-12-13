//! An unloadable DLL needs a barrier *after* the last COM Release has returned.
//! Apartment-bound delegates run on this private STA. Closing it disconnects
//! outstanding proxies; joining the thread also covers the COM vtable epilogues.

use std::{
    ffi::c_void,
    marker::PhantomData,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::Arc,
    time::Duration,
};
use windows::{
    Devices::Enumeration::DeviceWatcher,
    Foundation::TypedEventHandler,
    Win32::{
        Foundation::{
            E_NOINTERFACE, E_POINTER, E_UNEXPECTED, FreeLibrary, HANDLE, HMODULE, S_OK,
            WAIT_OBJECT_0,
        },
        System::{
            Com::{
                CO_MTA_USAGE_COOKIE, COWAIT_DISPATCH_CALLS, COWAIT_DISPATCH_WINDOW_MESSAGES,
                CoIncrementMTAUsage, CoWaitForMultipleHandles,
            },
            LibraryLoader::{
                FreeLibraryAndExitThread, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                GetModuleHandleExW,
            },
            Threading::{
                CreateEventW, CreateThread, SetEvent, THREAD_CREATION_FLAGS, WaitForSingleObject,
            },
            WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize},
        },
    },
    core::{
        GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, Owned, PCWSTR, Result, RuntimeType,
        imp::RefCount,
    },
};

// Device enumeration uses system MTA workers even when the requesting STA
// has received completion. Keep the MTA alive across this VM's queries.
pub(crate) struct Mta {
    _cookie: Owned<CO_MTA_USAGE_COOKIE>,
}

impl Mta {
    pub fn acquire() -> Result<Arc<Self>> {
        // SAFETY: The successful increment gives us one cookie. Owned balances
        // it with CoDecrementMTAUsage when the VM and its final worker release it.
        let cookie = unsafe { Owned::new(CoIncrementMTAUsage()?) };
        Ok(Arc::new(Self { _cookie: cookie }))
    }
}

// SAFETY: COM allows the cookie to be released from a different thread.
unsafe impl Send for Mta {}
// SAFETY: This opaque lease exposes no mutation or access to the cookie.
unsafe impl Sync for Mta {}

#[derive(Clone)]
pub(crate) struct Event(Arc<OwnedHandle>);

impl Event {
    pub fn new() -> Result<Self> {
        // SAFETY: Create an unnamed manual-reset event with default security.
        let handle = unsafe { CreateEventW(None, true, false, None) }?;
        // SAFETY: The successful CreateEventW transfers this handle to us.
        Ok(Self(Arc::new(unsafe {
            OwnedHandle::from_raw_handle(handle.0)
        })))
    }

    pub fn signal(&self) -> Result<()> {
        // SAFETY: The Arc keeps the event handle open throughout SetEvent.
        unsafe { SetEvent(self.handle()) }
    }

    pub fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }
}

pub(crate) fn dispatch_until(events: &[HANDLE], timeout_ms: u32) -> Result<u32> {
    let flags = COWAIT_DISPATCH_CALLS | COWAIT_DISPATCH_WINDOW_MESSAGES;
    // SAFETY: Only the private STA calls this. All events are borrowed for the wait.
    unsafe { CoWaitForMultipleHandles(flags.0 as u32, timeout_ms, events) }
}

struct Start<F> {
    module: HMODULE,
    mta: Arc<Mta>,
    run: F,
}

unsafe extern "system" fn run_sta<F: FnOnce(Result<()>) + Send + 'static>(arg: *mut c_void) -> u32 {
    // SAFETY: spawn transferred exactly this boxed Start<F> on successful CreateThread.
    let Start { module, mta, run } = *unsafe { Box::from_raw(arg.cast::<Start<F>>()) };
    // SAFETY: This new thread has never entered a COM apartment.
    let initialized = unsafe { RoInitialize(RO_INIT_SINGLETHREADED) };
    let uninitialize = initialized.is_ok();
    let failed = catch_unwind(AssertUnwindSafe(|| run(initialized))).is_err();
    if uninitialize {
        // SAFETY: All worker-owned COM objects have dropped on this STA. Uninitializing
        // disconnects its remaining standard proxies before our last loader ref goes away.
        unsafe { RoUninitialize() };
    }
    drop(mta);
    // SAFETY: All Rust task state has dropped. Release this thread's loader reference
    // and exit atomically, even if the plugin timed out and already closed its VM.
    unsafe { FreeLibraryAndExitThread(module, u32::from(failed)) }
}

pub(crate) struct Worker(OwnedHandle);

impl Worker {
    pub fn spawn<F: FnOnce(Result<()>) + Send + 'static>(mta: Arc<Mta>, run: F) -> Result<Self> {
        let mut module = HMODULE::default();
        // SAFETY: FROM_ADDRESS interprets this pointer as an address in our DLL.
        unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                PCWSTR(run_sta::<F> as *const u16),
                &mut module,
            )
        }?;
        let start = Box::into_raw(Box::new(Start { module, mta, run }));
        // SAFETY: run_sta<F> is the matching entry point and takes the box on success.
        match unsafe {
            CreateThread(
                None,
                0,
                Some(run_sta::<F>),
                Some(start.cast()),
                THREAD_CREATION_FLAGS(0),
                None,
            )
        } {
            // SAFETY: A successful CreateThread transfers an owned thread handle.
            Ok(thread) => Ok(Self(unsafe { OwnedHandle::from_raw_handle(thread.0) })),
            Err(error) => {
                // SAFETY: No thread took ownership. The caller still holds its own DLL reference.
                unsafe {
                    drop(Box::from_raw(start));
                    let _ = FreeLibrary(module);
                }
                Err(error)
            }
        }
    }

    pub fn join(&self, timeout: Duration) -> bool {
        // SAFETY: The thread handle is owned for the duration of the bounded wait.
        unsafe {
            WaitForSingleObject(HANDLE(self.0.as_raw_handle()), timeout.as_millis() as u32)
                == WAIT_OBJECT_0
        }
    }
}

// The projection's delegates advertise IAgileObject. These two WinRT delegate
// signatures instead expose only IUnknown and their own IID, so COM marshals
// Invoke and final Release back to the worker's STA.
#[repr(C)]
struct DelegateVtable<A> {
    base: IUnknown_Vtbl,
    invoke: unsafe extern "system" fn(*mut c_void, *mut c_void, A) -> HRESULT,
}

#[repr(C)]
struct Delegate<I, A: 'static, F> {
    vtable: &'static DelegateVtable<A>,
    refs: RefCount,
    call: F,
    interface: PhantomData<I>,
}

impl<I: Interface, A: 'static, F: Fn(A) -> Result<()>> Delegate<I, A, F> {
    const VTABLE: DelegateVtable<A> = DelegateVtable {
        base: IUnknown_Vtbl {
            QueryInterface: Self::query,
            AddRef: Self::retain,
            Release: Self::release,
        },
        invoke: Self::invoke,
    };

    unsafe extern "system" fn query(
        this: *mut c_void,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if iid.is_null() || out.is_null() {
            return E_POINTER;
        }
        // SAFETY: COM supplies valid IID/output slots and a live reference to this object.
        unsafe {
            if *iid == I::IID || *iid == IUnknown::IID {
                *out = this;
                Self::retain(this);
                S_OK
            } else {
                *out = ptr::null_mut();
                E_NOINTERFACE
            }
        }
    }

    unsafe extern "system" fn retain(this: *mut c_void) -> u32 {
        // SAFETY: COM owns a live reference and the vtable is the first field.
        unsafe { (*this.cast::<Self>()).refs.add_ref() }
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: Each COM owner releases exactly one reference. Only the last frees the box.
        unsafe {
            let remaining = (*this.cast::<Self>()).refs.release();
            if remaining == 0 {
                drop(Box::from_raw(this.cast::<Self>()));
            }
            remaining
        }
    }

    unsafe extern "system" fn invoke(this: *mut c_void, _: *mut c_void, arg: A) -> HRESULT {
        catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: The source holds a reference through Invoke; the constructor matches A to I.
            unsafe { ((*this.cast::<Self>()).call)(arg).into() }
        }))
        .unwrap_or(E_UNEXPECTED)
    }

    unsafe fn into_interface(call: F) -> I {
        let delegate = Box::new(Self {
            vtable: &Self::VTABLE,
            refs: RefCount::new(1),
            call,
            interface: PhantomData,
        });
        // SAFETY: The caller selected the matching WinRT Invoke ABI. Transfer the initial ref.
        unsafe { I::from_raw(Box::into_raw(delegate).cast()) }
    }
}

pub(crate) fn handler<T: Interface + RuntimeType>(
    call: impl Fn(Option<&T>) -> Result<()> + Send + Sync + 'static,
) -> TypedEventHandler<DeviceWatcher, T> {
    // SAFETY: TypedEventHandler<DeviceWatcher,T>::Invoke takes two interface pointers.
    // COM borrows the second one (possibly null) until this invocation returns.
    unsafe { Delegate::into_interface(move |arg: *mut c_void| call(T::from_raw_borrowed(&arg))) }
}

/// I must be the FindAllAsync operation's AsyncOperationCompletedHandler.
pub(crate) unsafe fn completion<I: Interface>(event: Event) -> I {
    // SAFETY: Its Invoke takes an operation pointer and a 32-bit AsyncStatus.
    unsafe { Delegate::into_interface(move |_: i32| event.signal()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread};
    use windows::{
        Win32::System::{Com::CoDisconnectObject, WinRT::RO_INIT_MULTITHREADED},
        core::{AgileReference, IInspectable},
    };

    #[test]
    fn panicking_delegate_returns_an_hresult() {
        let delegate = handler(|_: Option<&IInspectable>| panic!("test delegate panic"));
        assert_eq!(
            delegate.Invoke(None, None).unwrap_err().code(),
            E_UNEXPECTED
        );
    }

    #[test]
    fn panicking_sta_task_releases_its_mta_lease_and_exits() -> Result<()> {
        let mta = Mta::acquire()?;
        let lease = Arc::downgrade(&mta);
        let worker = Worker::spawn(mta, |_| panic!("test worker panic"))?;
        assert!(worker.join(Duration::from_secs(5)));
        assert!(lease.upgrade().is_none());
        Ok(())
    }

    #[test]
    fn late_winrt_proxy_cannot_enter_the_dll_after_its_sta_exits() -> Result<()> {
        struct TestApartment;
        impl Drop for TestApartment {
            fn drop(&mut self) {
                // SAFETY: Balance the successful RoInitialize on this test thread.
                unsafe { RoUninitialize() }
            }
        }
        // SAFETY: This test owns the MTA initialization through the proxy's release.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
        let _apartment = TestApartment;
        let (send_proxy, receive_proxy) = mpsc::channel();
        let (invoked, invocation) = mpsc::channel();
        let (released, release) = mpsc::channel();
        struct Probe(mpsc::Sender<thread::ThreadId>);
        impl Drop for Probe {
            fn drop(&mut self) {
                let _ = self.0.send(thread::current().id());
            }
        }
        let stop = Event::new()?;
        let exit = stop.clone();
        let worker = Worker::spawn(Mta::acquire()?, move |initialized| {
            let owner = thread::current().id();
            let probe = Probe(released);
            let delegate = handler(move |_: Option<&IInspectable>| {
                let _keep_alive = &probe;
                let _ = invoked.send(thread::current().id());
                Ok(())
            });
            let proxy = initialized.and_then(|()| AgileReference::new(&delegate));
            if send_proxy.send((owner, proxy)).is_ok() {
                let _ = dispatch_until(&[exit.handle()], 5000);
            }
            let identity: IUnknown = delegate.cast().unwrap();
            // SAFETY: Match registration teardown on the owning STA, with a live local reference.
            let _ = unsafe { CoDisconnectObject(&identity, None) };
        })?;
        let (owner, agile) = receive_proxy.recv_timeout(Duration::from_secs(5)).unwrap();
        let proxy = agile?.resolve()?;
        proxy.Invoke(None, None)?;
        assert_eq!(
            invocation.recv_timeout(Duration::from_secs(1)).unwrap(),
            owner
        );
        assert!(!worker.join(Duration::ZERO));
        stop.signal()?;
        assert!(worker.join(crate::discovery::CLOSE_TIMEOUT));
        assert_eq!(release.try_recv().unwrap(), owner);
        assert!(proxy.Invoke(None, None).is_err());
        Ok(())
    }
}
