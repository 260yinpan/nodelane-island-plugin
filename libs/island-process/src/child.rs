use super::Command;
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{
            ERROR_INSUFFICIENT_BUFFER, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation,
            WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Storage::FileSystem::{FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE},
        System::{
            JobObjects::{CreateJobObjectW, TerminateJobObject},
            Pipes::CreatePipe,
            Threading::*,
        },
    },
    core::{PCWSTR, PWSTR},
};

fn handle(owner: &impl AsRawHandle) -> HANDLE {
    HANDLE(owner.as_raw_handle())
}

fn pipe() -> io::Result<(File, File)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    // SAFETY: CreatePipe returns two distinct owned file handles on success.
    unsafe {
        CreatePipe(&mut read, &mut write, None, 0)?;
        Ok((
            File::from_raw_handle(read.0),
            File::from_raw_handle(write.0),
        ))
    }
}

// Win32 owns the contents, while the aligned allocation belongs to this list.
struct Attributes(Vec<usize>);
impl Attributes {
    fn new(count: u32) -> io::Result<Self> {
        let mut bytes = 0;
        // SAFETY: A null list queries the exact storage requirement.
        let probe = unsafe { InitializeProcThreadAttributeList(None, count, None, &mut bytes) };
        if let Err(e) = probe
            && e.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
        {
            return Err(e.into());
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        // SAFETY: The allocation is pointer-aligned, large enough, and never resized.
        unsafe {
            InitializeProcThreadAttributeList(Some(list), count, None, &mut bytes)?;
        }
        Ok(Self(storage))
    }
    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.0.as_mut_ptr().cast())
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: The successful initialization is paired with one deletion before storage drops.
        unsafe {
            DeleteProcThreadAttributeList(self.ptr());
        }
    }
}

fn launch(
    mut cmd: Command,
    streams: Option<[File; 3]>,
    job: Option<&OwnedHandle>,
) -> io::Result<(OwnedHandle, u32)> {
    let mut info = PROCESS_INFORMATION::default();
    let mut startup = STARTUPINFOEXW::default();
    let mut flags = CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW;
    let streams = streams.as_ref().map(|pipes| pipes.each_ref().map(handle));
    let job_handle = job.map(handle);
    let count = u32::from(streams.is_some()) + u32::from(job.is_some());
    let mut attributes = (count != 0).then(|| Attributes::new(count)).transpose()?;
    // SAFETY: Inherited handles and attribute buffers stay live until the list drops.
    // Only this child's three handles appear in HANDLE_LIST, even across concurrent launches.
    unsafe {
        if let Some(list) = &mut attributes {
            flags |= EXTENDED_STARTUPINFO_PRESENT;
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = list.ptr();
            if let Some(pipes) = &streams {
                for pipe in pipes {
                    SetHandleInformation(*pipe, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)?;
                }
                UpdateProcThreadAttribute(
                    list.ptr(),
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    Some(pipes.as_ptr().cast()),
                    size_of_val(pipes),
                    None,
                    None,
                )?;
                startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
                [
                    startup.StartupInfo.hStdInput,
                    startup.StartupInfo.hStdOutput,
                    startup.StartupInfo.hStdError,
                ] = *pipes;
            }
            if let Some(job) = &job_handle {
                UpdateProcThreadAttribute(
                    list.ptr(),
                    0,
                    PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                    Some((job as *const HANDLE).cast()),
                    size_of::<HANDLE>(),
                    None,
                    None,
                )?;
            }
        } else {
            startup.StartupInfo.cb = size_of::<STARTUPINFOW>() as u32;
        }
        CreateProcessW(
            PCWSTR::null(),
            Some(PWSTR(cmd.line.as_mut_ptr())),
            None,
            None,
            streams.is_some(),
            flags,
            cmd.environment.as_ref().map(|b| b.as_ptr().cast()),
            cmd.cwd
                .as_ref()
                .map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
            &startup.StartupInfo,
            &mut info,
        )?;
        drop(OwnedHandle::from_raw_handle(info.hThread.0));
        Ok((
            OwnedHandle::from_raw_handle(info.hProcess.0),
            info.dwProcessId,
        ))
    }
}

// spawn must return while the child is running. A delete-on-close input file keeps
// bytes available to that child without leaving a writer thread inside an unloadable DLL.
fn spawn_input(bytes: &[u8]) -> io::Result<File> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("island-stdin-{}-{id}", std::process::id()));
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .custom_flags(FILE_ATTRIBUTE_TEMPORARY.0 | FILE_FLAG_DELETE_ON_CLOSE.0)
            .open(path);
        let mut file = match file {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            other => other?,
        };
        file.write_all(bytes)?;
        file.rewind()?;
        return Ok(file);
    }
}

pub(super) fn spawn(mut cmd: Command) -> io::Result<u32> {
    let streams = if let Some(bytes) = cmd.stdin.take() {
        let nul = File::options().write(true).open("NUL")?;
        Some([spawn_input(&bytes)?, nul.try_clone()?, nul])
    } else {
        None
    };
    launch(cmd, streams, None).map(|(_, pid)| pid)
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "timeout")
}

pub(super) fn run(mut cmd: Command, timeout_ms: u32) -> io::Result<(u32, Vec<u8>, Vec<u8>)> {
    let input = cmd.stdin.take().unwrap_or_default();
    let (child_in, mut stdin) = pipe()?;
    let (stdout, child_out) = pipe()?;
    let (stderr, child_err) = pipe()?;
    // SAFETY: The new unnamed job returns a unique handle. Children enter the job
    // atomically at creation, so descendants holding a pipe can also be stopped on timeout.
    let job = unsafe { OwnedHandle::from_raw_handle(CreateJobObjectW(None, PCWSTR::null())?.0) };
    let (process, _) = launch(cmd, Some([child_in, child_out, child_err]), Some(&job))?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.into());
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let (tx, rx) = mpsc::channel();
    let code = thread::scope(|scope| {
        let result = (|| -> io::Result<u32> {
            for (mut reader, buffer) in [(stdout, &mut out), (stderr, &mut err)] {
                let tx = tx.clone();
                thread::Builder::new().spawn_scoped(scope, move || {
                    let _ = tx.send(reader.read_to_end(buffer).map(|_| ()));
                })?;
            }
            thread::Builder::new().spawn_scoped(scope, move || {
                let write = match stdin.write_all(&input) {
                    Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
                    other => other,
                };
                drop(stdin);
                let _ = tx.send(write);
            })?;
            for _ in 0..3 {
                match rx.recv_timeout(remaining()) {
                    Ok(io) => io?,
                    Err(mpsc::RecvTimeoutError::Timeout) => return Err(timeout()),
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(io::Error::other("pipe worker stopped"));
                    }
                }
            }
            // SAFETY: This thread owns the process handle through both the wait and exit-code query.
            unsafe {
                match WaitForSingleObject(handle(&process), remaining().as_millis() as u32) {
                    WAIT_OBJECT_0 => {
                        let mut code = 0;
                        GetExitCodeProcess(handle(&process), &mut code)?;
                        Ok(code)
                    }
                    WAIT_TIMEOUT => Err(timeout()),
                    _ => Err(io::Error::last_os_error()),
                }
            }
        })();
        if result.is_err() {
            // SAFETY: This job was created exclusively for this run. Terminating it
            // closes inherited pipe ends before the scope joins outstanding workers.
            unsafe {
                TerminateJobObject(handle(&job), 1)?;
                if WaitForSingleObject(handle(&process), INFINITE) != WAIT_OBJECT_0 {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        result
    })?;
    Ok((code, out, err))
}
