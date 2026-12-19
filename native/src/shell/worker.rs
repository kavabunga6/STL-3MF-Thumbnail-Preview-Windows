//! A single-use child handles STEP and large buffered inputs. No paths or
//! streams cross the process boundary. Never run the expensive fallback in
//! the COM host if the system refuses a process or job.
use super::Deadline;
use std::{
    ffi::OsString,
    fs::File,
    io::{Read, Write},
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::PathBuf,
    process::{Command, Stdio},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HMODULE, WAIT_OBJECT_0},
        System::{
            JobObjects::*,
            LibraryLoader::{
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
                GetModuleHandleExW,
            },
            Pipes::CreatePipe,
            Threading::{CREATE_NO_WINDOW, WaitForSingleObject},
        },
    },
    core::PCWSTR,
};

type Result<T> = std::result::Result<T, &'static str>;
const MEMORY: usize = 512 << 20;
const WORKER: &str = if cfg!(feature = "reference") {
    "Explorer3DPreview.ReferenceWorker.exe"
} else {
    "Explorer3DPreview.Worker.exe"
};

fn executable() -> Result<PathBuf> {
    let mut module = HMODULE::default();
    let mut name = vec![0; 32768];
    // SAFETY: the live COM object keeps the DLL containing this function
    // loaded. The buffer is writable for exactly name.len() UTF-16 units.
    let len = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(executable as *const () as *const u16),
            &mut module,
        )
        .map_err(|_| "Cannot locate preview module")?;
        GetModuleFileNameW(Some(module), &mut name) as usize
    };
    if len == 0 || len >= name.len() {
        return Err("Invalid preview module path");
    }
    let path = PathBuf::from(OsString::from_wide(&name[..len]));
    if !path.is_absolute() {
        return Err("Expected an absolute module path");
    }
    Ok(path.with_file_name(WORKER))
}

fn job() -> Result<OwnedHandle> {
    let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
            LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_PROCESS_MEMORY
                | JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            ActiveProcessLimit: 1,
            ..Default::default()
        },
        ProcessMemoryLimit: MEMORY,
        ..Default::default()
    };
    // SAFETY: a successful creation transfers one non-inheritable handle.
    // The limit structure lives through the synchronous configuration call.
    unsafe {
        let handle =
            CreateJobObjectW(None, PCWSTR::null()).map_err(|_| "Cannot create worker job")?;
        let owner = OwnedHandle::from_raw_handle(handle.0);
        SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )
        .map_err(|_| "Cannot limit worker")?;
        Ok(owner)
    }
}

pub(super) fn render(data: &[u8], size: usize, deadline: Deadline) -> Result<Vec<u8>> {
    deadline.check()?;
    let path = executable()?;
    let mut cmd = Command::new(&path);
    cmd.current_dir(path.parent().ok_or("Worker directory missing")?);
    execute(cmd, data, size, deadline)
}

// Stdio::piped keeps a process-lifetime named-pipe directory handle in
// this Rust runtime. A COM DLL can unload and reload many times in one
// process. Own every pipe end explicitly so each activation is independent.
fn pipe() -> Result<(File, File)> {
    let (mut reader, mut writer) = (HANDLE::default(), HANDLE::default());
    // SAFETY: CreatePipe returns two distinct non-inheritable handles on
    // success. File takes each handle exactly once. Command duplicates only
    // the child-facing ends for inheritance.
    unsafe {
        CreatePipe(&mut reader, &mut writer, None, 0).map_err(|_| "Cannot create worker pipe")?;
        Ok((
            File::from_raw_handle(reader.0),
            File::from_raw_handle(writer.0),
        ))
    }
}

fn execute(mut cmd: Command, data: &[u8], size: usize, deadline: Deadline) -> Result<Vec<u8>> {
    let owner = job()?;
    let (child_in, input) = pipe()?;
    let (output, child_out) = pipe()?;
    let mut child = cmd
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(child_in)
        .stdout(child_out)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Cannot start preview worker")?;
    // Command retains the original child ends until dropped. Keeping them
    // alive would prevent a timeout or crash from unblocking exchange().
    drop(cmd);
    let process = HANDLE(child.as_raw_handle());
    // SAFETY: both owned handles are live. No document bytes are sent
    // until the worker belongs to the memory-limited job.
    if unsafe { AssignProcessToJobObject(HANDLE(owner.as_raw_handle()), process) }.is_err() {
        let _ = child.kill();
        return Err("Cannot isolate preview worker");
    }
    std::thread::scope(|scope| {
        let io = std::thread::Builder::new()
            .spawn_scoped(scope, move || exchange(input, output, data, size))
            .map_err(|_| "Cannot start worker I/O")?;
        // SAFETY: keep the process handle alive through the wait.
        let status = unsafe { WaitForSingleObject(process, deadline.millis_left()) };
        // Closing the last job handle terminates only this request's child
        // and wakes pipe I/O even when decoding or output stalled.
        drop(owner);
        let pixels = io.join().map_err(|_| "Worker I/O failed")?;
        if status != WAIT_OBJECT_0 {
            return Err("Preview worker timed out");
        }
        deadline.check()?;
        if !child.try_wait().ok().flatten().is_some_and(|s| s.success()) {
            return Err("Worker did not exit successfully");
        }
        pixels.ok_or("Preview worker failed")
    })
}

fn exchange(mut input: File, mut output: File, data: &[u8], size: usize) -> Option<Vec<u8>> {
    input.write_all(&(size as u32).to_le_bytes()).ok()?;
    input.write_all(&(data.len() as u32).to_le_bytes()).ok()?;
    input.write_all(data).ok()?;
    drop(input);
    let mut pixels = vec![0; size * size * 4];
    output.read_exact(&mut pixels).ok()?;
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    // Run just this test in a child that never drains stdin. The parent's
    // timeout must release the blocked writer as well as the child process.
    #[test]
    fn stalled_reader() {
        if std::env::var_os("EXPLORER_PREVIEW_STALL_TEST").is_some() {
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    fn timeout_interrupts_full_pipe() {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "shell::worker::tests::stalled_reader"])
            .env("EXPLORER_PREVIEW_STALL_TEST", "1");
        let start = Instant::now();
        let result = execute(
            command,
            &vec![0; 2 << 20],
            64,
            Deadline(start + Duration::from_millis(300)),
        );
        assert_eq!(result.unwrap_err(), "Preview worker timed out");
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
