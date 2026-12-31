//! A project's home: what gets into it, and what stays in it.
mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::{Repo, project_folder, text};

/// A user with a home folder of their own, for all that fsb keeps.
struct User(Repo);

impl User {
    fn path(&self, path: &str) -> PathBuf {
        self.0.0.join(path)
    }

    fn write(&self, path: &str, text: &str) {
        fs::create_dir_all(self.path(path).parent().unwrap()).unwrap();
        fs::write(self.path(path), text).unwrap();
    }

    fn run(&self, project: &Repo, script: &str) -> String {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fsb"));
        command.args(["--only-listed", "--", "sh", "-c", script]).current_dir(&project.0);
        text(&command.env("HOME", &self.0.0).stdin(Stdio::null()).output().unwrap())
    }
}

#[test]
fn what_one_project_leaves_in_its_home_stays_in_that_project() {
    let (user, a, b) = (User(Repo::new("own-u")), Repo::new("own-a"), Repo::new("own-b"));
    user.write(".fsb/setup/note", "SETUP");
    let shown =
        user.run(&a, "mkdir -p ~/.x/skills; echo SECRET > ~/.x/skills/a; echo SECRET > ~/.profile");
    assert!(!shown.contains("denied") && !shown.contains("not permitted"), "{shown}");
    let shown = user.run(&b, "find ~ -type f; grep -r SECRET ~; echo looked");
    assert!(shown.contains("looked") && !shown.contains("SECRET"), "{shown}");
    assert_eq!(shown.lines().filter(|line| line.starts_with('/')).count(), 1, "{shown}");
    let shown = user.run(&a, "cat ~/.x/skills/a");
    assert!(shown.contains("SECRET"), "{shown}");

    let own = project_folder(&user.0.0, &a.0);
    for path in [own.join("home/.profile"), user.path(".fsb/setup/note")] {
        let before = fs::read_to_string(&path).unwrap();
        let shown =
            user.run(&b, &format!("cat '{0}'; echo BAD > '{0}'; echo tried", path.display()));
        assert!(shown.contains("tried") && !shown.contains(before.trim()), "{shown}");
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }
    let state = own.join("state/copied");
    let before = fs::read(&state).unwrap();
    user.run(&a, &format!("echo BAD > '{}'", state.display()));
    assert_eq!(fs::read(&state).unwrap(), before);
}

#[test]
fn the_setup_is_in_each_home_as_long_as_the_user_wants_it() {
    let (user, a, b) = (User(Repo::new("setup-u")), Repo::new("setup-a"), Repo::new("setup-b"));
    user.write("skill/run.sh", "SKILL");
    fs::set_permissions(user.path("skill/run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    user.write(".fsb/setup/.x/settings", "SETTINGS");
    fs::create_dir(user.path(".fsb/setup/.x/skills")).unwrap();
    symlink(user.path("skill"), user.path(".fsb/setup/.x/skills/good")).unwrap();
    symlink(user.path(".fsb/setup"), user.path(".fsb/setup/.x/skills/around")).unwrap();
    symlink("nowhere", user.path(".fsb/setup/.x/skills/broken")).unwrap();
    let show =
        "cd ~/.x; cat skills/good/run.sh settings; test -x skills/good/run.sh && echo runs; ";
    for project in [&a, &b] {
        let shown =
            user.run(project, &format!("{show} echo CHOICE > settings; rm skills/good/run.sh"));
        assert!(["SKILL", "SETTINGS", "runs"].iter().all(|t| shown.contains(t)), "{shown}");
    }
    // A choice that was made in the home stays, until the user changes the file. What was
    // removed there comes back.
    let shown = user.run(&a, show);
    assert!(shown.contains("SKILL") && shown.contains("CHOICE"), "{shown}");
    user.write(".fsb/setup/.x/settings", "RENEWED!");
    let shown = user.run(&a, show);
    assert!(shown.contains("RENEWED!") && !shown.contains("CHOICE"), "{shown}");

    fs::remove_file(user.path(".fsb/setup/.x/skills/good")).unwrap();
    let shown = user.run(&a, "echo OWN > ~/.x/own; ls ~/.x/skills; cat ~/.x/settings");
    assert!(shown.contains("RENEWED!") && !shown.contains("good"), "{shown}");
    fs::remove_dir_all(user.path(".fsb/setup")).unwrap();
    let shown = user.run(&a, "cd ~; find . -type f");
    assert!(shown.contains("./.x/own") && !shown.contains("settings"), "{shown}");
}

/// A run must not write to where a link that the last one left leads.
#[test]
fn a_link_in_a_home_does_not_lead_fsb_out_of_it() {
    let (user, a) = (User(Repo::new("link-u")), Repo::new("link-a"));
    user.write("mine/settings", "MINE");
    user.write(".fsb/setup/.x/settings", "SETTINGS");
    let mine = user.path("mine");
    user.run(&a, &format!("rm -rf ~/.x; ln -s '{}' ~/.x", mine.display()));
    let shown = user.run(&a, "echo it runs");
    assert!(shown.contains("broke its home, delete") && !shown.contains("it runs"), "{shown}");
    assert_eq!(fs::read_to_string(mine.join("settings")).unwrap(), "MINE");
    let home = project_folder(&user.0.0, Path::new(&a.0)).join("home");
    fs::remove_dir_all(home).unwrap();
    assert!(user.run(&a, "echo it runs").contains("it runs"));
}
