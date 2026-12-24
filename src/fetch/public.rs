//! Keeps git on the public network, for an address that the model chose.
//!
//! Git looks a name up by itself, and could get another answer than the one that
//! was looked at. So it is told where to connect. A proxy looks names up in its
//! own way: then only what the address says can be checked, as with `Fetch`, and
//! git has to go through the proxy for all of it.

use std::ffi::OsString;
use std::net::{IpAddr, ToSocketAddrs};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::Duration;

use reqwest::Url;

use super::copy::GoOn;
use super::{failed, git, quoted, FetchError};
use crate::components::net_tools::{only_public, public_address};

/// What the proxy of an `https://` address is taken from.
pub(super) const PROXIES: &[&str] = &["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"];

/// The first git that can be told where to connect.
const TOLD_WHERE: (u32, u32) = (2, 37);

/// Between two looks at whether to go on
const LOOK_AGAIN: Duration = Duration::from_millis(50);

/// How git gets to an address without leaving the public network.
#[derive(Debug, PartialEq)]
pub(super) enum Route {
    Proxy,
    /// To these addresses, as `http.curloptResolve` wants them
    Direct(String),
    /// The address of the source is a number already
    AsWritten,
}

/// What there is to ask of the machine that Lattice runs on.
struct Here<'a> {
    variable: &'a dyn Fn(&str) -> Option<OsString>,
    version_of_git: &'a dyn Fn() -> Result<(u32, u32), FetchError>,
    look_up: &'a dyn Fn(&str, u16) -> Result<Vec<IpAddr>, FetchError>,
}

/// Look up where `url` leads, and refuse what is not public.
pub(super) fn route(url: &Url, go_on: GoOn) -> Result<Route, FetchError> {
    let here = Here {
        variable: &|name| std::env::var_os(name),
        version_of_git: &|| {
            let said = git::version(go_on)?;
            version(&said).ok_or_else(|| failed("git does not say which version it is"))
        },
        look_up: &|host, port| look_up(host, port, go_on),
    };
    route_from(url, &here)
}

fn route_from(url: &Url, here: &Here) -> Result<Route, FetchError> {
    let host = url.host_str().unwrap_or_default();
    if public_address(url).is_err() {
        return Err(not_public(host));
    }
    // An empty one says that there is none. Git does not get to see those.
    let is_set = |name: &&str| (here.variable)(name).is_some_and(|proxy| !proxy.is_empty());
    if PROXIES.iter().any(|name| is_set(&name)) {
        return Ok(Route::Proxy);
    }
    if host.starts_with('[') || host.parse::<IpAddr>().is_ok() {
        return Ok(Route::AsWritten);
    }
    // Git would not find another name among what it is told, and look it up: one
    // that begins with a minus is taken for an order to forget it.
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    let begins = host.starts_with(|c: char| c.is_ascii_alphanumeric());
    if !begins || host.ends_with('.') || !host.chars().all(is_plain) {
        return Err(failed(format!(
            "{} is not a usual name of a server",
            quoted(host, 200)
        )));
    }
    if (here.version_of_git)()? < TOLD_WHERE {
        return Err(failed(format!(
            "this needs git {}.{} or newer, which can be kept to public addresses. The user can \
             install it with `lattice skill add`, which has no such limit",
            TOLD_WHERE.0, TOLD_WHERE.1
        )));
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let found = (here.look_up)(host, port)?;
    let addresses: Vec<String> = only_public(found)
        .ok_or_else(|| not_public(host))?
        .iter()
        .map(|address| match address {
            IpAddr::V4(address) => address.to_string(),
            IpAddr::V6(address) => format!("[{address}]"),
        })
        .collect();
    if addresses.is_empty() {
        let host = quoted(host, 200);
        return Err(failed(format!("nobody knows where {host} is")));
    }
    let addresses = addresses.join(",");
    Ok(Route::Direct(format!("{host}:{port}:{addresses}")))
}

fn not_public(host: &str) -> FetchError {
    failed(format!(
        "{} is this machine or on a private network, and a skill that you ask for can only come \
         from a public address. If the user wants this one, they can install it with `lattice \
         skill add`",
        quoted(host, 200)
    ))
}

/// The system can take long for this, and cannot be stopped. So it is left to
/// itself if nobody waits any more.
fn look_up(host: &str, port: u16, go_on: GoOn) -> Result<Vec<IpAddr>, FetchError> {
    let (tell, told) = channel();
    let asked = host.to_string();
    std::thread::spawn(move || {
        let found = (asked.as_str(), port).to_socket_addrs();
        let _ = tell.send(found.map(|found| found.map(|to| to.ip()).collect()));
    });
    loop {
        match told.recv_timeout(LOOK_AGAIN) {
            Ok(Ok(found)) => return Ok(found),
            Ok(Err(error)) => {
                let host = quoted(host, 200);
                return Err(failed(format!("cannot look up where {host} is: {error}")));
            }
            Err(RecvTimeoutError::Timeout) => go_on()?,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(failed("looking up the address stopped without a result"))
            }
        }
    }
}

/// Out of `git version 2.50.1 (Apple Git-155)`.
fn version(said: &str) -> Option<(u32, u32)> {
    let number = said.strip_prefix("git version ")?;
    let mut parts = number.split(|c: char| !c.is_ascii_digit());
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_of_git_is_read_from_what_it_says() {
        assert_eq!(
            version("git version 2.50.1 (Apple Git-155)\n"),
            Some((2, 50))
        );
        assert_eq!(version("git version 2.34.1\n"), Some((2, 34)));
        assert_eq!(version("git version 3.0-rc1"), Some((3, 0)));
        assert_eq!(version("something else"), None);
    }

    /// With these variables and this git, and a name that has these addresses.
    fn from(
        url: &str,
        variables: &[(&str, &str)],
        git: (u32, u32),
        addresses: &[&str],
    ) -> Result<Route, String> {
        let here = Here {
            variable: &|name| {
                let set = variables.iter().find(|(one, _)| *one == name);
                set.map(|(_, value)| value.into())
            },
            version_of_git: &|| Ok(git),
            look_up: &|_, _| Ok(addresses.iter().map(|to| to.parse().unwrap()).collect()),
        };
        route_from(&Url::parse(url).unwrap(), &here).map_err(|error| match error {
            FetchError::Failed(why) => why,
            FetchError::Cancelled => panic!("cancelled"),
        })
    }

    const NEW: (u32, u32) = TOLD_WHERE;
    const PUBLIC: &[&str] = &["93.184.215.14"];

    #[test]
    fn a_name_goes_to_the_addresses_that_were_looked_at() {
        let to = |url: &str, addresses: &[&str]| from(url, &[], NEW, addresses);
        assert_eq!(
            to(
                "https://Example.com/a",
                &["93.184.215.14", "2606:4700::1111"]
            ),
            Ok(Route::Direct(
                "example.com:443:93.184.215.14,[2606:4700::1111]".into()
            ))
        );
        let other_port = to("https://example.com:8443/a", PUBLIC);
        let told = Route::Direct("example.com:8443:93.184.215.14".into());
        assert_eq!(other_port, Ok(told));
        assert_eq!(to("https://8.8.8.8/a", &[]), Ok(Route::AsWritten));
        // Private, or that beside a public one
        for private in ["127.0.0.1", "10.0.0.7", "192.168.1.5", "169.254.169.254"] {
            for addresses in [vec![private], vec!["93.184.215.14", private]] {
                let refused = to("https://example.com/a", &addresses).unwrap_err();
                assert!(refused.contains("private network"), "{private}: {refused}");
            }
        }
        assert!(to("https://example.com/a", &["::1"]).is_err());
        let unknown = to("https://example.com/a", &[]).unwrap_err();
        assert!(unknown.contains("nobody knows"), "{unknown}");
    }

    /// What is told to git would be about another name, or an order to forget.
    #[test]
    fn a_name_that_git_reads_in_another_way_is_refused() {
        for host in [
            "-x.example.com",
            "example.com.",
            "_x.example.com",
            "a,b.com",
        ] {
            let refused = from(&format!("https://{host}/a"), &[], NEW, PUBLIC);
            assert!(refused.unwrap_err().contains("not a usual name"), "{host}");
        }
    }

    #[test]
    fn an_older_git_cannot_be_told() {
        let refused = from("https://example.com/a", &[], (2, 36), PUBLIC).unwrap_err();
        assert!(refused.contains("git 2.37 or newer"), "{refused}");
    }

    #[test]
    fn a_proxy_is_one_that_is_set_to_something() {
        let through = |variables: &[(&str, &str)]| {
            from("https://example.com/a", variables, NEW, PUBLIC).unwrap() == Route::Proxy
        };
        assert!(through(&[("ALL_PROXY", "socks5://p")]));
        assert!(through(&[("https_proxy", ""), ("HTTPS_PROXY", "http://p")]));
        assert!(!through(&[("https_proxy", ""), ("ALL_PROXY", "")]));
        assert!(!through(&[("http_proxy", "http://p")]));
        // What the address itself says is checked there, too
        let set = &[("https_proxy", "http://p")];
        assert!(from("https://localhost/a", set, NEW, PUBLIC).is_err());
    }
}
