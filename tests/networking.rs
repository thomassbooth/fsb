//! What can be connected to.
mod common;

use common::{Repo, text};

#[test]
fn network_needs_a_listed_domain() {
    let out = Repo::new("net").sh("curl -sS -m 5 --noproxy '*' https://1.1.1.1 && echo BAD; \
         curl -sS -m 5 https://example.com && echo BAD; \
         curl -sS -m 20 -o /dev/null -w 'listed %{http_code}\\n' https://index.crates.io/config.json");
    assert!(text(&out).contains("listed ") && !text(&out).contains("BAD"), "{}", text(&out));
    assert!(!text(&out).contains("listed 000"), "{}", text(&out));
}

#[test]
fn refused_domains_are_named() {
    let out = Repo::new("refused").sh("curl -sS -m 5 https://example.com");
    assert!(text(&out).contains("fsb: blocked example.com"), "{}", text(&out));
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
