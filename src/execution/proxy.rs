//! The sandbox's only way out: an HTTP proxy that connects to public addresses alone.
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::core::Sites;
use crate::platform::{self, Local};

const MAX_HEADER: usize = 16 * 1024;
const MAX_REFUSED: usize = 20;

/// The domains that were asked for in vain, and why if it is not that they are not allowed.
pub type Refused = Arc<Mutex<BTreeMap<String, Option<String>>>>;

/// What a client asks for.
#[derive(Debug, PartialEq)]
struct Request {
    host: String,
    port: u16,
    /// What to pass on first, if it is plain HTTP. Else it is a tunnel.
    plain: Option<Vec<u8>>,
}

pub fn start(sites: Sites) -> io::Result<(u16, Refused)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let sites = Arc::new(sites);
    let refused = Refused::default();
    let noted = Arc::clone(&refused);
    thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let (sites, noted) = (Arc::clone(&sites), Arc::clone(&noted));
            thread::spawn(move || {
                let _ = serve(client, &sites, &noted);
            });
        }
    });
    Ok((port, refused))
}

fn serve(mut client: TcpStream, sites: &Sites, refused: &Refused) -> io::Result<()> {
    client.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut header = Vec::new();
    let mut byte = [0];
    while !header.ends_with(b"\r\n\r\n") {
        if header.len() == MAX_HEADER || client.read(&mut byte)? == 0 {
            return Ok(());
        }
        header.push(byte[0]);
    }
    let Some(request) = parse(&header) else {
        return refuse(&mut client, "400 Bad Request", "this proxy does not understand that");
    };
    if let Err(why) = check(&request, sites) {
        note(&request.host, why.map(String::from), refused);
        return refuse(&mut client, "403 Forbidden", why.unwrap_or("this site is not allowed"));
    }
    // Machines here can have public addresses too, above all with IPv6.
    let here = platform::networks()?;
    let mut server = match dial(&request.host, request.port, &here) {
        Ok(server) => server,
        Err(error) => {
            let why = error.to_string();
            refuse(&mut client, "502 Bad Gateway", &why)?;
            note(&request.host, Some(why), refused);
            return Ok(());
        }
    };
    match request.plain {
        Some(start) => server.write_all(&start)?,
        None => client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?,
    }
    client.set_read_timeout(None)?;
    tunnel(client, server)
}

/// Keeps a domain to show later. `parse` lets no host through that could upset a terminal.
fn note(host: &str, error: Option<String>, refused: &Refused) {
    let mut refused = refused.lock().unwrap_or_else(|e| e.into_inner());
    if host.len() < 254 && refused.len() < MAX_REFUSED {
        refused.insert(host.to_string(), error);
    }
}

fn refuse(client: &mut TcpStream, status: &str, why: &str) -> io::Result<()> {
    let body = format!("fsb: {why}\n");
    let length = body.len();
    write!(
        client,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {length}\r\n\
         Connection: close\r\n\r\n{body}"
    )
}

/// Reads `CONNECT host:port`, or plain HTTP such as `GET http://host/path`.
fn parse(header: &[u8]) -> Option<Request> {
    let end = header.windows(2).position(|two| two == b"\r\n")?;
    let line = std::str::from_utf8(&header[..end]).ok()?;
    let [method, target, version] = line.split(' ').collect::<Vec<_>>()[..] else {
        return None;
    };
    if method == "CONNECT" {
        let (host, port) = authority(target)?;
        return Some(Request { host, port: port?, plain: None });
    }
    let (scheme, rest) = target.split_at_checked("http://".len())?;
    if !scheme.eq_ignore_ascii_case("http://") {
        return None;
    }
    let (site, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let (host, port) = authority(site)?;
    let slash = if path.starts_with('/') { "" } else { "/" };
    let mut plain = format!("{method} {slash}{path} {version}\r\n").into_bytes();
    for field in header[end + 2..].split_inclusive(|byte| *byte == b'\n') {
        if !is_about_the_connection(field) && field != b"\r\n" {
            plain.extend(field);
        }
    }
    // The next request could be for another host, so it needs a connection of its own.
    plain.extend(b"Connection: close\r\n\r\n");
    Some(Request { host, port: port.unwrap_or(80), plain: Some(plain) })
}

/// Whether a header is for the proxy, and not for the site.
fn is_about_the_connection(field: &[u8]) -> bool {
    let name = field.split(|byte| *byte == b':').next().unwrap_or_default();
    ["connection", "keep-alive", "proxy-connection", "proxy-authorization"]
        .iter()
        .any(|ours| name.eq_ignore_ascii_case(ours.as_bytes()))
}

/// Takes `host`, `host:port`, `[IPv6]` or `[IPv6]:port` apart.
fn authority(text: &str) -> Option<(String, Option<u16>)> {
    let (host, port) = match text.strip_prefix('[') {
        Some(rest) => {
            let (host, port) = rest.split_once(']')?;
            host.parse::<std::net::Ipv6Addr>().ok()?;
            (host, port)
        }
        None => {
            let (host, port) = text.split_at(text.find(':').unwrap_or(text.len()));
            let host = host.trim_end_matches('.');
            let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_');
            if host.is_empty() || !host.bytes().all(plain) {
                return None;
            }
            (host, port)
        }
    };
    let port = match port.strip_prefix(':') {
        Some(port) => Some(port.parse().ok().filter(|port| *port != 0)?),
        None if port.is_empty() => None,
        None => return None,
    };
    Some((host.to_ascii_lowercase(), port))
}

/// Fails with the reason, or with none if the site is not listed.
fn check(request: &Request, sites: &Sites) -> std::result::Result<(), Option<&'static str>> {
    let Sites::Listed(domains) = sites else {
        return Ok(());
    };
    if !is_allowed(&request.host, domains) {
        return Err(None);
    }
    if request.plain.is_some() || request.port != 443 {
        return Err(Some("only HTTPS is allowed with --only-listed"));
    }
    Ok(())
}

fn is_allowed(host: &str, allowed: &[String]) -> bool {
    allowed.iter().any(|rule| match rule.strip_prefix("*.") {
        Some(domain) => host.strip_suffix(domain).is_some_and(|sub| sub.ends_with('.')),
        None => host == rule,
    })
}

/// Connects to the very address that was checked: if the name were looked up again, it could
/// lead somewhere else by then.
fn dial(host: &str, port: u16, here: &[Local]) -> io::Result<TcpStream> {
    let mut result = Err(io::Error::other("it is on this machine or your own network"));
    for address in (host, port).to_socket_addrs()? {
        let ip = address.ip();
        if !is_public(ip) || here.iter().any(|network| network.has(ip)) {
            continue;
        }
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

    /// Each site on each port, as a tunnel and as plain HTTP.
    #[test]
    fn only_https_to_listed_sites_is_allowed_if_sites_are_listed() {
        let listed = Sites::Listed(vec!["github.com".into(), "*.example.com".into()]);
        const HOSTS: [(&str, bool); 8] = [
            ("github.com", true),
            ("a.example.com", true),
            ("a.b.example.com", true),
            ("evilgithub.com", false),
            ("github.com.evil.io", false),
            ("example.com", false),
            ("evilexample.com", false),
            ("1.1.1.1", false),
        ];
        for (host, on_list) in HOSTS {
            for port in [22, 80, 443, 8443] {
                for plain in [None, Some(Vec::new())] {
                    let https = port == 443 && plain.is_none();
                    let request = Request { host: host.into(), port, plain };
                    assert!(check(&request, &Sites::Public).is_ok(), "{request:?}");
                    let found = check(&request, &listed);
                    assert_eq!(found.is_ok(), on_list && https, "{request:?}");
                    // Without a reason, fsb says how to allow the site.
                    assert_eq!(found == Err(None), !on_list, "{request:?}");
                }
            }
        }
    }

    /// All that can be put together from these parts, as a tunnel and as plain HTTP.
    #[test]
    fn what_is_asked_for_is_what_is_connected_to() {
        const HOSTS: [(&str, Option<&str>); 13] = [
            ("GitHub.com", Some("github.com")),
            ("github.com.", Some("github.com")),
            ("my_db.example.com", Some("my_db.example.com")),
            ("10.0.0.1", Some("10.0.0.1")),
            ("[2606:4700::1111]", Some("2606:4700::1111")),
            ("", None),
            (".", None),
            ("[]", None),
            ("[::1", None),
            ("[github.com]", None),
            ("me@github.com", None),
            ("evil\u{1b}[2J", None),
            ("é.com", None),
        ];
        const PORTS: [(&str, Option<Option<u16>>); 8] = [
            ("", Some(None)),
            (":443", Some(Some(443))),
            (":65535", Some(Some(65535))),
            (":0", None),
            (":65536", None),
            (":", None),
            (":80:443", None),
            (":x", None),
        ];
        const PATHS: [(&str, &str); 4] =
            [("", "/"), ("/", "/"), ("/a?b=http://c:1/", "/a?b=http://c:1/"), ("?q", "/?q")];
        for ((host, name), (suffix, port)) in
            HOSTS.iter().flat_map(|host| PORTS.iter().map(move |port| (*host, *port)))
        {
            let site = format!("{host}{suffix}");
            let ends = |port: Option<u16>| Some((name?.to_string(), port?));
            let found = parse(format!("CONNECT {site} HTTP/1.1\r\n\r\n").as_bytes());
            assert!(found.iter().all(|request| request.plain.is_none()));
            assert_eq!(found.map(|r| (r.host, r.port)), ends(port.flatten()), "{site}");
            for (path, passed) in PATHS {
                let request = format!(
                    "GET HTTP://{site}{path} HTTP/1.1\r\nHost: h\r\nPROXY-Connection: keep-alive\r\n\
                     connection: keep-alive\r\nX-Connection: kept\r\n\r\n"
                );
                let found = parse(request.as_bytes());
                let expected = ends(port.map(|port| port.unwrap_or(80)));
                assert_eq!(found.is_some(), expected.is_some(), "{site}{path}");
                let Some(found) = found else { continue };
                assert_eq!(Some((found.host, found.port)), expected);
                let plain = format!(
                    "GET {passed} HTTP/1.1\r\nHost: h\r\nX-Connection: kept\r\n\
                     Connection: close\r\n\r\n"
                );
                assert_eq!(String::from_utf8(found.plain.unwrap()).unwrap(), plain);
            }
        }
        for line in ["GET / HTTP/1.1", "GET https://a.com/ HTTP/1.1", "CONNECT a.com:443", "é", ""]
        {
            assert_eq!(parse(format!("{line}\r\n\r\n").as_bytes()), None, "{line}");
        }
    }

    /// A name can lead to any address, whoever owns it.
    #[test]
    fn never_connects_to_this_machine_or_those_beside_it() {
        let server = TcpListener::bind("[::]:0").unwrap();
        let port = server.local_addr().unwrap().port();
        for host in ["localhost", "127.0.0.1", "0.0.0.0", "::1", "::ffff:127.0.0.1", "::"] {
            let error = dial(host, port, &[]).unwrap_err().to_string();
            assert!(error.contains("your own network"), "{host}: {error}");
        }
        let beside = |ip: &str, mask: &str| Local {
            address: ip.parse().unwrap(),
            mask: Some(mask.parse().unwrap()),
        };
        let here = [beside("1.1.1.9", "255.255.255.0"), beside("2606:4700:4700::9", "ffff:ffff::")];
        for host in ["1.1.1.1", "2606:4700:4700::1111"] {
            let error = dial(host, 443, &here).unwrap_err().to_string();
            assert!(error.contains("your own network"), "{host}: {error}");
        }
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
