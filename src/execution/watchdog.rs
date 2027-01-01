//! Ends everything the sandbox started, even if fsb itself is killed.
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::FromRawFd;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

/// What to end, and the group in it that signals go to.
static SESSION: AtomicI32 = AtomicI32::new(0);
static GROUP: AtomicI32 = AtomicI32::new(0);

/// Tells a small helper process which session is running. When fsb dies, the
/// pipe closes and the helper ends that session.
pub struct Watchdog {
    pipe: File,
    marker: String,
}

/// In the environment of all that runs in a sandbox, with the sandbox's id.
pub const MARKER: &str = "FSB";

impl Watchdog {
    /// Forks, so it must run before any thread starts.
    pub fn start(id: &str) -> io::Result<Self> {
        let marker = format!("{MARKER}={id}");
        let mut ends = [0; 2];
        // SAFETY: the process has one thread, so the child may run ordinary code.
        unsafe {
            if libc::pipe(ends.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            let [read, write] = ends;
            match libc::fork() {
                -1 => Err(io::Error::last_os_error()),
                0 => {
                    libc::setsid();
                    // Holding these open would keep our caller's pipes from ending.
                    for fd in [0, 1, 2, write] {
                        libc::close(fd);
                    }
                    let mut pipe = File::from_raw_fd(read);
                    let mut session = [0; 4];
                    while pipe.read_exact(&mut session).is_ok() {}
                    kill(i32::from_ne_bytes(session), &marker);
                    libc::_exit(0)
                }
                _ => {
                    libc::close(read);
                    libc::fcntl(write, libc::F_SETFD, libc::FD_CLOEXEC);
                    Ok(Self { pipe: File::from_raw_fd(write), marker })
                }
            }
        }
    }

    pub fn begin(&self, session: i32) -> io::Result<()> {
        SESSION.store(session, Ordering::SeqCst);
        (&self.pipe).write_all(&session.to_ne_bytes())
    }

    pub fn end(&self) -> io::Result<()> {
        GROUP.store(0, Ordering::SeqCst);
        kill(SESSION.swap(0, Ordering::SeqCst), &self.marker);
        (&self.pipe).write_all(&0i32.to_ne_bytes())
    }
}

/// Ends the session, and what has left it to go on in the background: that still has
/// the marker. It looks again, as a process can start another before it ends.
fn kill(session: i32, marker: &str) {
    if session <= 0 {
        return;
    }
    let own = std::process::id() as i32;
    for _ in 0..5 {
        let mut found = false;
        for pid in processes() {
            // SAFETY: both calls take plain values.
            unsafe {
                if pid > 1 && pid != own && (libc::getsid(pid) == session || has(pid, marker)) {
                    found |= libc::kill(pid, libc::SIGKILL) == 0;
                }
            }
        }
        if !found {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(target_os = "macos")]
fn processes() -> Vec<i32> {
    let mut pids = vec![0i32; 16 * 1024];
    let bytes = (pids.len() * size_of::<i32>()) as i32;
    // SAFETY: the buffer is as long as stated.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(count.max(0) as usize);
    pids
}

#[cfg(target_os = "macos")]
/// Whether a process was started with this in its environment.
fn has(pid: i32, marker: &str) -> bool {
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: the first call only asks for the size, and the second writes at most that.
    let data = unsafe {
        let none = std::ptr::null_mut();
        if libc::sysctl(name.as_mut_ptr(), 3, none, &mut size, none, 0) != 0 {
            return false;
        }
        let mut data = vec![0u8; size];
        if libc::sysctl(name.as_mut_ptr(), 3, data.as_mut_ptr().cast(), &mut size, none, 0) != 0 {
            return false;
        }
        data.truncate(size);
        data
    };
    data.split(|byte| *byte == 0).any(|text| text == marker.as_bytes())
}

#[cfg(target_os = "linux")]
fn processes() -> Vec<i32> {
    let names = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    names.filter_map(|entry| entry.file_name().to_str()?.parse().ok()).collect()
}

#[cfg(target_os = "linux")]
fn has(pid: i32, marker: &str) -> bool {
    std::fs::read(format!("/proc/{pid}/environ"))
        .is_ok_and(|data| data.split(|byte| *byte == 0).any(|text| text == marker.as_bytes()))
}

/// Whether this process is alone in its session.
pub fn is_alone() -> bool {
    let own = std::process::id() as i32;
    // macOS lists its kernel as 0, which getsid takes for the process that asks.
    let mut others = processes().into_iter().filter(|pid| *pid > 0 && *pid != own);
    // SAFETY: getsid takes a plain value.
    !others.any(|pid| unsafe { libc::getsid(pid) } == own)
}

/// Says where signals sent to fsb go, until `Watchdog::end`.
pub fn forward_to(group: i32) {
    GROUP.store(group, Ordering::SeqCst);
}

/// Passes signals sent to fsb on to the sandbox.
pub fn forward_signals() {
    extern "C" fn forward(signal: libc::c_int) {
        let group = GROUP.load(Ordering::SeqCst);
        if group > 0 {
            // SAFETY: kill is async-signal-safe.
            unsafe { libc::kill(-group, signal) };
        }
    }
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: forward is async-signal-safe.
        unsafe { libc::signal(signal, forward as *const () as libc::sighandler_t) };
    }
}
