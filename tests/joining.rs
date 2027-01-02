//! Several commands in one run.
mod common;
#[path = "common/window.rs"]
mod window;

use std::fs;
use std::io::{BufRead, BufReader, Lines, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use common::{Repo, plain, text};
use window::{LIMIT, Window, look_at};

/// An fsb that runs a script, which goes on until something is written to it.
struct Running {
    fsb: Child,
    input: Option<ChildStdin>,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Running {
    /// Returns once the script says that it is ready.
    fn start(repo: &Repo, options: &[&str], script: &str) -> Self {
        let mut running = Self::spawn(repo, options, &format!("{script}\necho ready; read line"));
        assert_eq!(running.line(), "ready", "{options:?}");
        running
    }

    fn spawn(repo: &Repo, options: &[&str], script: &str) -> Self {
        let mut fsb = repo.fsb();
        // So that all that has to do with this test can be found by it.
        let script = format!("{script} # {}", repo.0.display());
        fsb.args(options).args(["--", "sh", "-c", &script]);
        let mut fsb = fsb.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (input, output) = (fsb.stdin.take(), fsb.stdout.take().unwrap());
        Self { fsb, input, lines: BufReader::new(output).lines() }
    }

    fn line(&mut self) -> String {
        self.lines.next().map_or("nothing".into(), Result::unwrap)
    }

    /// Lets the script go on to its end, and returns the exit status.
    fn end(&mut self) -> Option<i32> {
        let _ = self.input.take().unwrap().write_all(b"\n");
        self.fsb.wait().unwrap().code()
    }

    /// The process that keeps the run which this one started.
    fn keeper(&self) -> String {
        let own = self.fsb.id().to_string();
        let child = processes()
            .into_iter()
            .find(|(_, parent, args)| *parent == own && args.contains(env!("CARGO_BIN_EXE_fsb")));
        child.expect("a keeper").0
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.fsb.kill();
        let _ = self.fsb.wait();
    }
}

/// Each process, with the one that started it, and its arguments.
fn processes() -> Vec<(String, String, String)> {
    let out = Command::new("ps").args(["-axww", "-o", "pid=,ppid=,stat=,args="]).output().unwrap();
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    let lines = out.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let (pid, parent, state) = (words.next()?, words.next()?, words.next()?);
        let args = words.collect::<Vec<_>>().join(" ");
        (!state.starts_with('Z')).then(|| (pid.into(), parent.into(), args))
    });
    lines.collect()
}

fn signal(name: &str, pid: &str) {
    assert!(Command::new("kill").args([name, pid]).status().unwrap().success());
}

fn soon(what: &str, is_so: impl Fn() -> bool) {
    let start = Instant::now();
    while !is_so() {
        assert!(start.elapsed() < LIMIT, "not so: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Nothing of any run in this project is left: no command, no keeper, and no name.
fn all_is_over(repo: &Repo) {
    let tag = repo.0.to_str().unwrap();
    let left = || processes().into_iter().filter(|(_, _, args)| args.contains(tag));
    soon("all has ended", || left().count() == 0);
}

fn names(repo: &Repo) -> usize {
    fs::read_dir(repo.home().join(".fsb/runs")).map_or(0, Iterator::count)
}

/// Goes on after the shell that starts it, in a session of its own.
const DETACHED: &str = "python3 -c 'import os,sys,time
if os.fork()==0:
 os.setsid()
 if os.fork()==0:
  os.close(0); os.close(1); os.close(2)
  while True: open(\"beat\",\"a\").write(\".\"); time.sleep(0.02)
 os._exit(0)' \"$PWD\"; until [ -s beat ]; do sleep 0.02; done";

#[test]
fn commands_of_one_run_share_it() {
    let repo = Repo::new("share");
    let server = "echo kept > \"$TMPDIR/file\"; python3 -c 'import socket,os
s=socket.create_server((\"127.0.0.1\",0))
open(os.environ[\"TMPDIR\"]+\"/port\",\"w\").write(str(s.getsockname()[1]))
while True: s.accept()[0].sendall(b\"hello from the first\")' \"$PWD\" &
until [ -s \"$TMPDIR/port\" ]; do sleep 0.02; done; echo \"$TMPDIR\"";
    let mut first = Running::spawn(
        &repo,
        &["--name", "one"],
        &format!("{server}; read line; cat \"$TMPDIR/back\"; exit 3"),
    );
    let temp = first.line();
    let client = "cat \"$TMPDIR/file\"; echo back > \"$TMPDIR/back\"; python3 -c 'import socket,os
s=socket.create_connection((\"127.0.0.1\",int(open(os.environ[\"TMPDIR\"]+\"/port\").read())))
print(s.recv(99).decode())'; exit 7";
    let out = repo.sh_with(&["--join", "one"], client);
    assert_eq!(out.status.code(), Some(7), "{}", text(&out));
    assert!(text(&out).contains("kept\nhello from the first"), "{}", text(&out));
    assert_eq!(first.fsb.try_wait().unwrap(), None, "the run goes on without the second");
    first.input.as_ref().unwrap().write_all(b"\n").unwrap();
    assert_eq!(first.line(), "back");
    assert_eq!(first.fsb.wait().unwrap().code(), Some(3));
    all_is_over(&repo);
    assert!(!PathBuf::from(temp).exists());
}

/// What a run may not do, a command that joins it may not do either.
#[test]
fn a_joined_command_is_as_locked_in_as_the_first() {
    let repo = Repo::new("locked");
    let secret = repo.home().join("secret");
    fs::write(&secret, "SECRET").unwrap();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let mut first = Running::start(&repo, &["--name", "one"], "");
    let runs = repo.home().join(".fsb/runs/one/socket");
    let script = format!(
        "cat {}; echo x >> .git/config && echo CHANGED; echo \"<$FSB_TEST_SECRET>\"
python3 -c 'import socket
for family, place in [(socket.AF_INET, (\"127.0.0.1\", {port})), (socket.AF_UNIX, \"{}\")]:
 try: socket.socket(family).connect(place); print(\"CONNECTED\", place)
 except OSError: print(\"refused\")'",
        secret.display(),
        runs.display()
    );
    let out = repo.sh_with(&["--join", "one"], &script);
    let shown = text(&out);
    assert!(shown.contains("<>\nrefused\nrefused\n"), "{shown}");
    for wrong in ["SECRET", "CHANGED", "CONNECTED"] {
        assert!(!shown.contains(wrong), "{shown}");
    }
    assert!(runs.exists(), "the test tries the wrong socket");
    first.end();
}

/// Through the folder with the sockets, one run could get into that of another project.
#[test]
fn no_run_is_let_at_the_sockets_of_others() {
    let (repo, other) = (Repo::new("sockets"), plain("sockets-other"));
    let _first = Running::start(&repo, &["--name", "one"], "");
    let runs = repo.home().join(".fsb/runs");
    let socket = runs.join("one/socket");
    for (option, path) in [
        ("--read", runs.parent().unwrap().to_path_buf()),
        ("--read", runs.join("one")),
        ("--read", repo.home()),
        ("--socket", socket),
    ] {
        let mut fsb = other.fsb();
        fsb.env("HOME", repo.home()).arg(option).arg(&path).args(["--", "sh", "-c", "echo RAN"]);
        let out = fsb.output().unwrap();
        assert_eq!(out.status.code(), Some(125), "{option} {path:?}: {}", text(&out));
        assert!(!text(&out).contains("RAN"), "{option} {path:?}: {}", text(&out));
    }
}

#[test]
fn a_join_takes_the_run_as_it_is_or_is_refused() {
    let repo = Repo::new("options");
    let elsewhere = plain("options-other");
    let mut first =
        Running::start(&repo, &["--name", "one", "--only-listed", "--env", "FSB_TEST_SECRET"], "");
    let join = |options: &[&str]| repo.sh_with(&[&["--join", "one"], options].concat(), "echo RAN");
    let same = repo.sh_with(
        &["--join", "one", "--env", "FSB_TEST_SECRET", "--only-listed"],
        "echo \"RAN $FSB_TEST_SECRET\"",
    );
    assert!(text(&same).contains("RAN leaked"), "{}", text(&same));
    // A variable that the run lets in has the value of the one that joins.
    let out = repo.sh_with(&["--join", "one"], "echo \"RAN $FSB_TEST_SECRET\"");
    assert!(text(&out).contains("RAN leaked"), "{}", text(&out));
    for options in [
        &["--only-listed"][..],
        &["--only-listed", "--env", "FSB_TEST_SECRET", "--env", "OTHER"],
        &["--read", "/opt"],
        &["--clone"],
    ] {
        let out = join(options);
        assert_eq!(out.status.code(), Some(125), "{options:?} {}", text(&out));
        assert!(text(&out).contains("other options"), "{options:?} {}", text(&out));
        assert!(!text(&out).contains("RAN"), "{options:?} {}", text(&out));
    }
    let refused = |mut fsb: Command, why: &str| {
        let out = fsb.args(["--", "sh", "-c", "echo RAN"]).output().unwrap();
        assert_eq!(out.status.code(), Some(125), "{}", text(&out));
        assert!(text(&out).contains(why) && !text(&out).contains("RAN"), "{}", text(&out));
    };
    let with = |repo: &Repo, home: PathBuf, args: &[&str]| {
        let mut fsb = repo.fsb();
        fsb.env("HOME", home).args(args);
        fsb
    };
    refused(with(&elsewhere, repo.home(), &["--join", "one"]), "another folder");
    refused(with(&repo, repo.home(), &["--name", "one"]), "up already");
    refused(with(&repo, repo.home(), &["--join", "two"]), "no run with the name two");
    let mut narrowed = with(&repo, repo.home(), &["--join", "one"]);
    narrowed.env("FSB_OPTIONS", "--clone");
    refused(narrowed, "other options");
    let tool = repo.home().join("tools/tool");
    fs::create_dir(tool.parent().unwrap()).unwrap();
    fs::copy("/bin/echo", &tool).unwrap();
    refused(with(&repo, repo.home(), &["--join", "one", tool.to_str().unwrap()]), "cannot read");
    assert_eq!(first.end(), Some(0));
    refused(with(&repo, repo.home(), &["--join", "one"]), "no run with the name one");
}

/// Whichever that is. What the others left in the background goes on until then.
#[test]
fn a_run_ends_with_its_last_command() {
    let repo = Repo::new("last");
    let mut first = Running::start(&repo, &["--name", "one"], DETACHED);
    let mut second = Running::start(&repo, &["--join", "one"], "echo $$ > in");
    assert_eq!(first.end(), Some(0));
    assert_eq!(names(&repo), 1);
    let mut third = Running::start(&repo, &["--join", "one"], "cat in > /dev/null");
    assert_eq!(second.end(), Some(0));
    let beat = || fs::metadata(repo.0.join("beat")).unwrap().len();
    let before = beat();
    soon("what the first left goes on", || beat() > before);
    assert_eq!(third.end(), Some(0));
    assert_eq!(names(&repo), 0, "the name is free once the last fsb has ended");
    all_is_over(&repo);
}

#[test]
fn killing_an_fsb_ends_its_command_and_no_other() {
    let repo = Repo::new("kill-one");
    for first_goes in [false, true] {
        let mut first = Running::start(&repo, &["--name", "one"], "");
        let mut second = Running::start(&repo, &["--join", "one"], "");
        let (goes, stays) =
            if first_goes { (&mut first, &mut second) } else { (&mut second, &mut first) };
        goes.fsb.kill().unwrap();
        // The pipe ends once the last process that has it is gone.
        assert_eq!(goes.line(), "nothing");
        assert_eq!(stays.fsb.try_wait().unwrap(), None);
        assert!(text(&repo.sh_with(&["--join", "one"], "echo IN")).contains("IN"));
        assert_eq!(stays.end(), Some(0));
        goes.fsb.wait().unwrap();
        all_is_over(&repo);
    }
}

#[test]
fn nothing_goes_on_if_the_keeper_is_killed() {
    let repo = Repo::new("kill-keeper");
    let mut first = Running::start(&repo, &["--name", "one"], DETACHED);
    let mut second = Running::start(&repo, &["--join", "one"], "trap '' HUP TERM");
    signal("-KILL", &first.keeper());
    for running in [&mut first, &mut second] {
        assert_eq!(running.line(), "nothing");
        assert_eq!(running.fsb.wait().unwrap().code(), Some(137));
    }
    all_is_over(&repo);
    // What it left does not keep the next one from having the name.
    assert_eq!(Running::start(&repo, &["--name", "one"], "").end(), Some(0));
}

/// The keeper is held still, so that it hears of both at once.
#[test]
fn a_join_as_the_run_ends_starts_nothing() {
    let repo = Repo::new("as-it-ends");
    let mut first = Running::start(&repo, &["--name", "one"], "");
    let keeper = first.keeper();
    signal("-STOP", &keeper);
    let mut late = repo.fsb();
    late.args(["--join", "one", "--", "touch", "ran"]).stderr(Stdio::piped());
    let mut late = late.spawn().unwrap();
    soon("the second is connected", || is_connected(late.id()));
    // All that it had is closed once it was waited for, so the keeper has that to hear.
    first.fsb.kill().unwrap();
    first.fsb.wait().unwrap();
    assert_eq!(late.try_wait().unwrap(), None);
    signal("-CONT", &keeper);
    let mut why = String::new();
    late.stderr.take().unwrap().read_to_string(&mut why).unwrap();
    assert_eq!(late.wait().unwrap().code(), Some(125), "{why}");
    assert!(why.contains("the run ended before"), "{why}");
    assert!(!repo.0.join("ran").exists());
    all_is_over(&repo);
}

/// Whether an fsb is connected to a keeper, also if the keeper has not noticed yet. What it has
/// from whoever started the tests does not count.
fn is_connected(pid: u32) -> bool {
    let inherited = connections(std::process::id());
    connections(pid).iter().any(|one| !inherited.contains(one))
}

/// A name for each Unix socket of a process that is connected.
fn connections(pid: u32) -> Vec<String> {
    if cfg!(target_os = "linux") {
        let all = fs::read_to_string("/proc/net/unix").unwrap();
        let words = all.lines().map(|line| line.split_whitespace().collect::<Vec<_>>());
        let connected = words.filter(|words| words.len() > 6 && words[5] == "03");
        let connected: Vec<_> = connected.map(|words| format!("socket:[{}]", words[6])).collect();
        let files = fs::read_dir(format!("/proc/{pid}/fd")).into_iter().flatten().flatten();
        let names =
            files.filter_map(|file| fs::read_link(file.path()).ok()?.to_str().map(Into::into));
        return names.filter(|name| connected.contains(name)).collect();
    }
    let args = ["-a", "-U", "-p", &pid.to_string(), "-Fn"];
    let out = Command::new("/usr/sbin/lsof").args(args).output().unwrap();
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    // It says `->(none)` of one that is not connected yet.
    out.lines().filter(|line| line.starts_with("n->0x")).map(Into::into).collect()
}

/// A command ends in its own way as its window is closed, and then there is something to say.
#[test]
fn what_cannot_be_said_does_not_change_the_exit_status() {
    for options in [&["--clone"][..], &["--clone", "--own-terminal"]] {
        let repo = Repo::new(&format!("unsaid-{}", options.len()));
        let mut window = Window::open();
        let script =
            "trap 'exit 4' HUP; echo work > made; echo ready; while :; do sleep 0.05; done";
        let mut child = window.start(&repo, &[options, &["--", "sh", "-c", script]].concat());
        window.wait_for("ready");
        drop(window);
        assert_eq!(child.wait().unwrap().code(), Some(4), "{options:?}");
        assert!(repo.git(&["branch", "--list"]).contains("fsb/"), "{options:?}");
    }
}

#[test]
fn a_join_can_have_the_terminal_that_its_fsb_is_in() {
    let repo = Repo::new("join-own");
    let mut first = Running::start(&repo, &["--name", "one"], "");
    let script = "trap 'echo caught; exit 7' INT; echo ready; while :; do sleep 0.05; done";
    let mut window = Window::open();
    let args = ["--join", "one", "--own-terminal", "--", "sh", "-c", script];
    let mut child = window.start(&repo, &args);
    window.wait_for("ready");
    let (program, folder) = look_at(window.in_front());
    assert!(program.contains("trap") && !program.contains("fsb"), "{program}");
    assert_eq!(folder, repo.0);
    window.type_in("\x1a\x03");
    assert_eq!(window.wait_for_end(&mut child).code(), Some(7), "{}", window.shown);
    assert!(window.is_usual());
    // And without the option it has one of its own, that fsb copies to this.
    for (close, options) in [(false, &[][..]), (true, &[]), (true, &["--own-terminal"])] {
        let mut window = Window::open();
        let args = [&["--join", "one"], options].concat();
        let mut child = window.start(&repo, &args);
        window.type_in("echo sta\"rted\"\r");
        window.wait_for("started");
        if close {
            drop(window);
            soon("fsb ends with its window", || {
                !processes().iter().any(|(pid, _, _)| *pid == child.id().to_string())
            });
            child.wait().unwrap();
        } else {
            window.type_in("exit 5\r");
            assert_eq!(window.wait_for_end(&mut child).code(), Some(5), "{}", window.shown);
        }
    }
    assert_eq!(first.end(), Some(0));
    all_is_over(&repo);
}

/// Returns once the part of fsb inside this run is stopped, as a command in it is to do.
#[cfg(target_os = "linux")]
fn inside_is_stopped(repo: &Repo) {
    let all = processes();
    let is_inside = |pid: &String| {
        all.iter().any(|(other, _, args)| other == pid && args.starts_with("/fsb-inside"))
    };
    // By what it started: other tests have theirs.
    let tag = repo.0.to_str().unwrap();
    let mut ours = all.iter().filter(|(_, _, args)| args.contains(tag));
    let (_, inside, _) = ours.find(|(_, parent, _)| is_inside(parent)).unwrap();
    soon("the part inside is stopped", || {
        fs::read_to_string(format!("/proc/{inside}/stat")).unwrap().contains(") T ")
    });
}

/// On Linux a part of fsb is inside, among the commands, which can do to it as they like.
#[test]
#[cfg(target_os = "linux")]
fn a_command_that_turns_on_the_part_inside_gains_nothing() {
    for how in ["KILL", "STOP"] {
        let repo = Repo::new(&format!("inside-{how}"));
        let mut first = Running::start(&repo, &["--name", "one"], DETACHED);
        let mut second = Running::spawn(
            &repo,
            &["--join", "one"],
            &format!("echo ready; pkill -{how} -f ^/fsb-inside; sleep 60"),
        );
        assert_eq!(second.line(), "ready");
        if how == "STOP" {
            inside_is_stopped(&repo);
            // It no longer does as it is told, so this is up to the keeper.
            for running in [&mut first, &mut second] {
                running.fsb.kill().unwrap();
            }
        }
        for running in [&mut first, &mut second] {
            assert_eq!(running.line(), "nothing");
            assert_eq!(running.fsb.wait().unwrap().code(), (how == "KILL").then_some(137));
        }
        all_is_over(&repo);
    }
}

/// Writes to a file again and again, for at most 20 s, so that a failed test leaves nothing.
const BEATS: &str = "i=0; while [ $i -lt 400 ]; do echo >> \"$BEAT\"; sleep 0.05; i=$((i+1)); done";

fn length(path: &std::path::Path) -> u64 {
    fs::metadata(path).map_or(0, |file| file.len())
}

/// Nothing writes to the file any more, seen over half a second.
fn is_still(path: &std::path::Path) -> bool {
    let before = length(path);
    std::thread::sleep(Duration::from_millis(500));
    length(path) == before
}

/// It no longer has the variable that the run marks its processes with, so only its session
/// tells whose it is.
#[test]
fn unmarked_commands_end_if_the_keeper_is_killed() {
    let repo = Repo::new("unmarked");
    let beat = repo.0.join("beat");
    let script = format!("BEAT='{}'; {BEATS}", beat.display());
    let script = format!("exec env -i PATH=\"$PATH\" sh -c '{}'", script.replace('\'', "'\\''"));
    let mut first = Running::start(&repo, &["--name", "one"], "");
    let keeper = first.keeper();
    let mut second = Running::spawn(&repo, &["--join", "one"], &script);
    soon("it has begun", || length(&beat) > 0);
    signal("-KILL", &keeper);
    first.fsb.wait().unwrap();
    soon("the command ends without a keeper", || is_still(&beat));
    second.fsb.wait().unwrap();
}

/// An open connection to the keeper would be a way to ask it for more.
#[test]
fn a_command_has_no_file_but_its_streams() {
    let repo = Repo::new("files");
    let look = "exec python3 -c 'import os
for fd in range(3, 1024):
 try: os.fstat(fd); print(\"OPEN\", fd)
 except OSError: pass
print(\"looked\")'";
    let _first = Running::start(&repo, &["--name", "one"], "");
    for options in [&[][..], &["--join", "one"]] {
        let out = repo.sh_with(options, look);
        let shown = text(&out);
        assert!(shown.contains("looked") && !shown.contains("OPEN"), "{options:?} {shown}");
    }
}

/// Git runs in the clone at the end, and does what the config there says: here something that
/// does not end.
#[test]
fn a_clone_whose_git_goes_on_ends_with_its_fsb() {
    for how in ["-KILL", "-INT", "keeper"] {
        let repo = Repo::new(&format!("slow-git{how}"));
        let script = format!(
            "printf '%s\\n' '#!/bin/sh' \"BEAT='$TMPDIR/beat'\" '{BEATS}' > \"$TMPDIR/hook\"; \
             chmod +x \"$TMPDIR/hook\"; git config core.fsmonitor \"$TMPDIR/hook\"; \
             echo work > made; echo \"$TMPDIR\""
        );
        let mut fsb = Running::spawn(&repo, &["--clone", "--name", "one"], &script);
        let temp = PathBuf::from(fsb.line());
        let beat = temp.join("beat");
        soon("git runs the hook", || length(&beat) > 0);
        assert_eq!(names(&repo), 0, "the run has ended");
        match how {
            "keeper" => signal("-KILL", &fsb.keeper()),
            _ => signal(how, &fsb.fsb.id().to_string()),
        }
        fsb.fsb.wait().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(is_still(&beat), "{how}: the hook goes on, and no fsb is there");
        // It could not be brought back, so it stays where it was made.
        let made = temp.with_file_name("work").join("made");
        assert_eq!(fs::read_to_string(made).unwrap(), "work\n", "{how}");
        all_is_over(&repo);
    }
}

/// What the command does with the signal is its own affair, but the window is gone.
#[test]
fn a_command_that_ignores_hangups_ends_with_the_window() {
    let cases = [(false, false), (false, true), (true, false), (true, true)].map(|(joins, own)| {
        std::thread::spawn(move || {
            let repo = Repo::new(&format!("hangup-{joins}-{own}"));
            let beat = repo.0.join("beat");
            let _first = joins.then(|| Running::start(&repo, &["--name", "one"], ""));
            let script = format!("trap '' HUP; BEAT='{}'; {BEATS}", beat.display());
            let mut args = if joins { vec!["--join", "one"] } else { vec![] };
            args.extend(own.then_some("--own-terminal"));
            args.extend(["--", "sh", "-c", &script]);
            let mut window = Window::open();
            let mut child = window.start(&repo, &args);
            soon("it has begun", || length(&beat) > 0);
            drop(window);
            soon("it ends", || is_still(&beat));
            child.wait().unwrap();
        })
    });
    // Each by itself, so that one that fails does not keep the others from being told.
    let wrong = cases.map(|case| case.join().is_err());
    assert_eq!(wrong, [false; 4], "goes on without its window");
}

/// On macOS a process cannot end before what it wrote to its terminal is read.
#[test]
fn a_command_can_still_write_once_its_window_is_closed() {
    let repo = Repo::new("writes-on");
    let mut window = Window::open();
    let script = "trap 'echo one; sleep 0.2; echo two; sleep 0.2; echo three; exit 4' HUP
echo ready; while :; do sleep 0.05; done";
    let mut child = window.start(&repo, &["--", "sh", "-c", script]);
    window.wait_for("ready");
    drop(window);
    assert_eq!(child.wait().unwrap().code(), Some(4), "it did not get to end by itself");
}

/// With `nohup` the user has asked for just that.
#[test]
fn a_command_goes_on_without_its_window_if_hangups_are_ignored_for_fsb() {
    let repo = Repo::new("nohup");
    let beat = repo.0.join("beat");
    let mut window = Window::open();
    let mut shell = Command::new("sh");
    let fsb = env!("CARGO_BIN_EXE_fsb");
    let script = format!("trap '' HUP; exec {fsb} -- sh -c 'BEAT=beat; {}'", BEATS);
    shell.args(["-c", &script]).current_dir(&repo.0).env("HOME", repo.home());
    let mut child = window.start_first(shell);
    soon("it has begun", || length(&beat) > 0);
    drop(window);
    std::thread::sleep(Duration::from_secs(4)); // longer than others get
    assert!(!is_still(&beat));
    child.kill().unwrap();
    child.wait().unwrap();
    all_is_over(&repo);
}

/// Who only connects has not asked for anything, and does not keep the run up.
#[test]
fn a_silent_connection_does_not_hold_the_run() {
    let repo = Repo::new("silent");
    let mut first = Running::start(&repo, &["--name", "one"], "");
    let place = repo.home().join(".fsb/runs/one");
    let connect = "import socket,time
s=socket.socket(socket.AF_UNIX); s.connect(\"socket\"); print(\"in\",flush=True); time.sleep(8)";
    let mut silent = Command::new("python3");
    silent.args(["-c", connect]).current_dir(place).stdout(Stdio::piped());
    let mut silent = silent.spawn().unwrap();
    let mut line = String::new();
    BufReader::new(silent.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line, "in\n");
    assert_eq!(first.end(), Some(0));
    assert_eq!(silent.try_wait().unwrap(), None, "the run ended before it did");
    let _ = silent.kill();
    let _ = silent.wait();
    all_is_over(&repo);
}

/// The part inside shares its user with the commands. Whatever is said in its place, the keeper
/// starts nothing outside. On a system that keeps a command from the part's descriptors, nothing can
/// be said in its place, and the test shows only that.
#[test]
#[cfg(target_os = "linux")]
fn the_keeper_starts_nothing_for_who_is_inside() {
    let repo = Repo::new("word");
    let outside = repo.home().join("started");
    let say = format!(
        "exec python3 -c 'import ctypes,os,struct
libc=ctypes.CDLL(None,use_errno=True)
pid=os.getppid()
pack=lambda fs: b\"\".join(struct.pack(\"<I\",len(f))+f for f in fs)
words=pack([b\"/usr/bin/touch\",b\"{}\"])
got=0
p=libc.syscall(434,pid,0)
for fd in range(3,64):
 mine=libc.syscall(438,p,fd,0)
 if mine<0: continue
 got+=1
 for kind in (8,12,3,4):
  body=pack([b\"{}\",b\"one\",b\"\",b\"/\",b\"\",words,b\"\",b\"\\0\",b\"\",b\"\"]) if kind!=12 else pack([struct.pack(\"<I\",1),b\"/\",words,b\"\"])
  try: os.write(mine,bytes([kind])+struct.pack(\"<I\",len(body))+body)
  except OSError: pass
print(\"said\",got,ctypes.get_errno(),flush=True)'",
        outside.display(),
        env!("CARGO_PKG_VERSION")
    );
    let mut first = Running::spawn(&repo, &["--name", "one"], &say);
    let line = first.line();
    let _ = first.fsb.wait();
    assert!(!outside.exists(), "{line}");
    all_is_over(&repo);
    // Where the system lets a process take descriptors only from its own children, as Ubuntu
    // does (Yama), the part inside cannot be spoken for at all: it says 0 and EPERM, which is 1.
    assert!(
        line.starts_with("said") && (!line.starts_with("said 0") || line == "said 0 1"),
        "not reached: {line}"
    );
}

/// The part inside reads nothing more, and the order is more than a socket holds.
#[test]
#[cfg(target_os = "linux")]
fn a_part_inside_that_does_not_read_holds_nobody_up() {
    let repo = Repo::new("deaf");
    let mut first = Running::spawn(
        &repo,
        &["--name", "one"],
        "echo ready; pkill -STOP -f ^/fsb-inside; sleep 60",
    );
    assert_eq!(first.line(), "ready");
    inside_is_stopped(&repo);
    let mut late = repo.fsb();
    late.args(["--join", "one", "--", "true"]).args(vec!["x".repeat(100_000); 12]);
    let mut late = late.stderr(Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    first.fsb.kill().unwrap();
    soon("the run ends", || names(&repo) == 0);
    let _ = late.kill();
    let _ = late.wait();
    all_is_over(&repo);
}

/// After half an order the part inside understands no other, so nobody may be left in the run.
#[test]
#[cfg(target_os = "linux")]
fn a_run_whose_inside_took_half_an_order_ends() {
    let repo = Repo::new("half");
    let mut first = Running::spawn(
        &repo,
        &["--name", "one"],
        "echo ready; pkill -STOP -f ^/fsb-inside; sleep 60",
    );
    assert_eq!(first.line(), "ready");
    inside_is_stopped(&repo);
    let mut late = repo.fsb();
    late.args(["--join", "one", "--", "true"]).args(vec!["x".repeat(100_000); 12]);
    let status = late.stderr(Stdio::null()).status().unwrap();
    assert_eq!(status.code(), Some(125));
    soon("the run ends, with its first fsb still there", || names(&repo) == 0);
    assert_eq!(first.fsb.wait().unwrap().code(), Some(137));
    all_is_over(&repo);
}
