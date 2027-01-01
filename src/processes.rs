//! Finds and ends processes: those of a session, and those that a run has marked.
use std::time::Duration;

/// A session of which the processes are to end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Session {
    pub id: i32,
    /// Its first process is fsb itself, which goes on.
    pub is_ours: bool,
}

/// Ends all in the sessions, and what has the marker in its environment. It looks again, as a
/// process can start another before it ends.
pub fn end(sessions: &[Session], marker: Option<&str>) {
    let own = std::process::id() as i32;
    let is_meant = |pid: i32| {
        // SAFETY: getsid takes a plain value.
        let id = unsafe { libc::getsid(pid) };
        let mut of = sessions.iter().filter(|session| session.id == id && id > 0);
        of.any(|session| !(session.is_ours && pid == id))
            || marker.is_some_and(|marker| has(pid, marker))
    };
    for _ in 0..5 {
        let mut found = false;
        for pid in all().into_iter().filter(|pid| *pid > 1 && *pid != own) {
            if is_meant(pid) {
                // SAFETY: kill takes plain values.
                found |= unsafe { libc::kill(pid, libc::SIGKILL) } == 0;
            }
        }
        if !found {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether this process is alone in its session.
pub fn is_alone() -> bool {
    let own = std::process::id() as i32;
    // macOS lists its kernel as 0, which getsid takes for the process that asks.
    let mut others = all().into_iter().filter(|pid| *pid > 0 && *pid != own);
    // SAFETY: getsid takes a plain value.
    !others.any(|pid| unsafe { libc::getsid(pid) } == own)
}

#[cfg(target_os = "macos")]
fn all() -> Vec<i32> {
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
fn all() -> Vec<i32> {
    let names = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    names.filter_map(|entry| entry.file_name().to_str()?.parse().ok()).collect()
}

#[cfg(target_os = "linux")]
fn has(pid: i32, marker: &str) -> bool {
    std::fs::read(format!("/proc/{pid}/environ"))
        .is_ok_and(|data| data.split(|byte| *byte == 0).any(|text| text == marker.as_bytes()))
}
