//! How a run starts, ends and cleans up.
mod common;

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::Command;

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
fn leftover_processes_are_stopped() {
    let repo = Repo::new("leftover");
    let out = repo.sh("sleep 60 >/dev/null 2>&1 & echo pid=$!");
    let output = text(&out);
    let pid = output.lines().find_map(|l| l.strip_prefix("pid=")).expect("a pid");
    let alive = Command::new("kill").args(["-0", pid]).output().unwrap().status.success();
    assert!(!alive);
}

#[test]
fn killing_fsb_stops_the_sandbox() {
    let repo = Repo::new("killed");
    let mut fsb = Command::new(env!("CARGO_BIN_EXE_fsb"))
        .args(["--clone", "--", "sh", "-c", "echo $$; echo \"$HOME\"; exec sleep 60"])
        .current_dir(&repo.0)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(fsb.stdout.take().unwrap()).lines().map(Result::unwrap);
    let (pid, home) = (lines.next().unwrap(), lines.next().unwrap());
    fsb.kill().unwrap();
    fsb.wait().unwrap();
    // The pipe ends once the last process holding it is gone.
    assert_eq!(lines.next(), None);
    let alive = Command::new("kill").args(["-0", &pid]).output().unwrap().status.success();
    fs::remove_dir_all(PathBuf::from(home).parent().unwrap()).unwrap();
    assert!(!alive);
}

#[test]
fn an_agents_home_lasts() {
    use std::os::unix::fs::PermissionsExt;
    let home = Repo::new("lasts");
    fs::create_dir_all(home.0.join("tools/one")).unwrap();
    let agent = home.0.join("tools/one/claude");
    fs::write(&agent, "#!/bin/sh\necho x >> \"$HOME/runs\"; pwd >> \"$HOME/dirs\"\n").unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();
    for _ in 0..2 {
        let out = Command::new(env!("CARGO_BIN_EXE_fsb"))
            .arg("--clone")
            .arg(&agent)
            .current_dir(&home.0)
            .env("HOME", &home.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
    }
    let mut projects = fs::read_dir(home.0.join(".fsb/projects")).unwrap();
    let own = projects.next().unwrap().unwrap().path().join("homes/claude");
    let kept = |name: &str| fs::read_to_string(own.join(name)).unwrap();
    assert_eq!(kept("runs").lines().count(), 2);
    let dirs = kept("dirs");
    let dirs: Vec<_> = dirs.lines().collect();
    assert_eq!(dirs[0], dirs[1], "a folder that was trusted must keep its path");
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
    let limited = shown.lines().any(|line| line.starts_with("limit "));
    assert_eq!(limited, cfg!(target_os = "macos"), "{shown}");
    assert!(shown.contains("FSB_TEST_SECRET") && !shown.contains("leaked"), "{shown}");
    assert!(!repo.0.join("ran").exists());
    let temp = shown.lines().find_map(|line| line.strip_prefix("write")).unwrap().trim();
    assert!(!PathBuf::from(temp).exists(), "{temp}");
}

#[test]
fn a_dry_run_shows_the_folder_of_the_next_run_and_makes_none() {
    let (repo, home) = (Repo::new("next"), Repo::new("next-home"));
    fs::remove_dir_all(home.0.join(".git")).unwrap();
    let fsb = |options: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fsb"));
        command.args(options).args(["--", "sh", "-c", "echo \"$TMPDIR\""]);
        text(&command.current_dir(&repo.0).env("HOME", &home.0).output().unwrap())
    };
    let shown = fsb(&["--dry-run"]);
    assert_eq!(fs::read_dir(&home.0).unwrap().count(), 0, "{shown}");
    let dir = shown.lines().find_map(|line| line.strip_prefix("write")).unwrap().trim();
    let ran = fsb(&[]);
    assert!(ran.lines().any(|line| line == format!("{dir}/tmp")), "{dir} {ran}");
}
