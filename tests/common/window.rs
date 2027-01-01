//! A real terminal, as a window of a terminal app has, with someone who types.
#![allow(dead_code, reason = "each file of tests uses some of it")]
use std::fs::{self, File};
use std::io::{Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use crate::common::Repo;

pub const LIMIT: Duration = Duration::from_secs(10);

pub struct Window {
    app: File,
    shell: File,
    pub shown: String,
}

impl Window {
    pub fn open() -> Self {
        let (mut app, mut shell) = (-1, -1);
        // SAFETY: the out pointers are valid, and both descriptors are owned from here on.
        let (app, shell) = unsafe {
            let made = libc::openpty(&mut app, &mut shell, null_mut(), null_mut(), null_mut());
            assert_eq!(made, 0);
            // If fsb had the app's end too, it would never see the window close.
            for fd in [app, shell] {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            (File::from_raw_fd(app), File::from_raw_fd(shell))
        };
        Self { app, shell, shown: String::new() }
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
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                Ok(())
            });
        }
        program.spawn().unwrap()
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
            assert!(start.elapsed() < LIMIT, "no {text:?} in {:?}", self.shown);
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
                let _ = child.kill();
                panic!("fsb does not end: {:?}", self.shown);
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
