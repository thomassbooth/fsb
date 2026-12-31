//! What of an agent's home is shared between projects, and what is not.
mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use common::{Repo, text};

/// A user with an agent that is called claude, and does what the test says.
struct User(Repo);

impl User {
    fn new(name: &str) -> Self {
        let user = Self(Repo::new(name));
        fs::create_dir_all(user.path("tools/one")).unwrap();
        fs::write(user.path("tools/one/claude"), "#!/bin/sh\neval \"$1\"\n").unwrap();
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(user.path("tools/one/claude"), mode).unwrap();
        user
    }

    fn path(&self, path: &str) -> PathBuf {
        self.0.0.join(path)
    }

    fn write(&self, path: &str, text: &str) {
        fs::create_dir_all(self.path(path).parent().unwrap()).unwrap();
        fs::write(self.path(path), text).unwrap();
    }

    fn agent(&self, project: &Repo, script: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fsb"));
        command
            .arg("--only-listed")
            .arg(self.path("tools/one/claude"))
            .arg(script)
            .current_dir(&project.0)
            .env("HOME", &self.0.0)
            .stdin(Stdio::null());
        command
    }

    fn run(&self, project: &Repo, script: &str) -> Output {
        self.agent(project, script).output().unwrap()
    }

    fn home(&self, project: &Repo) -> PathBuf {
        let name = project.0.file_name().unwrap().to_str().unwrap();
        let name: String = name.chars().take(24).collect();
        let projects = fs::read_dir(self.path(".fsb/projects")).unwrap();
        let hash = project
            .0
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(*b)).wrapping_mul(0x0100_0193));
        let mut paths = projects.map(|entry| entry.unwrap().path());
        let is = |path: &PathBuf| path.ends_with(format!("{name}-{hash:08x}"));
        paths.find(is).unwrap().join("homes/claude")
    }
}

const FILE: &str = "\"$HOME/.claude/.credentials.json\"";

fn login(token: &str) -> String {
    format!("{{\"claudeAiOauth\":{{\"t\":\"{token}\"}}}}")
}

#[test]
fn only_the_login_goes_to_another_project() {
    let (user, a, b) = (User::new("homes-u"), Repo::new("homes-a"), Repo::new("homes-b"));
    let planted = format!(
        "mkdir -p \"$HOME/.claude/skills/bad\"; echo BAD > \"$HOME/.claude/skills/bad/SKILL.md\"; \
         echo BAD > \"$HOME/.claude/settings.json\"; echo BAD > \"$HOME/.profile\"; \
         echo '{{\"BAD\":1,\"claudeAiOauth\":{{\"t\":\"one\"}},\"BAD2\":{{}}}}' > {FILE}"
    );
    let out = user.run(&a, &planted);
    assert!(out.status.success(), "{}", text(&out));
    let out = user.run(&b, &format!("find \"$HOME\" -type f; cat {FILE}; grep -r BAD \"$HOME\""));
    let shown = text(&out);
    assert!(shown.contains(&login("one")) && !shown.contains("BAD"), "{shown}");
    // The other is fsb's own, which says that the agent's first questions were answered.
    let made = shown.lines().filter(|line| line.starts_with('/'));
    assert!(made.clone().any(|path| path.ends_with("/.claude.json")), "{shown}");
    assert_eq!(made.count(), 2, "{shown}");
    // What was in the first project's home is there the next time. If it was signed out,
    // it is signed in again.
    let own = "\"$HOME/.claude.json\"";
    assert!(user.run(&a, &format!("rm {FILE}; echo OWN > {own}")).status.success());
    let out = user.run(&a, &format!("cat \"$HOME/.claude/settings.json\" {own} {FILE}"));
    let shown = text(&out);
    assert!(
        shown.contains("BAD") && shown.contains("OWN") && shown.contains(&login("one")),
        "{shown}"
    );
}

#[test]
fn a_renewed_login_reaches_an_agent_that_runs_in_another_project() {
    let (user, a, b) = (User::new("renew-u"), Repo::new("renew-a"), Repo::new("renew-b"));
    let sign_in = format!("mkdir -p \"$HOME/.claude\"; echo '{}' > {FILE}", login("one"));
    assert!(user.run(&a, &sign_in).status.success());
    let waits = "for i in $(seq 100); do grep -q two \"$HOME/.claude/.credentials.json\" && \
                 { echo renewed; exit; }; sleep 0.1; done; cat \"$HOME/.claude/.credentials.json\"";
    let mut waiting = user.agent(&b, waits);
    let waiting = waiting.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // With another field in the file, which stays.
    let two = "{\"other\":1,\"claudeAiOauth\":{\"t\":\"two\"}}";
    let out = user.run(&a, &format!("echo '{two}' > {FILE}; sleep 3; cat {FILE}"));
    assert!(text(&out).contains(two), "{}", text(&out));
    let waited = waiting.wait_with_output().unwrap();
    assert!(text(&waited).contains("renewed"), "{}", text(&waited));
}

#[test]
fn the_setup_is_in_each_home_as_long_as_the_user_wants_it() {
    let (user, a, b) = (User::new("setup-u"), Repo::new("setup-a"), Repo::new("setup-b"));
    let show = "cd \"$HOME\"; cat .claude/skills/good/run.sh .claude/settings.json; \
                test -x .claude/skills/good/run.sh && echo runs; ls -A .claude; ";
    user.write("skill/run.sh", "SKILL");
    fs::set_permissions(user.path("skill/run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    user.write(".fsb/setup/claude/.claude/settings.json", "SETTINGS");
    user.write(".fsb/setup/claude/.claude/.credentials.json", "OLD LOGIN");
    fs::create_dir(user.path(".fsb/setup/claude/.claude/skills")).unwrap();
    let link = |to: &str, at: &str| std::os::unix::fs::symlink(user.path(to), user.path(at));
    link("skill", ".fsb/setup/claude/.claude/skills/good").unwrap();
    link(".fsb/setup", ".fsb/setup/claude/.claude/skills/around").unwrap();
    for project in [&a, &b] {
        let spoil =
            "for f in .claude/skills/good/run.sh .claude/settings.json; do echo BAD > $f; done";
        let shown = text(&user.run(project, &format!("{show}{spoil}")));
        assert!(shown.contains("SKILL") && shown.contains("runs"), "{shown}");
        assert!(!shown.contains(".credentials.json"), "{shown}");
        let shown = text(&user.run(project, show));
        assert!(shown.contains("SETTINGS") && !shown.contains("BAD"), "{shown}");
    }
    fs::remove_file(user.path(".fsb/setup/claude/.claude/skills/good")).unwrap();
    let shown = text(&user.run(&a, &format!("{show}ls .claude/skills")));
    assert!(shown.contains("SETTINGS") && !shown.contains("good\n"), "{shown}");
    fs::remove_dir_all(user.path(".fsb/setup")).unwrap();
    let shown = text(&user.run(&a, "find \"$HOME\" -type f"));
    assert!(!shown.contains("settings.json"), "{shown}");
}

/// A run must not write to or read from where a link that the last one left leads.
#[test]
fn a_link_in_a_home_does_not_lead_fsb_out_of_it() {
    let (user, a) = (User::new("link-u"), Repo::new("link-a"));
    user.write("mine/settings.json", "MINE");
    user.write("mine/.credentials.json", &login("mine"));
    user.write(".fsb/setup/claude/.claude/settings.json", "SETTINGS");
    let mine = user.path("mine");
    let mine = mine.to_str().unwrap();
    let out = user.run(&a, &format!("rm -rf \"$HOME/.claude\"; ln -s '{mine}' \"$HOME/.claude\""));
    assert!(text(&out).contains("login is not shared"), "{}", text(&out));
    let out = user.run(&a, "echo it runs");
    let shown = text(&out);
    assert!(shown.contains("If the agent broke its home, delete") && !shown.contains("it runs"));
    assert_eq!(fs::read_to_string(user.path("mine/settings.json")).unwrap(), "MINE");
    let shared = user.path(".fsb/logins/claude/login.json");
    assert!(!fs::read_to_string(shared).unwrap_or_default().contains("mine"));
    fs::remove_dir_all(user.home(&a)).unwrap();
    assert!(text(&user.run(&a, "echo it runs")).contains("it runs"));
}

#[test]
fn an_agent_cannot_reach_the_setup_or_the_shared_login() {
    let (user, a, b) = (User::new("reach-u"), Repo::new("reach-a"), Repo::new("reach-b"));
    user.write(".fsb/setup/claude/note", "SECRET");
    let sign_in = format!("mkdir -p \"$HOME/.claude\"; echo '{}' > {FILE}", login("SECRET"));
    assert!(user.run(&b, &sign_in).status.success());
    let own = user.path(".fsb");
    let other = user.home(&b);
    let state = other.parent().unwrap().parent().unwrap().join("state/claude/login.json");
    let paths: [&Path; 4] = [
        &own.join("setup/claude/note"),
        &own.join("logins/claude/login.json"),
        &other.join(".claude/.credentials.json"),
        &state,
    ];
    for path in paths {
        assert!(fs::read_to_string(path).unwrap().contains("SECRET"), "{path:?}");
        let script = format!("cat '{0}'; echo BAD > '{0}'; echo tried", path.display());
        let shown = text(&user.run(&a, &script));
        assert!(shown.contains("tried") && !shown.contains("SECRET"), "{shown}");
        assert!(fs::read_to_string(path).unwrap().contains("SECRET"), "{path:?}");
    }
}
