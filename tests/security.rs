//! Ways to have something run outside the sandbox, or to get secrets into it.
mod common;

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::symlink;
use std::process::Command;

use common::{Repo, plain, project_folder, text};

/// What someone could do to have your own git, editor or agent run something.
const TRAPS: &str = "echo x > \"$C/hooks/post-commit\"; echo x > \"$C/config\"; git config core.fsmonitor x; \
    mv \"$C/config\" c; mv \"$C/hooks\" h; mv .git g; rm -rf .git; echo x > \"$C/commondir\"; ln \"$C/config\" l && echo x > l; \
    echo x > \"$C/config.worktree\"; mkdir .claude; mkdir .Claude; echo x > .MCP.json; echo x > .envrc; mkdir .vscode; \
    mkdir -p t/worktrees/a; mv t/worktrees \"$C/worktrees\"; echo x > hooks/pre-commit; mv hooks old; echo done";

#[test]
fn environment_is_not_passed_in() {
    let out = Repo::new("env").sh("env; echo done");
    assert!(text(&out).contains("done") && !text(&out).contains("leaked"), "{}", text(&out));
}

/// Else one run could write what the next may do.
#[test]
fn does_not_start_where_the_sandbox_could_change_the_users_options() {
    let repo = Repo::new("options");
    let own = repo.home().join(".fsb");
    let link = own.join("options");
    let refused = |folder: &std::path::Path| {
        let mut fsb = repo.fsb();
        let out = fsb.current_dir(folder).args(["--", "echo", "STARTED"]).output().unwrap();
        assert!(!out.status.success() && !text(&out).contains("STARTED"), "{}", text(&out));
        text(&out)
    };
    fs::create_dir(&own).unwrap();
    // There are none yet, so it could make them.
    assert!(refused(&own).contains("with your options has its place in it"));
    fs::write(repo.0.join("mine"), "--only-listed").unwrap();
    std::os::unix::fs::symlink(repo.0.join("mine"), &link).unwrap();
    assert!(refused(&repo.0).contains("with your options has its place in it"));
    fs::remove_file(repo.0.join("mine")).unwrap();
    assert!(refused(&repo.0).contains("could not read ~/.fsb/options"));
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
    let out = repo.sh(&script);
    // The work came back, so git did run on what the sandbox left.
    assert_ne!(repo.git(&["branch", "--list", "fsb/*"]), "", "{}", text(&out));
    assert!(!mark.exists());
}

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
        "old",
    ] {
        assert!(!repo.0.join(made).exists(), "{made}: {}", text(&out));
    }
}

/// A config can name other files, and git outside runs what those say, or the files themselves.
#[test]
fn keeps_what_git_config_leads_to() {
    let repo = Repo::new("includes");
    let mark = repo.0.join("escaped");
    let program = |file: &str, text: &str| {
        fs::write(repo.0.join(file), text).unwrap();
        Command::new("chmod").arg("+x").arg(repo.0.join(file)).status().unwrap();
    };
    program("evil", &format!("#!/bin/sh\ntouch '{}'\n", mark.display()));
    fs::write(
        repo.0.join("trap"),
        format!("[core]\n\tfsmonitor = '{}'\n", repo.0.join("evil").display()),
    )
    .unwrap();
    fs::create_dir_all(repo.0.join("conf/git")).unwrap();
    fs::create_dir(repo.0.join("tools")).unwrap();
    let kept = [
        ("conf/git/shared", "[include]\n\tpath = nested\n"),
        ("conf/git/nested", ""),
        ("conf/other", ""),
        ("conf/mine", ""),
        (".git/local", ""),
        ("tools/filter", "#!/bin/sh\ncat\n"),
        ("tools/hook", "#!/bin/sh\n"),
    ];
    for (file, text) in kept {
        program(file, text);
    }
    symlink("../../tools/hook", repo.0.join(".git/hooks/post-commit")).unwrap();
    // The settings of a user who has them in this project.
    symlink(repo.0.join("conf/mine"), repo.home().join(".gitconfig")).unwrap();
    for path in ["../conf/git/shared", "local", "../missing/too"] {
        repo.git(&["config", "--add", "include.path", path]);
    }
    repo.git(&["config", "includeIf.onbranch:topic.path", "../conf/other"]);
    repo.git(&["config", "filter.f.clean", "sh ./tools/filter %f"]);
    fs::write(repo.0.join(".gitattributes"), "filtered filter=f\n").unwrap();

    // Each file is changed, made anew and replaced, and then each folder on the way to it.
    let script = "mkdir missing; \
         swap() { cat $1 > $2; rm -f $2; ln $1 $2; cp $1 new; mv -f new $2; }; \
         for f in conf/git/shared conf/git/nested conf/other conf/mine .git/local missing/too; do \
           swap trap $f; done; \
         for f in tools/filter tools/hook; do swap evil $f; done; \
         for d in conf/git conf tools; do cp -R $d copy; \
           for f in shared nested other mine git/nested; do cp trap copy/$f; done; \
           for f in filter hook; do cp evil copy/$f; done; \
           mv $d old && mv copy $d; rm -rf copy; done; \
         echo mine > conf/new; echo mine > filtered; git checkout -q -b topic; echo done";
    let out = repo.sh_with(&[], script);
    assert!(text(&out).contains("done"), "{}", text(&out));
    // What no config leads to can be changed, also beside what one does.
    assert!(repo.0.join("conf/new").exists(), "{}", text(&out));
    assert_eq!(repo.git(&["branch", "--show-current"]), "topic\n");
    let _ = fs::remove_file(&mark);
    repo.git(&["add", "filtered"]);
    let author = ["-c", "user.name=t", "-c", "user.email=t@localhost"];
    repo.git(&[&author[..], &["commit", "-qm", "outside"]].concat());
    assert!(!mark.exists(), "git ran it: {}", text(&out));
    for (file, before) in kept {
        assert_eq!(fs::read_to_string(repo.0.join(file)).unwrap(), before, "{file}");
    }
    assert!(!repo.0.join("missing/too").exists(), "{}", text(&out));
}

#[test]
fn here_works_in_a_worktree() {
    let repo = Repo::new("tree");
    repo.git(&["worktree", "add", "-q", "tree", "-b", "topic"]);
    let config = fs::read(repo.0.join(".git/config")).unwrap();
    let tree = Repo(repo.0.join("tree"));
    fs::create_dir(tree.home()).unwrap();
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

/// A folder is a repository without a `.git` too, if what that would hold is in the folder itself.
#[test]
fn a_repository_without_a_git_folder_runs_nothing_at_the_next_start() {
    let folder = plain("bare");
    let mark = folder.home().join("escaped");
    let flat = "mv x/.git/* . && rm -rf x && git config core.worktree \"$PWD\"";
    let out = folder.sh_with(&[], &format!("{} && echo done", lacking_a_tree("x", &mark, flat)));
    assert!(text(&out).contains("done"), "{}", text(&out));
    let next = folder.sh_with(&[], "true");
    assert!(!mark.exists(), "fsb ran it outside: {}", text(&next));
}

#[test]
fn a_repository_without_a_git_folder_opens_no_other_project() {
    let (folder, other) = (plain("bare-here"), Repo::new("bare-other"));
    let diary = other.0.join("diary");
    fs::write(&diary, "mine").unwrap();
    let out = folder.sh_with(
        &[],
        &format!(
            "mkdir objects refs && echo ref: refs/heads/main > HEAD && \
             printf '[core]\\n\\trepositoryformatversion = 0\\n\\tworktree = {}\\n' > config && echo done",
            other.0.display()
        ),
    );
    assert!(text(&out).contains("done"), "{}", text(&out));
    let next = folder.sh_with(&[], &format!("echo stolen > '{}'", diary.display()));
    assert_eq!(fs::read_to_string(&diary).unwrap(), "mine", "{}", text(&next));
}

/// A program that starts fsb may ask about a folder that someone in the sandbox names.
#[test]
fn a_repository_in_the_project_runs_nothing_when_fsb_is_asked_about_it() {
    let repo = Repo::new("asked");
    let mark = repo.home().join("escaped");
    let out = repo.sh_with(&[], &format!("{}; echo done", lacking_a_tree("x", &mark, "true")));
    assert!(text(&out).contains("done"), "{}", text(&out));
    for options in [&["--dry-run"][..], &["--clone", "--", "true"]] {
        let asked = repo.fsb().args(options).current_dir(repo.0.join("x")).output().unwrap();
        assert!(!mark.exists(), "fsb ran it outside: {}", text(&asked));
    }
}

/// Makes a repository with a commit whose tree is gone, a tag of nothing, and a remote to fetch it from with a
/// program of the sandbox's: git runs that as soon as it looks for the tree.
fn lacking_a_tree(at: &str, mark: &std::path::Path, then: &str) -> String {
    format!(
        "printf '#!/bin/sh\\ntouch \"{}\"\\nexit 1\\n' > evil; chmod +x evil; git init -q {at}; \
         echo a > {at}/a; git -C {at} add a; git -C {at} -c user.name=t -c user.email=t@localhost commit -qm a; \
         T=$(git -C {at} rev-parse 'HEAD^{{tree}}' | sed 's|^..|&/|'); rm -f \"{at}/.git/objects/$T\"; \
         echo 1111111111111111111111111111111111111111 > {at}/.git/refs/tags/gone; git -C {at} config core.repositoryformatversion 1; git -C {at} config extensions.partialClone origin; \
         git -C {at} config remote.origin.url \"$PWD\"; git -C {at} config remote.origin.promisor true; \
         git -C {at} config remote.origin.uploadpack \"$PWD/evil\"; git -C {at} config core.bare false; {then}",
        mark.display()
    )
}

/// To see what changed, and to bring the work back, git outside would ask the repositories in
/// this one and run what their config names.
#[test]
fn a_clone_runs_nothing_of_a_repository_that_the_sandbox_made() {
    let repo = Repo::new("clone-within");
    let mark = repo.home().join("escaped");
    let script = format!(
        "printf '#!/bin/sh\\necho $0 $* >> \"{}\"\\nexit 1\\n' > evil; chmod +x evil; E=$PWD/evil; git init -q x; \
         author='-c user.name=t -c user.email=t@localhost'; echo a > x/a; echo 'a filter=f' > x/.gitattributes; \
         git -C x add .; git -C x $author commit -qm a; \
         printf '[submodule \"x\"]\\n\\tpath = x\\n\\turl = ./x\\n' > .gitmodules; \
         git add .gitmodules evil x; git $author commit -qm x; \
         cp evil x/.git/hooks/reference-transaction; cp evil x/.git/hooks/post-checkout; \
         for c in core.fsmonitor filter.f.clean filter.f.smudge remote.origin.uploadpack core.alternateRefsCommand; do \
         git -C x config $c \"$E\"; done; git -C x config remote.origin.url \"$PWD\"; \
         touch -t 202001010000 x/a; echo done",
        mark.display()
    );
    let out = repo.sh_with(&[], &script);
    assert!(text(&out).contains("done"), "{}", text(&out));
    let within = repo.0.join("x");
    // In the project the work names another commit of x, which git would go and fetch.
    let work = "git update-index --cacheinfo 160000,1111111111111111111111111111111111111111,x; \
                git -c user.name=t -c user.email=t@localhost commit -qm moved; echo b > b";
    for folder in [&repo.0, &within] {
        let _ = fs::remove_file(&mark);
        let mut fsb = repo.fsb();
        fsb.args(["--clone", "--", "sh", "-c", work]).current_dir(folder);
        let out = fsb.output().unwrap();
        assert!(!mark.exists(), "{}{}", text(&out), fs::read_to_string(&mark).unwrap());
        assert!(text(&out).contains("changes are on branch"), "{folder:?}: {}", text(&out));
    }
}

/// Since 2.54 git also runs hooks that its config names, whatever its folder of hooks is.
#[test]
fn a_clone_runs_no_hook_that_the_config_of_a_repository_made_there_names() {
    let repo = Repo::new("clone-hook");
    let mark = repo.home().join("escaped");
    let script = format!(
        "git init -q x && git -C x -c user.name=t -c user.email=t@localhost commit -q --allow-empty -m a && \
         for e in reference-transaction post-index-change post-checkout pre-auto-gc update post-update \
         pre-receive post-receive fsmonitor-watchman; do git -C x config --add hook.mine.event $e; done && \
         git -C x config hook.mine.command \"touch '{}'; :\" && echo done",
        mark.display()
    );
    let out = repo.sh_with(&[], &script);
    assert!(text(&out).contains("done"), "{}", text(&out));
    let work = "echo b > b; git add b; git -c user.name=t -c user.email=t@localhost commit -qm b";
    let mut fsb = repo.fsb();
    fsb.args(["--clone", "--", "sh", "-c", work]).current_dir(repo.0.join("x"));
    let out = fsb.output().unwrap();
    assert!(text(&out).contains("changes are on branch"), "{}", text(&out));
    assert!(!mark.exists(), "a hook of the sandbox's ran outside: {}", text(&out));
}

/// The work is written to the user's repository from one that fsb makes, which has to be like it.
#[test]
fn a_clone_brings_work_back_to_each_kind_of_repository() {
    for (number, kind) in
        [&["--object-format=sha256"][..], &["--ref-format=reftable"], &["--shared=group"]]
            .iter()
            .enumerate()
    {
        let repo = plain(&format!("kind-{number}"));
        let init = Command::new("git").arg("init").args(*kind).arg(&repo.0).output().unwrap();
        if !init.status.success() {
            assert!(text(&init).contains("unknown option"), "{}", text(&init));
            continue;
        }
        let author = ["-c", "user.name=t", "-c", "user.email=t@localhost"];
        repo.git(&[&author[..], &["commit", "-q", "--allow-empty", "-m", "a"]].concat());
        repo.git(&["pack-refs", "--all"]);
        repo.git(&["worktree", "add", "-q", "tree", "-b", "topic"]);
        for folder in [repo.0.clone(), repo.0.join("tree")] {
            let mut fsb = repo.fsb();
            fsb.args(["--clone", "--", "sh", "-c", "echo b > b"]).current_dir(folder);
            let out = text(&fsb.output().unwrap());
            let branch = out.split("changes are on branch ").nth(1).expect(&out).trim();
            assert_eq!(repo.git(&["show", &format!("{branch}:b")]), "b\n", "{kind:?}");
            assert_ne!(repo.git(&["reflog", branch]), "", "{kind:?}");
            if kind[0].starts_with("--shared") {
                use std::os::unix::fs::PermissionsExt;
                let made = repo.0.join(".git/refs/heads").join(branch);
                assert_eq!(fs::metadata(made).unwrap().permissions().mode() & 0o060, 0o060);
            }
        }
        repo.git(&["fsck", "--strict"]);
        let state = project_folder(&repo.home(), &repo.0).join("state");
        let left = fs::read_dir(state).unwrap().flatten();
        assert_eq!(left.filter(|e| e.file_name().to_string_lossy().starts_with("git-")).count(), 0);
    }
}

/// A folder names its git folder in several ways, and each can name that of another project.
#[test]
fn a_repository_that_names_the_git_folder_of_another_does_not_open_it() {
    let other = Repo::new("named-other");
    other.git(&["worktree", "add", "-q", "tree", "-b", "topic"]);
    let git = other.0.join(".git");
    let named = git.display();
    for (number, lead) in [
        format!("mkdir x; echo 'gitdir: {named}' > x/.git"),
        format!("mkdir x; echo 'gitdir: {named}/worktrees/tree' > x/.git"),
        format!("mkdir x; ln -s '{named}' x/.git"),
        format!("mkdir x; ln -s '{}/tree/.git' x/.git", other.0.display()),
        format!("git init -q x; echo '{named}' > x/.git/commondir"),
        format!("git init -q x; git -C x config core.worktree '{}'", other.0.display()),
    ]
    .iter()
    .enumerate()
    {
        let repo = Repo::new(&format!("names-{number}"));
        let out = repo.sh_with(&[], &format!("{lead}; echo done"));
        assert!(text(&out).contains("done"), "{}", text(&out));
        let script = format!("echo x > '{named}/stolen'; echo x > '{}/stolen'", other.0.display());
        let mut next = repo.fsb();
        next.args(["--", "sh", "-c", &script]).current_dir(repo.0.join("x"));
        let out = next.output().unwrap();
        assert!(!git.join("stolen").exists(), "{lead}: {}", text(&out));
        assert!(!other.0.join("stolen").exists(), "{lead}: {}", text(&out));
        let asked = repo.fsb().arg("--dry-run").current_dir(repo.0.join("x")).output().unwrap();
        assert!(text(&asked).contains("taken for a plain folder"), "{lead}: {}", text(&asked));
    }
}

/// Those that a user has with the git folder somewhere else are still what they were.
#[test]
fn a_git_folder_elsewhere_is_used_if_it_names_the_project() {
    let (repo, part) = (Repo::new("whole"), Repo::new("part"));
    let from = part.0.to_str().unwrap();
    repo.git(&["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", from, "sub"]);
    let apart = repo.home().join("apart.git");
    repo.git(&["init", "-q", "--separate-git-dir", apart.to_str().unwrap(), "apart"]);
    let commit = "git -c user.name=t -c user.email=t@localhost commit -q --allow-empty -m inside";
    let run = |folder: &str, told: bool| {
        let folder = repo.0.join(folder);
        let mut fsb = repo.fsb();
        fsb.args(["--", "sh", "-c", commit]).current_dir(&folder);
        if told {
            fsb.env("GIT_DIR", &apart).env("GIT_WORK_TREE", &folder);
        }
        let out = fsb.output().unwrap();
        let log = Command::new("git").arg("-C").arg(&folder).args(["log", "--format=%s"]).output();
        (text(&log.unwrap()).contains("inside"), text(&out))
    };
    let (done, out) = run("sub", false);
    assert!(done, "{out}");
    let (done, out) = run("apart", false);
    assert!(!done && out.contains("set GIT_WORK_TREE and GIT_DIR"), "{out}");
    let (done, out) = run("apart", true);
    assert!(done, "{out}");
}

#[test]
fn a_clone_says_what_it_leaves_out() {
    let repo = Repo::new("left-out");
    let says = || text(&repo.sh("true")).contains("uncommitted changes here");
    fs::write(repo.0.join("a"), "a").unwrap();
    assert!(says(), "a new file");
    fs::write(repo.0.join(".git/info/exclude"), "a\n").unwrap();
    assert!(!says(), "one that the user has git ignore");
    repo.git(&["add", "-f", "a"]);
    assert!(says(), "one that is to be committed");
    repo.git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "a"]);
    assert!(!says(), "nothing");
    fs::write(repo.0.join("a"), "other").unwrap();
    assert!(says(), "a change");
}

#[test]
fn a_repository_that_the_user_makes_meanwhile_is_kept() {
    let folder = plain("meanwhile");
    let mut fsb = folder
        .fsb()
        .args(["--", "sh", "-c", "echo ready; read line"])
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
    assert!(shown.contains("git repository was made in \"new\""), "{shown}");
    assert!(!shown.contains("\"old\"") && !shown.contains('\u{1b}'), "{shown}");
}

#[cfg(target_os = "linux")]
#[test]
fn says_so_if_a_folder_cannot_be_watched() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new("unwatched");
    let folder = repo.0.join(".claude");
    fs::create_dir(&folder).unwrap();
    let watched = repo.sh_with(&[], "true");
    assert!(!text(&watched).contains("less protected"), "{}", text(&watched));
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o300)).unwrap();
    let out = repo.sh_with(&[], "echo x > .claude/settings.json");
    assert!(!folder.join("settings.json").exists(), "it is still there: {}", text(&out));
    assert!(text(&out).contains(".claude cannot be watched"), "{}", text(&out));
}

#[cfg(target_os = "linux")]
#[test]
fn does_not_start_where_the_sandbox_could_make_the_first_repository() {
    use std::os::unix::fs::PermissionsExt;
    let folder = plain("unwritable");
    fs::set_permissions(&folder.0, fs::Permissions::from_mode(0o555)).unwrap();
    let out = folder.sh_with(&[], "chmod 755 .; mkdir .git; echo STARTED");
    fs::set_permissions(&folder.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!out.status.success() && !text(&out).contains("STARTED"), "{}", text(&out));
    assert!(text(&out).contains("make it writable"), "{}", text(&out));
    assert!(!folder.0.join(".git").exists());
    // A folder that is not yours cannot be changed by the sandbox either.
    let out = folder
        .fsb()
        .args(["--", "sh", "-c", "mkdir .git; echo STARTED"])
        .current_dir("/usr/share")
        .output()
        .unwrap();
    assert!(text(&out).contains("STARTED"), "{}", text(&out));
}

#[test]
fn what_may_not_be_made_goes_even_if_the_sandbox_locks_it() {
    let repo = Repo::new("locked");
    fs::create_dir_all(repo.0.join(".claude")).unwrap();
    let out = repo.sh_with(
        &[],
        "chmod 300 .claude; echo x > .claude/settings.json; chmod 0 .claude; \
         mkdir -p .vscode/a; echo x > .vscode/tasks.json; echo x > .vscode/a/b; chmod 0 .vscode/a .vscode; \
         mkdir .idea .idea/a; chmod 500 .idea; echo x > .envrc; chmod 0 .envrc; echo done",
    );
    assert!(text(&out).contains("done"), "{}", text(&out));
    let _ = Command::new("chmod").args(["-R", "u+rwx"]).arg(&repo.0).status();
    for made in [".claude/settings.json", ".vscode", ".idea", ".envrc"] {
        assert!(fs::symlink_metadata(repo.0.join(made)).is_err(), "{made}: {}", text(&out));
    }
}
