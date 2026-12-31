//! The sandbox's only way out: an HTTPS CONNECT proxy that allows listed domains.
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const MAX_HEADER: usize = 16 * 1024;
const MAX_REFUSED: usize = 20;

/// The domains that were asked for in vain, and why if it is not that they are not allowed.
pub type Refused = Arc<Mutex<BTreeMap<String, Option<String>>>>;

pub fn start(allowed: Vec<String>) -> io::Result<(u16, Refused)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let allowed = Arc::new(allowed);
    let refused = Refused::default();
    let noted = Arc::clone(&refused);
    thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let (allowed, noted) = (Arc::clone(&allowed), Arc::clone(&noted));
            thread::spawn(move || {
                let _ = serve(client, &allowed, &noted);
            });
        }
    });
    Ok((port, refused))
}

fn serve(mut client: TcpStream, allowed: &[String], refused: &Refused) -> io::Result<()> {
    client.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut header = Vec::new();
    let mut byte = [0];
    while !header.ends_with(b"\r\n\r\n") {
        if header.len() == MAX_HEADER || client.read(&mut byte)? == 0 {
            return Ok(());
        }
        header.push(byte[0]);
    }
    let header = String::from_utf8_lossy(&header);
    let Some(host) = connect_host(&header) else {
        return refuse(&mut client, "403 Forbidden");
    };
    if !is_allowed(&host, allowed) {
        note(&host, None, refused);
        return refuse(&mut client, "403 Forbidden");
    }
    let server = match dial(&host) {
        Ok(server) => server,
        Err(error) => {
            note(&host, Some(error.to_string()), refused);
            return refuse(&mut client, "502 Bad Gateway");
        }
    };
    client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
    client.set_read_timeout(None)?;
    tunnel(client, server)
}

/// Keeps a domain to show later, if it is one: it is printed on a terminal.
fn note(host: &str, error: Option<String>, refused: &Refused) {
    let plain = host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    let mut refused = refused.lock().unwrap_or_else(|e| e.into_inner());
    if plain && host.len() < 254 && refused.len() < MAX_REFUSED {
        refused.insert(host.to_string(), error);
    }
}

fn refuse(client: &mut TcpStream, status: &str) -> io::Result<()> {
    write!(client, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
}

/// The host of a `CONNECT host:443` request; anything else is refused.
fn connect_host(header: &str) -> Option<String> {
    let mut words = header.lines().next()?.split(' ');
    if words.next()? != "CONNECT" {
        return None;
    }
    let host = words.next()?.strip_suffix(":443")?;
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

fn is_allowed(host: &str, allowed: &[String]) -> bool {
    allowed.iter().any(|rule| match rule.strip_prefix("*.") {
        Some(domain) => host.strip_suffix(domain).is_some_and(|sub| sub.ends_with('.')),
        None => host == rule,
    })
}

/// Connects to a checked address, so a listed name cannot lead to the local network.
fn dial(host: &str) -> io::Result<TcpStream> {
    let mut result = Err(io::Error::other("it has no public address"));
    for address in (host, 443).to_socket_addrs()?.filter(|a| is_public(a.ip())) {
        result = TcpStream::connect_timeout(&address, Duration::from_secs(10));
        if result.is_ok() {
            break;
        }
    }
    result
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (b == 18 || b == 19)))
        }
        // Global unicast only, without the 6to4 and NAT64-style ranges that embed IPv4.
        IpAddr::V6(ip) => {
            let first = ip.segments()[0];
            (0x2000..0x4000).contains(&first)
                && first != 0x2002
                && ip.segments()[..2] != [0x2001, 0]
        }
    }
}

fn tunnel(client: TcpStream, server: TcpStream) -> io::Result<()> {
    let (mut from_client, mut to_server) = (client.try_clone()?, server.try_clone()?);
    let upload = thread::spawn(move || {
        let _ = io::copy(&mut from_client, &mut to_server);
        let _ = to_server.shutdown(Shutdown::Write);
    });
    let (mut from_server, mut to_client) = (server, client);
    let _ = io::copy(&mut from_server, &mut to_client);
    let _ = to_client.shutdown(Shutdown::Both);
    let _ = upload.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_only_listed_domains() {
        let rules = ["github.com".to_string(), "*.example.com".to_string()];
        for host in ["github.com", "a.example.com", "a.b.example.com"] {
            assert!(is_allowed(host, &rules), "{host}");
        }
        for host in ["evilgithub.com", "github.com.evil.io", "example.com", "evilexample.com", ""] {
            assert!(!is_allowed(host, &rules), "{host}");
        }
    }

    #[test]
    fn takes_only_https_tunnels() {
        assert_eq!(
            connect_host("CONNECT GitHub.com.:443 HTTP/1.1\r\n").as_deref(),
            Some("github.com")
        );
        assert_eq!(connect_host("CONNECT github.com:22 HTTP/1.1\r\n"), None);
        assert_eq!(connect_host("GET http://github.com/ HTTP/1.1\r\n"), None);
    }

    /// Both ends of each range that is not the internet, and the addresses around it.
    #[test]
    fn local_addresses_are_not_public() {
        const RANGES: [(&str, &str); 9] = [
            ("0.0.0.0", "0.255.255.255"),
            ("10.0.0.0", "10.255.255.255"),
            ("100.64.0.0", "100.127.255.255"),
            ("127.0.0.0", "127.255.255.255"),
            ("169.254.0.0", "169.254.255.255"),
            ("172.16.0.0", "172.31.255.255"),
            ("192.168.0.0", "192.168.255.255"),
            ("198.18.0.0", "198.19.255.255"),
            ("224.0.0.0", "255.255.255.255"),
        ];
        let number = |ip: &str| u32::from(ip.parse::<Ipv4Addr>().unwrap());
        let public = |ip: u32| is_public(Ipv4Addr::from(ip).into());
        for (first, last) in RANGES {
            let (from, to) = (number(first), number(last));
            for ip in [from, from + 1, from + (to - from) / 2, to - 1, to] {
                assert!(!public(ip), "{}", Ipv4Addr::from(ip));
                // Written as IPv6, in each way that leads to the same machine.
                let [a, b] = [(ip >> 16) as u16, ip as u16];
                for v6 in [
                    [0, 0, 0, 0, 0, 0, a, b],
                    [0, 0, 0, 0, 0, 0xffff, a, b],
                    [0x64, 0xff9b, 0, 0, 0, 0, a, b],
                    [0x2002, a, b, 0, 0, 0, 0, 1],
                    [0x2001, 0, 1, 1, 0, 0, !a, !b],
                ] {
                    assert!(!is_public(IpAddr::from(v6)), "{:?}", IpAddr::from(v6));
                }
            }
            for ip in [from.checked_sub(1), to.checked_add(1)].into_iter().flatten() {
                assert!(public(ip), "{}", Ipv4Addr::from(ip));
            }
        }
        for ip in ["::1", "::", "fe80::1", "fc00::1", "fdff::1", "ff02::1"] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "2606:4700:4700::1111", "2001:4860:4860::8888"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }
}
