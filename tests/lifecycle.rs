//! How a run starts, ends and cleans up.
mod common;

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use common::{Repo, text};

#[test]
fn work_comes_back_as_a_branch() {
    let repo = Repo::new("branch");
    let out = repo.sh("echo a > a; git add a; git commit -qm agent; echo b > b; exit 3");
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    let branches = repo.git(&["branch", "--format=%(refname:short)", "--list", "fsb/*"]);
    assert_eq!(repo.git(&["ls-tree", "--name-only", branches.trim()]), "a\nb\n");
    assert!(!repo.0.join("a").exists(), "the working tree must not change");
}

#[test]
fn untouched_clone_leaves_no_branch() {
    let repo = Repo::new("clean");
    assert!(repo.sh("true").status.success());
    assert_eq!(repo.git(&["branch", "--list", "fsb/*"]), "");
}

#[test]
fn killing_fsb_stops_the_sandbox() {
    let repo = Repo::new("killed");
    let mut fsb = repo
        .fsb()
        .args(["--clone", "--", "sh", "-c", "echo $$; echo \"$TMPDIR\"; exec sleep 60"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(fsb.stdout.take().unwrap()).lines().map(Result::unwrap);
    let (pid, temp) = (lines.next().unwrap(), lines.next().unwrap());
    fsb.kill().unwrap();
    fsb.wait().unwrap();
    // The pipe ends once the last process holding it is gone.
    assert_eq!(lines.next(), None);
    let alive = Command::new("kill").args(["-0", &pid]).output().unwrap().status.success();
    fs::remove_dir_all(PathBuf::from(temp).parent().unwrap()).unwrap();
    assert!(!alive);
}

/// Tools remember by its path that you trust a folder, and what you did in it.
#[test]
fn a_clone_is_in_the_same_place_each_time() {
    let repo = Repo::new("same");
    let place = || String::from_utf8(repo.sh("pwd").stdout).unwrap();
    let first = place();
    assert!(first.ends_with("/work\n") && first == place(), "{first}");
}

#[test]
fn a_program_in_the_home_folder_can_be_run() {
    let repo = Repo::new("installed");
    let folder = repo.home().join("tools/one");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("part"), "it works").unwrap();
    let tool = folder.join("tool");
    fs::write(&tool, "#!/bin/sh\ncat \"${0%/*}/part\"\n").unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let out = repo.fsb().arg(&tool).output().unwrap();
    assert!(text(&out).contains("it works"), "{}", text(&out));
}

#[test]
fn detached_processes_are_stopped_too() {
    let out = Repo::new("detached").sh_with(
        &[],
        "python3 -c 'import os,time\nif os.fork()==0:\n os.setsid()\n if os.fork()==0:\n  print(\"pid=%d\"%os.getpid(),flush=True); os.close(1); os.close(2); time.sleep(60)\n os._exit(0)\ntime.sleep(0.5)'",
    );
    let output = text(&out);
    let pid = output.lines().find_map(|l| l.strip_prefix("pid=")).expect("a pid");
    std::thread::sleep(std::time::Duration::from_millis(50));
    let alive = Command::new("kill").args(["-0", pid]).output().unwrap().status.success();
    assert!(!alive, "{output}");
}

#[test]
fn a_dry_run_shows_the_policy_and_runs_nothing() {
    let repo = Repo::new("dry");
    let out = repo.sh_with(&["--dry-run", "--env", "FSB_TEST_SECRET"], "touch ran");
    let shown = text(&out);
    assert!(out.status.success(), "{shown}");
    let line = |name: &str, rest: &str| {
        let root = repo.0.display();
        shown.lines().any(|line| line == format!("{name:<9} {root}{rest}"))
    };
    assert!(line("write", "") && line("keep", "/.git/hooks"), "{shown}");
    assert!(line("start", "") && line("project", "") && line("root", ""), "{shown}");
    let limits: Vec<_> = shown.lines().filter(|line| line.starts_with("limit ")).collect();
    let expected = match cfg!(target_os = "macos") {
        true => &["a process that hides", "servers that start"][..],
        false => &["a Unix socket in a folder"],
    };
    assert_eq!(limits.len(), expected.len(), "{shown}");
    assert!(limits.iter().zip(expected).all(|(line, limit)| line.contains(limit)), "{shown}");
    assert!(shown.contains("FSB_TEST_SECRET") && !shown.contains("leaked"), "{shown}");
    assert!(!repo.0.join("ran").exists());
    let temp = shown.lines().find_map(|line| line.strip_prefix("write")).unwrap().trim();
    assert!(!PathBuf::from(temp).exists(), "{temp}");
}

#[test]
fn a_mistake_in_the_users_options_stops_a_run_but_not_help() {
    let repo = Repo::new("mistake");
    fs::create_dir(repo.home().join(".fsb")).unwrap();
    fs::write(repo.home().join(".fsb/options"), "--clone\n--nonsense\n").unwrap();
    let fsb = |options: &[&str]| repo.sh_with(options, "echo STARTED");
    let out = fsb(&[]);
    assert!(!out.status.success() && !text(&out).contains("STARTED"), "{}", text(&out));
    assert!(text(&out).contains("line 2: unknown option --nonsense"), "{}", text(&out));
    let version = format!("fsb {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(text(&fsb(&["--version"])), version);
    assert!(text(&fsb(&["--help"])).starts_with("usage: fsb"));
}

#[test]
fn a_dry_run_shows_the_folder_of_the_next_run_and_makes_none() {
    let repo = Repo::new("next");
    let fsb = |options: &[&str]| text(&repo.sh_with(options, "echo \"$TMPDIR\""));
    let shown = fsb(&["--dry-run"]);
    assert_eq!(fs::read_dir(repo.home()).unwrap().count(), 0, "{shown}");
    let dir = shown.lines().find_map(|line| line.strip_prefix("write")).unwrap().trim();
    let ran = fsb(&[]);
    assert!(ran.lines().any(|line| line == format!("{dir}/tmp")), "{dir} {ran}");
}

#[test]
fn without_a_command_it_opens_the_users_shell() {
    let repo = Repo::new("shell");
    for (shell, expected) in [("/bin/bash", "/bin/bash"), ("/nowhere/sh", "/bin/")] {
        let mut fsb = repo.fsb();
        fsb.env("SHELL", shell);
        fsb.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = fsb.spawn().unwrap();
        let script = "echo \"shell $SHELL\"; echo a > made; exit 7\n";
        child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let shown = text(&out);
        assert_eq!(out.status.code(), Some(7), "{shown}");
        assert!(shown.contains(&format!("shell {expected}")), "{shown}");
        assert!(shown.contains("this terminal can change only"), "{shown}");
        assert!(repo.0.join("made").exists());
    }
}

const LIMIT: Duration = Duration::from_secs(10);

/// A real terminal, as a window of a terminal app has, with someone who types.
struct Window {
    app: File,
    shell: File,
    shown: String,
}

impl Window {
    fn open() -> Self {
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
    fn start(&mut self, repo: &Repo, args: &[&str]) -> Child {
        let mut fsb = repo.fsb();
        fsb.args(args);
        self.start_first(fsb)
    }

    fn start_first(&mut self, mut program: Command) -> Child {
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
    fn in_front(&self) -> i32 {
        // SAFETY: an open descriptor.
        unsafe { libc::tcgetpgrp(self.app.as_raw_fd()) }
    }

    fn resize(&self, rows: u16, columns: u16) {
        let size = libc::winsize { ws_row: rows, ws_col: columns, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: an open descriptor and a filled struct.
        assert_eq!(unsafe { libc::ioctl(self.app.as_raw_fd(), libc::TIOCSWINSZ, &size) }, 0);
    }

    /// Whether what is typed is shown, and acts by line.
    fn is_usual(&self) -> bool {
        let mut mode = MaybeUninit::<libc::termios>::uninit();
        // SAFETY: tcgetattr fills the mode when it returns 0.
        let mode = unsafe {
            assert_eq!(libc::tcgetattr(self.app.as_raw_fd(), mode.as_mut_ptr()), 0);
            mode.assume_init()
        };
        mode.c_lflag & libc::ECHO != 0 && mode.c_lflag & libc::ICANON != 0
    }

    fn type_in(&mut self, keys: &str) {
        self.app.write_all(keys.as_bytes()).unwrap();
    }

    /// Reads what there is, and waits a little if there is nothing.
    fn read(&mut self) {
        let mut ready = libc::pollfd { fd: self.app.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one filled struct, as stated.
        if unsafe { libc::poll(&mut ready, 1, 50) } == 1 {
            let mut buffer = [0; 4096];
            let count = self.app.read(&mut buffer).unwrap_or(0);
            self.shown.push_str(&String::from_utf8_lossy(&buffer[..count]));
        }
    }

    fn wait_for(&mut self, text: &str) {
        let start = Instant::now();
        while !self.shown.contains(text) {
            assert!(start.elapsed() < LIMIT, "no {text:?} in {:?}", self.shown);
            self.read();
        }
    }

    /// Goes on reading, as a terminal app does: on macOS a process cannot end before what it
    /// wrote is read.
    fn wait_for_end(&mut self, child: &mut Child) -> ExitStatus {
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

/// The quotes in what is typed keep it from being taken for what it prints.
#[test]
fn a_terminal_works_as_usual() {
    let repo = Repo::new("terminal");
    let mut window = Window::open();
    window.resize(33, 101);
    assert!(window.is_usual());
    let mut child = window.start(&repo, &[]);
    window.wait_for("To leave it: exit");
    window.type_in("stty size\r");
    window.wait_for("33 101");
    assert!(!window.is_usual(), "each key must go to the sandbox, and be shown by that only");
    window.resize(44, 99);
    window.type_in("until stty size | grep '44 99'; do sleep 0.05; done; echo resi\"zed\"\r");
    window.wait_for("resized");
    window.type_in("echo sta\"rted\"; sleep 60; echo BA\"D\"\r");
    window.wait_for("started");
    window.type_in("\x03");
    window.type_in("echo aft\"er\"; exit 5\r");
    window.wait_for("after");
    let status = window.wait_for_end(&mut child);
    assert_eq!(status.code(), Some(5), "{}", window.shown);
    assert!(!window.shown.contains("BAD"), "{}", window.shown);
    assert!(window.is_usual(), "the terminal was not put back");
}

/// The window closes, or fsb is killed: nothing may go on in the sandbox.
#[test]
fn what_runs_in_a_terminal_ends_with_it() {
    for (name, closes, args) in [
        ("closed", true, &[][..]),
        ("killed-window", false, &[]),
        ("closed-own", true, &["--own-terminal"]),
        ("killed-own", false, &["--own-terminal"]),
    ] {
        let repo = Repo::new(name);
        let mut window = Window::open();
        let mut child = window.start(&repo, args);
        window.wait_for("To leave it: exit");
        if !closes {
            window.type_in("trap '' HUP\r"); // which comes from the terminal, not from fsb
        }
        window.type_in("echo sta\"rted\"; while :; do echo >> beat; sleep 0.02; done\r");
        window.wait_for("started");
        if closes {
            drop(window);
        } else {
            child.kill().unwrap();
            window.wait_for_end(&mut child);
        }
        let (beat, start) = (repo.0.join("beat"), Instant::now());
        let length = || fs::metadata(&beat).map_or(0, |file| file.len());
        let mut ended = false;
        while !ended && start.elapsed() < LIMIT {
            let before = length();
            std::thread::sleep(Duration::from_millis(300));
            ended = length() == before && child.try_wait().unwrap().is_some();
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(ended, "it goes on: {name}");
    }
}

/// Without a shell in between, it is the command itself that the keys go to.
#[test]
fn a_command_decides_what_ctrl_c_does() {
    let repo = Repo::new("keys");
    let script = "trap 'echo caught; exit 7' INT; echo ready; while :; do sleep 0.05; done";
    for options in [&[][..], &["--only-listed"]] {
        let mut window = Window::open();
        let args = [options, &["--", "sh", "-c", script]].concat();
        let mut child = window.start(&repo, &args);
        window.wait_for("ready");
        // Ctrl-Z first: nothing outside could wake it again, so it must not stop.
        window.type_in("\x1a\x03");
        let status = window.wait_for_end(&mut child);
        assert_eq!(status.code(), Some(7), "{options:?} {}", window.shown);
        assert!(window.shown.contains("caught"), "{options:?} {}", window.shown);
    }
}

/// What a terminal app finds out about the program in front: its arguments and its folder.
fn look_at(pid: i32) -> (String, PathBuf) {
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

#[test]
fn a_command_can_have_the_terminal_that_fsb_is_in() {
    let repo = Repo::new("own");
    let script = "trap 'echo caught; stty size; exit 7' INT; stty raw -echo isig; echo ready; \
                  while :; do sleep 0.05; done";
    let mut window = Window::open();
    window.resize(33, 101);
    let mut child = window.start(&repo, &["--own-terminal", "--", "sh", "-c", script]);
    window.wait_for("ready");
    let (program, folder) = look_at(window.in_front());
    assert!(program.contains("trap") && !program.contains("fsb"), "{program}");
    assert_eq!(folder, repo.0);
    window.resize(44, 99);
    // Ctrl-Z first: there is no shell that could wake it again, so it must go on.
    window.type_in("\x1a\x03");
    let status = window.wait_for_end(&mut child);
    assert_eq!(status.code(), Some(7), "{}", window.shown);
    assert!(window.shown.contains("caught"), "{}", window.shown);
    assert!(window.shown.contains("44 99"), "{}", window.shown);
}

/// A shell moves its commands to the front and back, which needs the same of fsb.
#[test]
fn a_shell_works_as_usual_in_the_terminal_that_fsb_is_in() {
    let repo = Repo::new("own-shell");
    let mut window = Window::open();
    let mut child = window.start(&repo, &["--own-terminal"]);
    window.wait_for("$ ");
    let shell = window.in_front();
    window.type_in("echo sta\"rted\"; sleep 60\r");
    window.wait_for("started");
    // Before that, Ctrl-C is for the shell, which goes on to the next command.
    let start = Instant::now();
    while window.in_front() == shell {
        assert!(start.elapsed() < LIMIT, "the shell did not put its command in front");
        std::thread::sleep(Duration::from_millis(5));
    }
    window.type_in("\x03");
    // Without what fsb gave it, this can be found only by its session.
    window.type_in("env -i sh -c 'while :; do echo >> beat; sleep 0.02; done' &\r");
    window.type_in("until [ -s beat ]; do sleep 0.02; done; echo aft\"er\"; exit 5\r");
    window.wait_for("after");
    let status = window.wait_for_end(&mut child);
    assert_eq!(status.code(), Some(5), "{}", window.shown);
    let length = || fs::metadata(repo.0.join("beat")).unwrap().len();
    let before = length();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(length(), before, "what it left running goes on");
}

/// With the terminal of another program, the command could type into that.
#[test]
fn a_terminal_that_another_program_uses_is_not_handed_over() {
    let fsb = env!("CARGO_BIN_EXE_fsb");
    let run = "--own-terminal -- touch ran";
    let away = format!(
        "import os\nif os.fork() == 0:\n os.setsid()\n os.execv(\"{fsb}\", \"fsb {run}\".split())\nos.wait()"
    );
    for (name, script, why) in [
        ("typed", format!("{fsb} {run}; echo code=$?"), "does not lead"),
        ("beside", format!("sleep 60 & exec {fsb} {run}"), "another program runs"),
        ("elsewhere", format!("python3 -c '{away}'"), "does not lead"),
        ("none", format!("exec {fsb} {run} </dev/null 2>&1 >/dev/null | cat"), "in none"),
    ] {
        let repo = Repo::new(&format!("refused-{name}"));
        let mut window = Window::open();
        let mut shell = Command::new("sh");
        shell.args(["-c", &script]).current_dir(&repo.0).env("HOME", repo.home());
        let mut child = window.start_first(shell);
        window.wait_for(why);
        window.wait_for_end(&mut child);
        assert!(!repo.0.join("ran").exists(), "{name}: {}", window.shown);
    }
}
