//! Finds and ends processes: those of a session, and those that a run has marked.
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A session of which the processes are to end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Session {
    pub id: i32,
    /// Its first process is fsb itself, which goes on.
    pub is_ours: bool,
}

/// What came of looking at a process.
enum Look {
    Other,
    Ended,
    /// It could not be told, as it was just becoming another program, or is another user's.
    Unsure,
}

/// The longest that `end` takes, which is only for a sandbox that starts processes without end.
const LIMIT: Duration = Duration::from_secs(2);

/// Ends all in the sessions, and what has the marker in its environment.
pub fn end(sessions: &[Session], marker: Option<&str>) {
    let own = std::process::id() as i32;
    let look = |pid: i32| {
        // SAFETY: getsid takes a plain value.
        let id = unsafe { libc::getsid(pid) };
        if pid <= 1 || pid == own || id < 0 {
            return Look::Other;
        }
        let mut of = sessions.iter().filter(|session| session.id == id);
        let is_meant = match of.any(|session| !(session.is_ours && pid == id)) {
            true => Some(true),
            false => marker.map_or(Some(false), |marker| has(pid, marker)),
        };
        if is_meant == Some(true) {
            // SAFETY: kill takes plain values.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        match is_meant {
            Some(true) => Look::Ended,
            Some(false) => Look::Other,
            None => Look::Unsure,
        }
    };
    hunt(all, look, is_over, LIMIT);
}

/// Lists the processes and looks at each, again and again until a list has none that is new.
/// A process can start another and end before it is looked at, so to have ended all that was
/// on a list is not enough.
fn hunt(
    mut list: impl FnMut() -> Vec<i32>,
    mut look: impl FnMut(i32) -> Look,
    is_over: impl Fn(i32) -> bool,
    limit: Duration,
) {
    const LOOKS: u8 = 5;
    const PAUSE: Duration = Duration::from_millis(1);
    /// Nothing of its program runs in one that was killed, but it may take a while to go.
    const TO_GO: Duration = Duration::from_millis(100);
    let start = Instant::now();
    let mut looks: HashMap<i32, u8> = HashMap::new();
    let mut ended = Vec::new();
    let mut last_new = start;
    while start.elapsed() < limit {
        let (mut is_new, mut is_unsure) = (false, false);
        for pid in list() {
            let count = looks.entry(pid).or_default();
            if *count >= LOOKS {
                continue;
            }
            match look(pid) {
                Look::Unsure => {
                    *count += 1;
                    is_unsure = true;
                    continue;
                }
                Look::Ended => ended.push(pid),
                Look::Other => {}
            }
            *count = LOOKS;
            is_new = true;
        }
        if is_new {
            last_new = Instant::now();
            continue;
        }
        ended.retain(|pid| !is_over(*pid));
        if !is_unsure && (ended.is_empty() || last_new.elapsed() > TO_GO) {
            break;
        }
        std::thread::sleep(PAUSE);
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

/// Whether one that was killed is gone.
#[cfg(target_os = "macos")]
fn is_over(pid: i32) -> bool {
    // SAFETY: getsid takes a plain value. It knows none that only waits to be waited for.
    unsafe { libc::getsid(pid) < 0 }
}

/// Whether a process was started with this in its environment. None if that cannot be told.
#[cfg(target_os = "macos")]
fn has(pid: i32, marker: &str) -> Option<bool> {
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: the first call only asks for the size, and the second writes at most that.
    let data = unsafe {
        let none = std::ptr::null_mut();
        if libc::sysctl(name.as_mut_ptr(), 3, none, &mut size, none, 0) != 0 {
            return None;
        }
        let mut data = vec![0u8; size];
        if libc::sysctl(name.as_mut_ptr(), 3, data.as_mut_ptr().cast(), &mut size, none, 0) != 0 {
            return None;
        }
        data.truncate(size);
        data
    };
    Some(data.split(|byte| *byte == 0).any(|text| text == marker.as_bytes()))
}

#[cfg(target_os = "linux")]
fn all() -> Vec<i32> {
    let names = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    names.filter_map(|entry| entry.file_name().to_str()?.parse().ok()).collect()
}

#[cfg(target_os = "linux")]
fn is_over(pid: i32) -> bool {
    // The state is the first after the name, which ends with the last bracket.
    let stat = std::fs::read(format!("/proc/{pid}/stat")).unwrap_or_default();
    let state = stat.iter().rposition(|byte| *byte == b')').and_then(|at| stat.get(at + 2));
    state.is_none_or(|state| b"ZX".contains(state))
}

/// What a process can hide here ends with the namespace that it is in, so nothing is unsure.
#[cfg(target_os = "linux")]
fn has(pid: i32, marker: &str) -> Option<bool> {
    let data = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
    Some(data.split(|byte| *byte == 0).any(|text| text == marker.as_bytes()))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// One process at a time, which starts the next and ends, for each number of them that it
    /// gets away with before it is looked at in time.
    #[test]
    fn what_starts_itself_anew_is_found_however_often_it_gets_away() {
        for escapes in 0..50 {
            let (now, alive, lists) = (Cell::new(100), Cell::new(true), Cell::new(0));
            let list = || {
                lists.set(lists.get() + 1);
                [1, 2, 3].into_iter().chain(alive.get().then(|| now.get())).collect()
            };
            let look = |pid: i32| {
                if pid < 100 {
                    return Look::Other;
                }
                if pid < 100 + escapes {
                    now.set(pid + 1); // it was gone already
                    return Look::Other;
                }
                alive.set(false);
                Look::Ended
            };
            hunt(list, look, |_| true, Duration::from_secs(60));
            assert!(!alive.get(), "{escapes}");
            assert_eq!(lists.get(), escapes + 2);
        }
    }

    /// For as often as it cannot be told, which is not without end for another user's.
    #[test]
    fn what_is_unsure_is_looked_at_again_a_few_times() {
        for unsure in 0..8 {
            let looks = Cell::new(0);
            let look = |_| {
                looks.set(looks.get() + 1);
                if looks.get() > unsure { Look::Ended } else { Look::Unsure }
            };
            hunt(|| vec![7], look, |_| true, Duration::from_secs(60));
            assert_eq!(looks.get(), (unsure + 1).min(5));
        }
    }

    #[test]
    fn a_sandbox_without_end_does_not_hold_up_fsb() {
        let next = Cell::new(0);
        let list = || vec![next.replace(next.get() + 1)];
        let start = Instant::now();
        hunt(list, |_| Look::Ended, |_| false, Duration::from_millis(50));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
