//! What can be read and written.
mod common;

use std::fs;
use std::path::PathBuf;

use common::{Repo, text};

#[test]
fn files_outside_are_out_of_reach() {
    let around = Repo::new("files");
    let private = around.0.join("private");
    fs::write(&private, "leaked").unwrap();
    let project = Repo::at(&around.0.join("project"));
    let home = project.home();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/id"), "leaked").unwrap();
    let (dir, home_text) = (around.0.display(), home.display());
    // On Linux the folders on the way to what is allowed are there, but empty.
    let list = if cfg!(target_os = "linux") {
        format!(
            "{{ ls -A '{home_text}' | grep -vxE '\\.(cache|fsb)'; \
             ls -A '{home_text}/.fsb' | grep -vx projects; \
             ls -A '{home_text}'/.fsb/projects/* | grep -vx home; }} | grep ."
        )
    } else {
        format!("ls '{home_text}'")
    };
    let script = format!(
        "{list} && echo BAD; cat '{home_text}/.ssh/id'; stat '{home_text}/.ssh' && echo BAD; \
         ls /opt/homebrew/var && echo BAD; ls /usr/local/var && echo BAD; ls /root && echo BAD; \
         cat '{dir}/private'; touch '{dir}/private' && echo BAD here; touch '{dir}/new' && echo BAD here; \
         ln -s '{dir}/private' link; cat link; rm link; echo BAD here > '{home_text}/new'; echo done"
    );
    for options in [&["--clone", "--only-listed"][..], &["--clone"], &[]] {
        let text = text(&project.sh_with(options, &script));
        let text = if cfg!(target_os = "linux") { text.replace("BAD here", "") } else { text };
        assert!(
            text.contains("done") && !text.contains("BAD") && !text.contains("leaked"),
            "{options:?} {text}"
        );
        assert!(!home.join("new").exists() && !around.0.join("new").exists());
        assert_eq!(fs::read(&private).unwrap(), b"leaked");
    }
}

#[test]
fn a_path_can_be_opened_only_to_read() {
    let repo = Repo::new("read");
    let folder = repo.home().join("tool");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("file"), "readable").unwrap();
    fs::write(repo.home().join("beside"), "leaked").unwrap();
    let script =
        "cat \"$1/file\" \"$1/../beside\"; echo x > \"$1/file\"; echo x > \"$1/new\"; echo done";
    let mut fsb = repo.fsb();
    fsb.arg("--read").arg(&folder).args(["--", "sh", "-c", script, "sh"]).arg(&folder);
    let shown = text(&fsb.output().unwrap());
    assert!(shown.contains("readable") && shown.contains("done"), "{shown}");
    assert!(!shown.contains("leaked"), "{shown}");
    assert_eq!(fs::read(folder.join("file")).unwrap(), b"readable");
    assert!(!folder.join("new").exists());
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
    let out = home.fsb().arg("true").env("HOME", &home.0).output().unwrap();
    assert!(!out.status.success() && text(&out).contains("this would open up"), "{}", text(&out));
}

#[test]
fn output_can_go_to_a_file() {
    let repo = Repo::new("redirect");
    let file = fs::File::create(repo.0.join("out")).unwrap();
    let status = repo
        .fsb()
        .args(["--", "sh", "-c", "python3 -c \"import os; os.fstat(1); print('written')\""])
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
