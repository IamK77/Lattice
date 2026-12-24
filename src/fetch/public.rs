//! Keeps git on the public network, for an address that the model chose.
//!
//! Git looks a name up by itself, and could get another answer than the one that
//! was looked at. So it is told where to connect. A proxy looks names up in its
//! own way: then only what the address says can be checked, as with `Fetch`, and
//! git has to go through the proxy for all of it.

use std::net::{IpAddr, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::Duration;

use reqwest::Url;

use super::copy::GoOn;
use super::{failed, quoted, FetchError};
use crate::components::net_tools::{only_public, public_address};

/// What the proxy of an `https://` address is taken from.
const PROXIES: &[&str] = &["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"];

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

/// Look up where `url` leads, and refuse what is not public.
pub(super) fn route(url: &Url, go_on: GoOn) -> Result<Route, FetchError> {
    let host = url.host_str().unwrap_or_default();
    if public_address(url).is_err() {
        return Err(not_public(host));
    }
    let has_proxy = |name: &str| std::env::var_os(name).is_some_and(|proxy| !proxy.is_empty());
    if PROXIES.iter().any(|name| has_proxy(name)) {
        return Ok(Route::Proxy);
    }
    if host.starts_with('[') || host.parse::<IpAddr>().is_ok() {
        return Ok(Route::AsWritten);
    }
    // Git would take it for another name than the one that it is told of
    if host.ends_with('.') {
        return Err(failed(
            "the name in the address ends with a dot. Leave it out",
        ));
    }
    if version_of_git()? < TOLD_WHERE {
        return Err(failed(format!(
            "this needs git {}.{} or newer, which can be kept to public addresses. The user can \
             install it with `lattice skill add`, which has no such limit",
            TOLD_WHERE.0, TOLD_WHERE.1
        )));
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let found = look_up(host, port, go_on)?;
    let addresses: Vec<String> = only_public(found)
        .ok_or_else(|| not_public(host))?
        .iter()
        .map(|address| match address {
            IpAddr::V4(address) => address.to_string(),
            IpAddr::V6(address) => format!("[{address}]"),
        })
        .collect();
    if addresses.is_empty() {
        return Err(failed(format!(
            "nobody knows where {} is",
            quoted(host, 200)
        )));
    }
    Ok(Route::Direct(format!(
        "{host}:{port}:{}",
        addresses.join(",")
    )))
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

fn version_of_git() -> Result<(u32, u32), FetchError> {
    let said = Command::new("git")
        .arg("version")
        .current_dir("/")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| failed(format!("cannot run git: {error}")))?;
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    version(&said).ok_or_else(|| failed("git does not say which version it is"))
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
        assert!((2, 34) < TOLD_WHERE && (3, 0) > TOLD_WHERE);
    }
}
