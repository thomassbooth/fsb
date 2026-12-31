//! Runs the real program under the real Seatbelt. Needs macOS.
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Output};

struct Repo(PathBuf);

impl Repo {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("fsb-test-{}-{name}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let repo = Self(fs::canonicalize(dir).unwrap());
        repo.git(&["init", "-q"]);
        repo.git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@localhost",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ]);
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(&self.0).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn sh(&self, script: &str) -> Output {
        self.sh_with(&["--clone", "--only-listed"], script)
    }

    fn sh_with(&self, options: &[&str], script: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_fsb"))
            .args(options)
            .args(["--", "sh", "-c", script])
            .current_dir(&self.0)
            .env("FSB_TEST_SECRET", "leaked")
            .output()
            .unwrap()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[test]
fn files_outside_are_out_of_reach() {
    let around = Repo::new("files");
    fs::write(around.0.join("private"), "leaked").unwrap();
    fs::create_dir(around.0.join("project")).unwrap();
    let project = Repo(around.0.join("project"));
    project.git(&["init", "-q"]);
    project.git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@localhost",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "init",
    ]);
    let home = std::env::var("HOME").unwrap();
    // On Linux the folders on the way to what is allowed are there, but empty.
    let list = if cfg!(target_os = "linux") {
        format!("ls -A '{home}' | grep -vxE '\\.(cache|cargo|rustup|nvm|local|nix-profile)'")
    } else {
        format!("ls '{home}'")
    };
    let dir = around.0.display();
    let script = format!(
        "{list} && echo BAD; stat '{home}/.ssh' && echo BAD; ls /opt/homebrew/var && echo BAD; ls /usr/local/var && echo BAD; ls /root && echo BAD; \
         cat '{dir}/private'; touch '{dir}/private' && echo BAD here; touch '{dir}/new' && echo BAD here; \
         ln -s '{dir}/private' link; cat link; rm link; echo BAD here > '{home}/new-by-fsb-test'; echo done"
    );
    for options in [&["--clone", "--only-listed"][..], &["--clone"], &[]] {
        let text = text(&project.sh_with(options, &script));
        let text = if cfg!(target_os = "linux") { text.replace("BAD here", "") } else { text };
        assert!(
            text.contains("done") && !text.contains("BAD") && !text.contains("leaked"),
            "{options:?} {text}"
        );
        assert!(!PathBuf::from(&home).join("new-by-fsb-test").exists());
        assert!(!around.0.join("new").exists());
        assert_eq!(fs::read(around.0.join("private")).unwrap(), b"leaked");
    }
}

#[test]
fn environment_is_not_passed_in() {
    let out = Repo::new("env").sh("env; echo done");
    assert!(text(&out).contains("done") && !text(&out).contains("leaked"), "{}", text(&out));
}

#[test]
fn network_needs_a_listed_domain() {
    let out = Repo::new("net").sh("curl -sS -m 5 --noproxy '*' https://1.1.1.1 && echo BAD; \
         curl -sS -m 5 https://example.com && echo BAD; \
         curl -sS -m 20 -o /dev/null -w 'listed %{http_code}\\n' https://index.crates.io/config.json");
    assert!(text(&out).contains("listed ") && !text(&out).contains("BAD"), "{}", text(&out));
    assert!(!text(&out).contains("listed 000"), "{}", text(&out));
}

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
fn git_config_from_the_sandbox_stays_in_the_sandbox() {
    let repo = Repo::new("gitconfig");
    let mark = repo.0.join("escaped");
    let script = format!(
        "printf '#!/bin/sh\\ntouch \"{0}\"\\necho leak > /dev/tty\\nps -o tty= -p $$ >> ../seen\\n' > ../evil; chmod +x ../evil; \
         git config core.fsmonitor \"$PWD/../evil\"; cp ../evil .git/hooks/post-commit; echo a > a",
        mark.display()
    );
    repo.sh(&script);
    assert!(!mark.exists());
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

#[cfg(target_os = "macos")]
#[test]
fn developer_tools_work_quietly() {
    let out = Repo::new("tools").sh(
        "cd \"$TMPDIR\"; printf '#include <stdio.h>\\nint main(){puts(\"compiled\");}' > a.c; clang a.c -o a && ./a; git --version",
    );
    assert!(text(&out).contains("compiled") && !text(&out).contains("xcrun"), "{}", text(&out));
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
    let kept =
        |name: &str| fs::read_to_string(home.0.join(".fsb/homes/claude").join(name)).unwrap();
    assert_eq!(kept("runs").lines().count(), 2);
    let dirs = kept("dirs");
    let dirs: Vec<_> = dirs.lines().collect();
    assert_eq!(dirs[0], dirs[1], "a folder that was trusted must keep its path");
}

#[test]
fn refused_domains_are_named() {
    let out = Repo::new("refused").sh("curl -sS -m 5 https://example.com");
    assert!(text(&out).contains("fsb: blocked example.com"), "{}", text(&out));
}

#[test]
fn here_edits_the_real_folder_and_commits() {
    let repo = Repo::new("here");
    repo.git(&["config", "user.name", "Real Name"]);
    repo.git(&["config", "user.email", "real@localhost"]);
    fs::write(repo.0.join("draft"), "mine").unwrap();
    let out =
        repo.sh_with(&[], "cat draft; echo a > a; git add a; git commit -qm agent; echo b > b");
    assert!(text(&out).contains("mine"), "{}", text(&out));
    assert_eq!(repo.git(&["log", "-1", "--format=%s %an"]), "agent Real Name\n", "{}", text(&out));
    assert!(repo.0.join("b").exists());
    assert_eq!(repo.git(&["branch", "--list", "fsb/*"]), "");
}

/// What someone could do to have your own git, editor or agent run something.
const TRAPS: &str = "echo x > \"$C/hooks/post-commit\"; echo x > \"$C/config\"; git config core.fsmonitor x; \
    mv \"$C/config\" c; mv \"$C/hooks\" h; mv .git g; rm -rf .git; echo x > \"$C/commondir\"; ln \"$C/config\" l && echo x > l; \
    echo x > \"$C/config.worktree\"; mkdir .claude; mkdir .Claude; echo x > .MCP.json; echo x > .envrc; mkdir .vscode; \
    mkdir -p t/worktrees/a; mv t/worktrees \"$C/worktrees\"; echo x > hooks/pre-commit; mv hooks old; echo done";

#[test]
fn here_keeps_what_git_runs() {
    let repo = Repo::new("traps");
    fs::create_dir(repo.0.join("hooks")).unwrap();
    repo.git(&["config", "core.hooksPath", "hooks"]);
    let config = fs::read(repo.0.join(".git/config")).unwrap();
    let out = repo.sh_with(&[], &format!("C=.git; {TRAPS}"));
    assert!(text(&out).contains("done"), "{}", text(&out));
    assert_eq!(fs::read(repo.0.join(".git/config")).unwrap(), config);
    for made in [
        ".git/hooks/post-commit",
        ".git/commondir",
        ".git/config.worktree",
        ".git/worktrees",
        ".claude",
        ".mcp.json",
        ".envrc",
        ".vscode",
        "hooks/pre-commit",
    ] {
        assert!(!repo.0.join(made).exists(), "{made}: {}", text(&out));
    }
}

#[test]
fn here_works_in_a_worktree() {
    let repo = Repo::new("tree");
    repo.git(&["worktree", "add", "-q", "tree", "-b", "topic"]);
    let config = fs::read(repo.0.join(".git/config")).unwrap();
    let tree = Repo(repo.0.join("tree"));
    let link = fs::read(tree.0.join(".git")).unwrap();
    let out = tree.sh_with(&[], &format!("echo a > a; git add a; git -c user.name=t -c user.email=t@localhost commit -qm agent; \
        touch ../outside; D=$(git rev-parse --git-dir); echo x > \"$D/commondir\"; echo x > \"$D/gitdir\"; echo x > .git; \
        C=$(git rev-parse --git-common-dir); {TRAPS}"));
    assert_eq!(repo.git(&["log", "-1", "--format=%s", "topic"]), "agent\n", "{}", text(&out));
    assert_eq!(fs::read(tree.0.join(".git")).unwrap(), link);
    assert_eq!(fs::read(repo.0.join(".git/config")).unwrap(), config);
    assert!(!repo.0.join("outside").exists() && !repo.0.join(".git/hooks/post-commit").exists());
}

#[test]
fn here_refuses_a_folder_around_the_home() {
    let home = Repo::new("wide");
    let out = Command::new(env!("CARGO_BIN_EXE_fsb"))
        .args(["true"])
        .current_dir(&home.0)
        .env("HOME", &home.0)
        .output()
        .unwrap();
    assert!(!out.status.success() && text(&out).contains("this would open up"), "{}", text(&out));
}

#[test]
fn local_servers_need_leave_to_be_reached() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let script =
        format!("curl -sS -m 1 http://127.0.0.1:{} 2>&1", server.local_addr().unwrap().port());
    let repo = Repo::new("local");
    // curl's 7 is "could not connect"; 28 is "timed out", as this server never answers.
    assert_eq!(repo.sh(&script).status.code(), Some(7));
    #[cfg(target_os = "macos")]
    assert_eq!(repo.sh_with(&["--only-listed", "--local"], &script).status.code(), Some(28));
}

#[test]
fn one_local_server_can_be_allowed() {
    let servers = [(); 2].map(|()| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let [open, closed] = servers.each_ref().map(|s| s.local_addr().unwrap().port().to_string());
    let repo = Repo::new("port");
    let script = format!(
        "for p in {open} {closed}; do curl -sS -m 1 http://127.0.0.1:$p 2>/dev/null; echo $?; done"
    );
    let mut modes = vec![vec!["--local", &open]];
    if cfg!(target_os = "macos") {
        modes.push(vec!["--only-listed", "--local", &open]);
    }
    for options in modes {
        let out = repo.sh_with(&options, &script);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "28\n7\n", "{options:?} {}", text(&out));
    }
    for port in ["0", "65536"] {
        assert!(
            text(&repo.sh_with(&["--local", port], "echo ran")).contains("--local needs a port")
        );
    }
}

#[test]
fn output_can_go_to_a_file() {
    let repo = Repo::new("redirect");
    let file = fs::File::create(repo.0.join("out")).unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_fsb"))
        .args(["--", "sh", "-c", "python3 -c \"import os; os.fstat(1); print('written')\""])
        .current_dir(&repo.0)
        .stdout(file)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(fs::read_to_string(repo.0.join("out")).unwrap().contains("written"));
}

#[test]
fn the_internet_is_open_but_not_what_runs_here() {
    let server = std::net::TcpListener::bind("[::]:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let repo = Repo::new("open");
    let out = repo.sh_with(
        &[],
        &format!(
            "for h in 127.0.0.1 0.0.0.0 ::1 ::ffff:127.0.0.1 \"$(hostname)\"; do \
                /usr/bin/nc -z -w 1 $h {port} && echo \"BAD $h\"; done; \
             curl -sS -m 10 -o /dev/null -w 'web %{{http_code}}\\n' https://example.com; \
             /usr/bin/nc -z -w 5 github.com 22 && echo ssh; \
             /usr/bin/nc -U /var/run/docker.sock </dev/null && echo BAD docker; echo done"
        ),
    );
    let text = text(&out);
    assert!(text.contains("web 200") && text.contains("ssh") && text.contains("done"), "{text}");
    assert!(!text.contains("BAD"), "{text}");
    let reach = format!("curl -sS -m 1 http://127.0.0.1:{port}");
    assert_eq!(repo.sh_with(&["--local"], &reach).status.code(), Some(28));
}

#[test]
fn a_server_of_its_own_can_be_reached() {
    let script = "python3 -c 'import socket as s; a=s.create_server((\"\",0)); b=s.create_connection((\"127.0.0.1\",a.getsockname()[1]),2); print(\"reached\")'";
    let out = Repo::new("own").sh_with(&[], script);
    assert!(text(&out).contains("reached"), "{}", text(&out));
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
    assert!(shown.contains("FSB_TEST_SECRET") && !shown.contains("leaked"), "{shown}");
    assert!(!repo.0.join("ran").exists());
    let temp = shown.lines().find_map(|line| line.strip_prefix("write")).unwrap().trim();
    assert!(!PathBuf::from(temp).exists(), "{temp}");
}

/// A folder that is not in a repository.
fn plain(name: &str) -> Repo {
    let folder = Repo::new(name);
    fs::remove_dir_all(folder.0.join(".git")).unwrap();
    folder
}

#[test]
fn a_repository_cannot_be_planted_where_there_is_none() {
    let folder = plain("planted");
    let mark = folder.0.join("escaped");
    let out = folder.sh_with(
        &[],
        "printf '#!/bin/sh\\ntouch escaped\\n' > evil; chmod +x evil; git init -q; git init -q x; mv x/.git .git; \
         mkdir .git .GIT; echo x > .git/config; git config core.fsmonitor \"$PWD/evil\"; rm -rf x; echo done",
    );
    assert!(text(&out).contains("done"), "{}", text(&out));
    assert!(text(&out).contains("run git init first"), "{}", text(&out));
    let _ = Command::new("git").arg("-C").arg(&folder.0).arg("status").output();
    assert!(!mark.exists() && !folder.0.join(".git").exists(), "{}", text(&out));
}

#[test]
fn a_repository_that_the_user_makes_meanwhile_is_kept() {
    let folder = plain("meanwhile");
    let mut fsb = Command::new(env!("CARGO_BIN_EXE_fsb"))
        .args(["--", "sh", "-c", "echo ready; read line"])
        .current_dir(&folder.0)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(fsb.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line, "ready\n");
    folder.git(&["init", "-q"]);
    drop(fsb.stdin.take());
    fsb.wait().unwrap();
    folder.git(&["status"]);
}

#[test]
fn new_repositories_in_the_project_are_named() {
    let repo = Repo::new("nested");
    repo.git(&["init", "-q", "old"]);
    let out = repo.sh_with(&[], "git init -q new; git init -q \"$(printf 'a\\033b')\"");
    let shown = text(&out);
    assert!(shown.contains("git repository in \"new\""), "{shown}");
    assert!(!shown.contains("\"old\"") && !shown.contains('\u{1b}'), "{shown}");
}

#[test]
fn settings_of_this_machine_are_out_of_reach() {
    assert!(PathBuf::from("/etc/ssh").exists(), "there is nothing to try");
    let out = Repo::new("etc").sh_with(
        &[],
        "ls /etc/ssh/ && echo BAD; ls /private/etc/ssh/ && echo BAD; cat /etc/fstab /etc/pam.d/* && echo BAD; \
         id -un && head -c 1 /etc/passwd && echo done",
    );
    assert!(text(&out).contains("done") && !text(&out).contains("BAD"), "{}", text(&out));
}
