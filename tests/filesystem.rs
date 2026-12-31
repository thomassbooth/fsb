//! What can be read and written.
mod common;

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use common::{Repo, text};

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
        format!(
            "{{ ls -A '{home}' | grep -vxE '\\.(cache|cargo|rustup|nvm|local|nix-profile|fsb)'; \
             ls -A '{home}/.fsb' | grep -vx projects; ls -A '{home}/.fsb/projects' | sed 1d; \
             ls -A '{home}'/.fsb/projects/* | grep -vx home; }} | grep ."
        )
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

#[cfg(target_os = "macos")]
#[test]
fn developer_tools_work_quietly() {
    let out = Repo::new("tools").sh(
        "cd \"$TMPDIR\"; printf '#include <stdio.h>\\nint main(){puts(\"compiled\");}' > a.c; clang a.c -o a && ./a; git --version",
    );
    assert!(text(&out).contains("compiled") && !text(&out).contains("xcrun"), "{}", text(&out));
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
fn settings_of_this_machine_are_out_of_reach() {
    assert!(PathBuf::from("/etc/ssh").exists(), "there is nothing to try");
    let out = Repo::new("etc").sh_with(
        &[],
        "ls /etc/ssh/ && echo BAD; ls /private/etc/ssh/ && echo BAD; cat /etc/fstab /etc/pam.d/* && echo BAD; \
         id -un && head -c 1 /etc/passwd && echo done",
    );
    assert!(text(&out).contains("done") && !text(&out).contains("BAD"), "{}", text(&out));
}
