//! Several commands in one run.
mod common;
#[path = "common/window.rs"]
mod window;

use std::fs;
use std::io::{BufRead, BufReader, Lines, Read, Write};
use std::os::unix::net::UnixListener;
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
    drop(first.input.take());
    // Both have said what they want, and wait.
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!((late.try_wait().unwrap(), first.fsb.try_wait().unwrap()), (None, None));
    signal("-CONT", &keeper);
    let mut why = String::new();
    late.stderr.take().unwrap().read_to_string(&mut why).unwrap();
    assert_eq!(late.wait().unwrap().code(), Some(125), "{why}");
    assert!(why.contains("the run ended before"), "{why}");
    first.fsb.wait().unwrap();
    assert!(!repo.0.join("ran").exists());
    all_is_over(&repo);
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
            let inside = || processes().into_iter().find(|(_, _, a)| a.starts_with("/fsb-inside"));
            soon("the part inside is stopped", || {
                let (pid, _, _) = inside().unwrap();
                fs::read_to_string(format!("/proc/{pid}/stat")).unwrap().contains(") T ")
            });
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

/// A socket where a run has its own is one that anyone can have put there.
#[test]
fn a_folder_that_others_can_open_is_not_used() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new("open-runs");
    let runs = repo.home().join(".fsb/runs");
    fs::create_dir_all(runs.join("one")).unwrap();
    fs::set_permissions(&runs, fs::Permissions::from_mode(0o755)).unwrap();
    let _listener = UnixListener::bind(runs.join("one/socket")).ok();
    let out = repo.sh_with(&["--name", "one"], "echo RAN");
    assert!(!text(&out).contains("RAN") && text(&out).contains("chmod 700"), "{}", text(&out));
}
