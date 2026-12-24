//! Keeps `Fetch` on public addresses, through name resolution and redirects.
//!
//! A name says nothing about where it leads, so the check is on the addresses
//! the connection would use. A proxy resolves names itself, or answers every
//! lookup with a stand-in: then only what the URL says can be checked.

use std::collections::HashSet;
use std::error::Error;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::{Arc, Mutex};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, Url};

/// As many as the client follows by default.
const MAX_REDIRECTS: usize = 10;

/// Endings that never belong to a public host.
const LOCAL_NAMES: &[&str] = &["localhost", "local", "internal", "home.arpa"];

/// The hosts one fetch has been sent to. A proxy's own name goes through the
/// same resolver, and a proxy is commonly on this machine or its network: only
/// the names in here have to be public.
#[derive(Clone, Default)]
pub struct Guard(Arc<Mutex<HashSet<String>>>);

impl Guard {
    pub fn client(&self) -> reqwest::Client {
        self.builder()
            .build()
            .expect("a client with only a resolver and a redirect policy set always builds")
    }

    fn builder(&self) -> reqwest::ClientBuilder {
        let hops = self.clone();
        let limit = redirect::Policy::limited(MAX_REDIRECTS);
        reqwest::Client::builder()
            .dns_resolver(Arc::new(self.clone()))
            .redirect(redirect::Policy::custom(move |attempt| {
                match hops.admit(attempt.url()) {
                    Ok(()) => limit.redirect(attempt),
                    Err(refused) => attempt.error(refused),
                }
            }))
    }

    /// Begin a fetch: forget the last one's hosts and check where this one goes.
    pub fn start(&self, url: &Url) -> Result<(), Refused> {
        self.hosts().clear();
        self.admit(url)
    }

    fn admit(&self, url: &Url) -> Result<(), Refused> {
        // The URL parser has already turned every numeric spelling of an IPv4
        // address into the usual one, and lowercased the name.
        let host = url.host_str().unwrap_or_default();
        let literal = host.trim_start_matches('[').trim_end_matches(']');
        let local = match literal.parse::<IpAddr>() {
            // A stand-in address means something only as the answer for a name
            Ok(address) => !is_public(address) || is_stand_in(address),
            Err(_) => {
                let name = host.trim_end_matches('.');
                LOCAL_NAMES.iter().any(|local| {
                    let before = name.strip_suffix(local);
                    before.is_some_and(|before| before.is_empty() || before.ends_with('.'))
                })
            }
        };
        if local {
            return Err(Refused(host.to_string()));
        }
        self.hosts().insert(host.to_string());
        Ok(())
    }

    fn hosts(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.0.lock().unwrap_or_else(|held| held.into_inner())
    }
}

impl Resolve for Guard {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let checked = self.hosts().contains(&host);
        Box::pin(async move {
            let asked = host.clone();
            // The system's resolver blocks; port 0 is replaced by the URL's
            let found: Vec<SocketAddr> =
                tokio::task::spawn_blocking(move || (asked.as_str(), 0).to_socket_addrs())
                    .await??
                    .collect();
            if !checked {
                return Ok(Box::new(found.into_iter()) as Addrs);
            }
            let usable = usable(found).ok_or(Refused(host))?;
            Ok(Box::new(usable.into_iter()) as Addrs)
        })
    }
}

/// Refuse a URL that itself names this machine or a private network.
pub(crate) fn public_address(url: &Url) -> Result<(), Refused> {
    Guard::default().start(url)
}

/// The same as for `Fetch`, for whoever looked the name up already.
pub(crate) fn only_public(found: Vec<IpAddr>) -> Option<Vec<IpAddr>> {
    let found = found.into_iter().map(|address| SocketAddr::new(address, 0));
    let usable = usable(found.collect())?;
    Some(usable.iter().map(SocketAddr::ip).collect())
}

/// Where to connect for a name with these addresses. None when it is not public.
///
/// A device on the local network can have a public IPv6 address besides its
/// private ones, and is the same device under all of them, so one private
/// address is enough to refuse. Except an IPv6 one next to a public IPv4: some
/// proxies and networks add one from a private range for every public name.
fn usable(found: Vec<SocketAddr>) -> Option<Vec<SocketAddr>> {
    let (public, private): (Vec<_>, Vec<_>) = found.into_iter().partition(|a| is_public(a.ip()));
    let added = public.iter().any(SocketAddr::is_ipv4) && private.iter().all(SocketAddr::is_ipv6);
    (private.is_empty() || added).then_some(public)
}

/// 198.18.0.0/15 is reserved for benchmarks. A proxy in "fake IP" mode answers
/// every name with an address from it, so refusing those would refuse everything.
fn is_stand_in(address: IpAddr) -> bool {
    matches!(address, IpAddr::V4(v4) if v4.octets()[0] == 198 && v4.octets()[1] & 0xfe == 18)
}

fn is_public(address: IpAddr) -> bool {
    let public = match address {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => match carried_v4(v6) {
            Some(v4) => is_public_v4(v4),
            None => {
                let first = v6.segments()[0];
                !(v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || first & 0xfe00 == 0xfc00 // unique local
                    || first & 0xffc0 == 0xfe80 // link local
                    || first & 0xffc0 == 0xfec0 // site local, deprecated
                    || v6.segments()[..3] == [0x64, 0xff9b, 1]) // local-use translation
            }
        },
    };
    public && !is_this_machine(address)
}

/// Whether this machine holds the address. A public one leads here just the
/// same, and any site we visit sees it.
fn is_this_machine(address: IpAddr) -> bool {
    let binds = |address: IpAddr| UdpSocket::bind((address, 0)).is_ok();
    // Reserved for documentation, so nobody holds these. A system that binds
    // them binds anything, and the answer above means nothing.
    let nobody: IpAddr = match address {
        IpAddr::V4(_) => Ipv4Addr::new(192, 0, 2, 1).into(),
        IpAddr::V6(_) => Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).into(),
    };
    binds(address) && !binds(nobody)
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(address.is_private()
        || address.is_loopback()
        || address.is_link_local() // where cloud hosts answer about themselves
        || address.is_multicast()
        || a == 0 // "this host", which connects to this machine
        || (a == 100 && (64..128).contains(&b)) // shared: carriers, overlay networks
        || (a == 192 && b == 0 && c == 0) // protocol assignments
        || a >= 240) // reserved, and broadcast
}

/// The IPv4 address an IPv6 one stands for, in the forms that carry one.
fn carried_v4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    let from = |high: u16, low: u16| {
        let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
        Some(Ipv4Addr::new(a, b, c, d))
    };
    match address.segments() {
        // The unspecified and loopback addresses share the next form's prefix
        [0, 0, 0, 0, 0, 0, 0, 0 | 1] => None,
        [0, 0, 0, 0, 0, 0 | 0xffff, high, low] => from(high, low), // compatible, mapped
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => from(high, low),  // NAT64
        [0x2002, high, low, ..] => from(high, low),                // 6to4
        _ => None,
    }
}

/// A host that is this machine or on a private network.
#[derive(Debug)]
pub struct Refused(String);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} is this machine or on a private network, and Fetch reaches public addresses only. \
             If the user wants this, use Run with curl.",
            self.0
        )
    }
}

impl Error for Refused {}

/// The refusal behind a failed request, when that is why it failed.
pub fn refusal(error: &reqwest::Error) -> Option<&Refused> {
    let mut cause = error.source();
    while let Some(error) = cause {
        if let Some(refused) = error.downcast_ref() {
            return Some(refused);
        }
        cause = error.source();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn a_url_that_names_a_private_address_is_refused_however_it_is_spelled() {
        for host in [
            "127.0.0.1",
            "127.1",
            "2130706433",
            "0x7f.0.0.1",
            "0177.0.0.1",
            "user:word@127.0.0.1",
            "0.0.0.0",
            "localhost",
            "LOCALHOST",
            "localhost.",
            "app.localhost",
            "printer.local",
            "machine.orb.local.",
            "metadata.google.internal",
            "router.home.arpa",
            "198.18.0.1",
            "198.19.249.2",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.1.1",
            "100.64.0.1",
            "100.127.255.255",
            "192.0.0.1",
            "255.255.255.255",
            "[::1]",
            "[::]",
            "[::ffff:127.0.0.1]",
            "[::ffff:a00:1]",
            "[::127.0.0.1]",
            "[64:ff9b::7f00:1]",
            "[64:ff9b:1::1]",
            "[2002:7f00:1::]",
            "[fd00::1]",
            "[fe80::1]",
            "[ff02::1]",
        ] {
            let url = url(&format!("http://{host}:8080/x"));
            assert!(Guard::default().start(&url).is_err(), "{host}");
        }
    }

    #[test]
    fn public_addresses_just_outside_the_private_ranges_are_not_refused() {
        for host in [
            "example.com",
            "localhost.example.com",
            "notlocalhost",
            "mylocal",
            "9.255.255.255",
            "11.0.0.1",
            "172.15.255.255",
            "172.32.0.1",
            "192.167.1.1",
            "169.253.1.1",
            "100.63.255.255",
            "100.128.0.1",
            "192.0.1.1",
            "198.17.255.255",
            "198.20.0.1",
            "[2606:4700::1111]",
            "[::ffff:808:808]",
            "[64:ff9b::808:808]",
        ] {
            let url = url(&format!("https://{host}/x"));
            assert!(Guard::default().start(&url).is_ok(), "{host}");
        }
    }

    #[test]
    fn a_name_is_judged_by_its_addresses() {
        let at = |text: &str| SocketAddr::new(text.parse().unwrap(), 0);
        let public = at("93.184.215.14");
        assert_eq!(usable(vec![at("127.0.0.1"), at("::1")]), None);
        assert_eq!(
            usable(vec![at("192.168.1.20"), at("2606:4700::1111")]),
            None,
            "a local device that has a public address too"
        );
        assert_eq!(usable(vec![public]), Some(vec![public]));
        assert_eq!(usable(vec![]), Some(vec![]));

        assert_eq!(
            usable(vec![at("10.0.0.1"), public]),
            None,
            "a private IPv4 address is never an addition"
        );
        assert_eq!(usable(vec![at("fd00::5"), public]), Some(vec![public]));

        let stand_in = at("198.18.0.7");
        assert_eq!(usable(vec![stand_in]), Some(vec![stand_in]));
        assert_eq!(usable(vec![stand_in, at("fc00::7")]), Some(vec![stand_in]));
    }

    /// Loopback stands in for a public address of this machine, which a test
    /// cannot count on having.
    #[test]
    fn an_address_this_machine_holds_is_told_from_one_it_does_not() {
        assert!(is_this_machine("127.0.0.1".parse().unwrap()));
        assert!(!is_this_machine("8.8.8.8".parse().unwrap()));
        assert!(!is_this_machine("2606:4700::1111".parse().unwrap()));
    }

    /// Without this, the resolver would take every host for a proxy's.
    #[test]
    fn a_host_is_remembered_as_soon_as_a_fetch_is_sent_to_it() {
        let guard = Guard::default();
        guard.start(&url("https://Example.com:8443/x")).unwrap();
        assert!(guard.hosts().contains("example.com"));
    }

    /// The ways a public start can lead here: a redirect, and a name. The
    /// server is asked directly, without `start`, to stand in for a public one.
    #[test]
    fn the_client_refuses_a_redirect_and_a_name_that_lead_to_this_machine() {
        use std::io::{Read, Write};
        let private = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        private.set_nonblocking(true).unwrap();
        let port = private.local_addr().unwrap().port();
        let public = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let start = format!("http://{}/", public.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for location in [
                format!("http://127.0.0.1:{port}/"),
                "http://name.invalid/".to_string(),
            ] {
                let (mut stream, _) = public.accept().unwrap();
                let _ = stream.read(&mut [0; 4096]);
                write!(
                    stream,
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\n\
                     Content-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let guard = Guard::default();
        // A proxy set on the test machine would take the requests elsewhere
        let client = guard.builder().no_proxy();
        let client = client.timeout(std::time::Duration::from_secs(20));
        let client = client.build().unwrap();
        let failure = |url: &str| {
            let sent = async { client.get(url).send().await };
            runtime.block_on(sent).unwrap_err()
        };
        let redirected = failure(&start);
        assert!(refusal(&redirected).is_some(), "{redirected:?}");
        // The next host counts as this fetch's too, before it is looked up.
        // Whether the name leads anywhere is up to the network.
        let _ = runtime.block_on(async { client.get(&start).send().await });
        assert!(guard.hosts().contains("name.invalid"));
        server.join().unwrap();

        guard.hosts().insert("localhost".into());
        let named = failure(&format!("http://localhost:{port}/"));
        assert!(refusal(&named).is_some(), "{named:?}");
        let nobody = private.accept().unwrap_err();
        assert_eq!(nobody.kind(), std::io::ErrorKind::WouldBlock);
    }

    /// `localhost` stands in for a public-looking name with a local address:
    /// it is the one such name every machine resolves without a network.
    #[test]
    fn resolving_a_host_of_this_fetch_refuses_local_addresses_and_a_proxy_s_name_is_let_through() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let resolve = |guard: &Guard| {
            let name: Name = "localhost".parse().unwrap();
            runtime
                .block_on(guard.resolve(name))
                .map(|found| found.count())
        };
        let guard = Guard::default();
        assert!(resolve(&guard).unwrap() > 0);
        guard.hosts().insert("localhost".into());
        let refused = resolve(&guard).unwrap_err();
        assert!(refused.downcast_ref::<Refused>().is_some(), "{refused}");
        guard.start(&url("https://example.com/")).unwrap();
        assert!(resolve(&guard).is_ok(), "the last fetch's hosts are gone");
    }
}
