//! What can be connected to.
mod common;

use std::io::Write;
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::path::Path;

use common::{Repo, text};

#[test]
fn network_needs_a_listed_domain() {
    let out = Repo::new("net").sh("curl -sS -m 5 --noproxy '*' https://1.1.1.1 && echo BAD; \
         curl -sS -m 5 https://example.com && echo BAD; \
         curl -sSf -m 5 http://github.com && echo BAD; \
         curl -sS -m 20 -o /dev/null -w 'listed %{http_code}\\n' https://index.crates.io/config.json");
    let text = text(&out);
    assert!(text.contains("listed 200") && !text.contains("BAD"), "{text}");
    assert!(text.contains("fsb: blocked example.com"), "{text}");
    assert!(text.contains("github.com: only HTTPS is allowed"), "{text}");
}

#[test]
fn any_public_address_can_be_reached_through_the_proxy() {
    // Not all that is on the internet speaks HTTP: a tunnel can go to any port.
    let tunnel = "import os, socket; \
        host, port = os.environ['HTTPS_PROXY'][7:].split(':'); \
        s = socket.create_connection((host, int(port)), 10); \
        s.sendall(b'CONNECT github.com:22 HTTP/1.1\\r\\n\\r\\n'); \
        f = s.makefile('rb'); print([f.readline() for _ in range(3)])";
    let script = format!(
        "for site in https://example.com http://example.com; do \
           curl -sS -m 20 -o /dev/null -w \"$site %{{http_code}}\\n\" $site; done; \
         python3 -c \"{tunnel}\""
    );
    let text = text(&Repo::new("public").sh_with(&[], &script));
    for expected in ["https://example.com 200", "http://example.com 200", "SSH-2.0"] {
        assert!(text.contains(expected), "no {expected}: {text}");
    }
}

/// Tries each name this machine has, straight and through the proxy. What counts is that
/// nothing arrives.
#[test]
fn this_machine_and_what_is_around_it_cannot_be_reached() {
    let server = TcpListener::bind("[::]:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let port = server.local_addr().unwrap().port();
    let own = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    own.connect("1.1.1.1:9").unwrap(); // sends nothing, but shows which address is used
    let own = own.local_addr().unwrap().ip();
    let script = format!(
        "for h in localhost 127.0.0.1 0.0.0.0 '[::1]' '[::ffff:127.0.0.1]' {own} \"$(hostname)\"; do \
           curl -sS -m 2 --noproxy '*' http://$h:{port}; \
           curl -sS -m 5 --noproxy '' http://$h:{port}; \
           curl -sS -m 5 --noproxy '' -p http://$h:{port}; done; \
         curl -sS -m 5 http://192.168.255.254; \
         /usr/bin/nc -z -w 2 1.1.1.1 443 && echo BAD direct; \
         curl -sS -m 3 --noproxy '*' https://example.com && echo BAD name; \
         python3 -c 'import socket as s; u=s.socket(s.AF_INET, s.SOCK_DGRAM); u.settimeout(2); \
            u.sendto(bytes.fromhex(\"000101000001000000000000076578616d706c6503636f6d0000010001\"), \
            (\"1.1.1.1\", 53)); u.recv(99); print(\"BA\" + \"D udp\")'; \
         /usr/bin/nc -U /var/run/docker.sock </dev/null && echo BAD docker; echo done"
    );
    for options in [&[][..], &["--only-listed"]] {
        let text = text(&Repo::new("around").sh_with(options, &script));
        assert!(server.accept().is_err(), "{options:?} it was reached: {text}");
        assert!(text.contains("done") && !text.contains("BAD"), "{options:?} {text}");
        if options.is_empty() {
            let why = "could not reach 192.168.255.254: it is on this machine or your own network";
            assert!(text.contains(why), "{text}");
        }
    }
}

/// One by its port, or all that run.
#[test]
fn a_server_here_can_be_allowed() {
    // One of them speaks only IPv6, as some do.
    let servers = ["127.0.0.1:0", "[::1]:0"].map(|at| TcpListener::bind(at).unwrap());
    let [open, other] = servers.each_ref().map(|s| s.local_addr().unwrap().port().to_string());
    let repo = Repo::new("port");
    let script = format!(
        "for p in {open} {other}; do curl -sS -m 1 http://localhost:$p 2>/dev/null; echo $?; done"
    );
    // curl's 7 is "could not connect"; 28 is "timed out", as these servers never answer.
    for (options, expected) in [
        (&["--local", &open][..], "28\n7\n"),
        (&["--local", &open, "--local", &open], "28\n7\n"),
        (&["--local"], "28\n28\n"),
        (&["--only-listed", "--local", &open], "28\n7\n"),
        (&["--only-listed", "--local"], "28\n28\n"),
    ] {
        let out = repo.sh_with(options, &script);
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{options:?} {}", text(&out));
    }
}

/// Says "answer" to all who connect, until the test ends.
fn answering(path: &Path) {
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        for mut client in listener.incoming().flatten() {
            let _ = client.write_all(b"answer");
        }
    });
}

#[test]
fn only_the_socket_that_is_named_can_be_connected_to() {
    let repo = Repo::new("sock");
    let folder = repo.home().join("run");
    std::fs::create_dir(&folder).unwrap();
    let [open, other] = ["open", "other"].map(|name| folder.join(name));
    answering(&open);
    answering(&other);
    std::fs::write(
        repo.0.join("connect.py"),
        "import os, socket, sys
open, other = sys.argv[1:]
def attempt(name, path):
    try:
        s = socket.socket(socket.AF_UNIX); s.settimeout(5); s.connect(path)
        print(name, s.recv(9).decode())
    except OSError: print(name, 'no')
def change(act, *paths):
    try: act(*paths)
    except OSError: pass
attempt('open', open)
attempt('other', other)
change(os.symlink, other, 'link'); attempt('link', 'link')
change(os.link, other, 'hard'); attempt('hard', 'hard')
change(os.rename, other, open); change(os.remove, open); change(os.symlink, other, open)
attempt('swapped', other)
",
    )
    .unwrap();
    let [open, other] = [&open, &other].map(|path| path.to_str().unwrap());
    let script = format!("python3 connect.py {open} {other}");
    let closed = "other no\nlink no\nhard no\nswapped no\n";
    for (options, expected) in [
        (&[][..], "no"),
        (&["--only-listed"], "no"),
        (&["--socket", open], "answer"),
        (&["--only-listed", "--socket", open], "answer"),
    ] {
        let out = repo.sh_with(options, &script);
        let shown = String::from_utf8_lossy(&out.stdout);
        assert_eq!(shown, format!("open {expected}\n{closed}"), "{options:?} {}", text(&out));
        let warned = text(&out).contains("whatever listens there decides");
        assert_eq!(warned, expected == "answer", "{options:?} {}", text(&out));
    }
    let shown = text(&repo.sh_with(&["--dry-run", "--socket", open], "true"));
    assert!(shown.contains(&format!("\nsocket    {open}\n")), "{shown}");
    assert!(shown.contains("whatever listens there decides"), "{shown}");
}

/// A `.env` that the last run wrote can set the environment.
#[test]
fn the_environment_adds_only_what_the_users_file_lets_it() {
    let repo = Repo::new("added");
    let folder = repo.home().join("run");
    std::fs::create_dir_all(repo.home().join(".fsb")).unwrap();
    std::fs::create_dir(&folder).unwrap();
    let [open, other, out] = [folder.join("open"), repo.home().join("other"), folder.join("out")];
    answering(&open);
    answering(&other);
    std::os::unix::fs::symlink(&other, &out).unwrap();
    std::fs::write(
        repo.0.join("connect.py"),
        "import os, socket, sys
s = socket.socket(socket.AF_UNIX); s.settimeout(5); s.connect(sys.argv[1])
print('STARTED', s.recv(9).decode(), os.environ.get('FSB_TEST_SECRET'))
",
    )
    .unwrap();
    let run = |added: &str| {
        let script = format!("echo STARTED; python3 connect.py '{}'", open.display());
        let mut fsb = repo.fsb();
        fsb.env("FSB_OPTIONS", added).env("FSB_TEST_SECRET", "passed");
        fsb.args(["--", "sh", "-c", &script]).output().unwrap()
    };
    let [open_it, other_it, out_it] =
        [&open, &other, &out].map(|path| format!("--socket {}", path.display()));
    let secret = "--env FSB_TEST_SECRET";
    let refused = |added: &str| {
        let out = run(added);
        let shown = text(&out);
        assert!(!out.status.success() && !shown.contains("STARTED"), "{added}: {shown}");
        assert!(shown.contains("FSB_OPTIONS may not add"), "{added}: {shown}");
    };
    for added in [&*open_it, secret] {
        refused(added);
    }
    let file = "may --socket ~/run\nmay --env FSB_TEST_SECRET\n";
    std::fs::write(repo.home().join(".fsb/options"), file).unwrap();
    let shown = text(&run(&format!("{open_it}\n{secret}")));
    assert!(shown.contains("STARTED answer passed"), "{shown}");
    for line in [&*open_it, secret] {
        assert!(shown.contains(&format!("FSB_OPTIONS in the environment added {line}")), "{shown}");
    }
    for added in [&*other_it, &*out_it] {
        refused(added);
    }
}

/// What one run leaves must not open more to the next.
#[test]
fn a_link_that_the_sandbox_made_leads_to_no_socket() {
    let repo = Repo::new("lead");
    let other = repo.home().join("other");
    answering(&other);
    let out = repo.sh_with(&[], &format!("ln -s {} socket", other.display()));
    assert!(out.status.success(), "{}", text(&out));
    for options in [&["--socket", "socket"][..], &["--clone", "--socket", "socket"]] {
        let out = repo.sh_with(options, "echo STARTED");
        assert!(!out.status.success() && !text(&out).contains("STARTED"), "{}", text(&out));
        assert!(text(&out).contains("a sandbox can write to"), "{}", text(&out));
    }
}

#[test]
fn only_a_socket_can_be_let_in_as_one() {
    let repo = Repo::new("nosock");
    std::fs::write(repo.home().join("secret"), "").unwrap();
    for path in [repo.home(), repo.home().join("secret")] {
        let out = repo.sh_with(&["--socket", path.to_str().unwrap()], "echo STARTED");
        assert!(!out.status.success() && !text(&out).contains("STARTED"), "{}", text(&out));
        assert!(text(&out).contains("not a socket"), "{}", text(&out));
    }
}

#[test]
fn a_server_of_its_own_can_be_reached() {
    let script = "python3 -c 'import socket as s
for at in \"\", \"127.0.0.1\":
    a=s.create_server((at,0)); s.create_connection((\"localhost\",a.getsockname()[1]),2); print(\"reached\")'";
    let shown = text(&Repo::new("own").sh_with(&[], script));
    assert_eq!(shown.matches("reached").count(), 2, "{shown}");
}

#[cfg(target_os = "linux")]
#[test]
fn says_so_if_a_low_port_is_asked_for() {
    let out = Repo::new("low").sh_with(&["--local", "81"], "echo STARTED");
    assert!(!out.status.success() && !text(&out).contains("STARTED"), "{}", text(&out));
    assert!(text(&out).contains("from 1024"), "{}", text(&out));
}

#[cfg(target_os = "linux")]
#[test]
fn a_socket_without_a_file_is_out_of_reach() {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener};
    let name = format!("fsb-test-{}", std::process::id());
    let _listener =
        UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap();
    let connect = format!(
        "import socket; print('ran', flush=True); socket.socket(socket.AF_UNIX).connect('\\0{name}')"
    );
    let outside = std::process::Command::new("python3").args(["-c", &connect]).output().unwrap();
    assert!(outside.status.success(), "{}", text(&outside));
    let repo = Repo::new("abstract");
    for options in [&[][..], &["--only-listed"]] {
        let out = repo.sh_with(options, &format!("python3 -c \"{connect}\""));
        assert!(!out.status.success() && out.stdout == b"ran\n", "{}", text(&out));
    }
}
