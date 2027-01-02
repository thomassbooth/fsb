//! A real terminal, as a window of a terminal app has, with someone who types.
#![allow(dead_code, reason = "each file of tests uses some of it")]
use std::ffi::CStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::common::Repo;

pub const LIMIT: Duration = Duration::from_secs(10);

pub struct Window {
    app: File,
    shell: File,
    pub shown: String,
    /// The first program in it.
    first: Option<u32>,
}

impl Window {
    /// Both ends are closed to other programs from the start. `openpty` leaves that for later,
    /// and a program that another test starts meanwhile would keep the window from closing.
    pub fn open() -> Self {
        // There is one place for the name in the whole process.
        static NAME: Mutex<()> = Mutex::new(());
        let open = |path: &str| {
            let mut options = OpenOptions::new();
            options.read(true).write(true).custom_flags(libc::O_NOCTTY).open(path).unwrap()
        };
        let app = open("/dev/ptmx");
        let name = {
            let _alone = NAME.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: an open descriptor, and the name is copied before another is asked for.
            unsafe {
                assert_eq!(libc::grantpt(app.as_raw_fd()), 0);
                assert_eq!(libc::unlockpt(app.as_raw_fd()), 0);
                let name = libc::ptsname(app.as_raw_fd());
                assert!(!name.is_null());
                CStr::from_ptr(name).to_str().unwrap().to_string()
            }
        };
        Self { app, shell: open(&name), shown: String::new(), first: None }
    }

    /// Starts fsb as the first program of this window.
    pub fn start(&mut self, repo: &Repo, args: &[&str]) -> Child {
        let mut fsb = repo.fsb();
        fsb.args(args);
        self.start_first(fsb)
    }

    pub fn start_first(&mut self, mut program: Command) -> Child {
        let stream = || Stdio::from(self.shell.try_clone().unwrap());
        program.env("SHELL", "/bin/sh").stdin(stream()).stdout(stream()).stderr(stream());
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            program.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = program.spawn().unwrap();
        self.first = Some(child.id());
        child
    }

    /// The process that leads the group in front, as a terminal app asks for it.
    pub fn in_front(&self) -> i32 {
        // SAFETY: an open descriptor.
        unsafe { libc::tcgetpgrp(self.app.as_raw_fd()) }
    }

    pub fn resize(&self, rows: u16, columns: u16) {
        let size = libc::winsize { ws_row: rows, ws_col: columns, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: an open descriptor and a filled struct.
        assert_eq!(unsafe { libc::ioctl(self.app.as_raw_fd(), libc::TIOCSWINSZ, &size) }, 0);
    }

    /// Whether what is typed is shown, and acts by line.
    pub fn is_usual(&self) -> bool {
        let mut mode = MaybeUninit::<libc::termios>::uninit();
        // SAFETY: tcgetattr fills the mode when it returns 0.
        let mode = unsafe {
            assert_eq!(libc::tcgetattr(self.app.as_raw_fd(), mode.as_mut_ptr()), 0);
            mode.assume_init()
        };
        mode.c_lflag & libc::ECHO != 0 && mode.c_lflag & libc::ICANON != 0
    }

    pub fn type_in(&mut self, keys: &str) {
        self.app.write_all(keys.as_bytes()).unwrap();
    }

    /// Reads what there is, and waits a little if there is nothing.
    pub fn read(&mut self) {
        let mut ready = libc::pollfd { fd: self.app.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one filled struct, as stated.
        if unsafe { libc::poll(&mut ready, 1, 50) } == 1 {
            let mut buffer = [0; 4096];
            let count = self.app.read(&mut buffer).unwrap_or(0);
            self.shown.push_str(&String::from_utf8_lossy(&buffer[..count]));
        }
    }

    pub fn wait_for(&mut self, text: &str) {
        let start = Instant::now();
        while !self.shown.contains(text) {
            if start.elapsed() > LIMIT {
                let state = self.first.map(state_of).unwrap_or_default();
                panic!("no {text:?} in {:?}\n{state}", self.shown);
            }
            self.read();
        }
    }

    /// Goes on reading, as a terminal app does: on macOS a process cannot end before what it
    /// wrote is read.
    pub fn wait_for_end(&mut self, child: &mut Child) -> ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if start.elapsed() > LIMIT {
                let state = state_of(child.id());
                let _ = child.kill();
                panic!("fsb does not end: {:?}\n{state}", self.shown);
            }
            self.read();
        }
    }
}

/// What a terminal app finds out about the program in front: its arguments and its folder.
pub fn look_at(pid: i32) -> (String, PathBuf) {
    let pid = pid.to_string();
    let run = |program: &str, args: &[&str]| {
        String::from_utf8(Command::new(program).args(args).output().unwrap().stdout).unwrap()
    };
    let folder = if cfg!(target_os = "linux") {
        fs::read_link(format!("/proc/{pid}/cwd")).unwrap()
    } else {
        let shown = run("/usr/sbin/lsof", &["-a", "-p", &pid, "-d", "cwd", "-Fn"]);
        shown.lines().find_map(|line| line.strip_prefix('n')).unwrap().into()
    };
    (run("ps", &["-o", "args=", "-p", &pid]), folder)
}

/// What a program and all that it has started are doing, to go by when a test fails that does
/// not fail again: where each belongs, the signals it has not taken, the size of its terminal,
/// and what its threads wait for.
pub fn state_of(pid: u32) -> String {
    let run = |program: &str, args: &[&str]| match Command::new(program).args(args).output() {
        Ok(out) => String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned(),
        Err(error) => format!("{program}: {error}\n"),
    };
    let columns = "pid,ppid,pgid,tpgid,stat,pending,tty,etime,args";
    let all = run("ps", &["-axww", "-o", columns]);
    let mut lines = all.lines();
    let mut state = format!("--- {pid}:\n{}\n", lines.next().unwrap_or_default());
    let (mut family, mut terminals) = (vec![pid.to_string()], Vec::new());
    let lines: Vec<Vec<&str>> = lines.map(|line| line.split_whitespace().collect()).collect();
    // Parents may come after their children.
    for _ in 0..8 {
        for words in lines.iter().filter(|words| words.len() > 8) {
            if family.iter().any(|one| one == words[1]) && !family.iter().any(|one| one == words[0])
            {
                family.push(words[0].into());
            }
        }
    }
    for words in lines.iter().filter(|words| family.iter().any(|one| one == words[0])) {
        state += &format!("{}\n", words.join(" "));
        if words.len() > 8 && !words[6].starts_with('?') && !terminals.contains(&words[6]) {
            terminals.push(words[6]);
        }
    }
    let option = if cfg!(target_os = "linux") { "-F" } else { "-f" };
    for terminal in terminals {
        let size = run("stty", &[option, &format!("/dev/{terminal}"), "size"]);
        state += &format!("{terminal}: {size}");
        // Whether keys such as Ctrl-C are signals there at all.
        let keys = run("stty", &[option, &format!("/dev/{terminal}"), "-a"]);
        let signals = keys.split_whitespace().find(|word| word.ends_with("isig")).unwrap_or("?");
        state += &format!("{terminal}: {signals}\n");
    }
    // Which signals each holds back, ignores and takes, which ps does not say the same way
    // on every system.
    for one in &family {
        if let Ok(status) = std::fs::read_to_string(format!("/proc/{one}/status")) {
            let of = |name: &str| {
                status.lines().find(|line| line.starts_with(name)).unwrap_or_default().to_string()
            };
            state += &format!(
                "{one}: {} {} {} {}\n",
                of("ShdPnd"),
                of("SigBlk"),
                of("SigIgn"),
                of("SigCgt")
            );
        }
    }
    if cfg!(target_os = "linux") {
        for thread in fs::read_dir(format!("/proc/{pid}/task")).into_iter().flatten().flatten() {
            let read = |name| fs::read_to_string(thread.path().join(name)).unwrap_or_default();
            state += &format!("{:?}: {} {}\n", thread.file_name(), read("wchan"), read("syscall"));
        }
    } else {
        let sample = run("sample", &[&pid.to_string(), "1"]);
        let threads = sample.split("Call graph").nth(1).unwrap_or(&sample);
        state += threads.split("Total number").next().unwrap_or_default();
    }
    state
}
