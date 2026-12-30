//! The proxy all connections of a phone go through.
//!
//! Handshakes, names and the look at the other end come from the manager of
//! Marlin, the browser of the same owner.

mod names;
#[cfg(test)]
pub(crate) mod tests_of_proxies;
mod tunnel;
mod visit;

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(test)]
pub(crate) use names::question;
pub(crate) use names::{Names, cut, failure, name, unknown};
pub(crate) use tunnel::{Target, connect, join};
pub use visit::{Exit, Site, look};

/// Its address, and what it wants to know.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Proxy {
    kind: Kind,
    /// A name or an address, `[…]` around one of IPv6.
    host: String,
    port: u16,
    login: Option<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Http,
    Socks5,
}

/// Why nothing came through a proxy. Never says the password.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProxyError {
    #[error("not a proxy: {0}; write it like socks5://user:password@host:port")]
    Address(&'static str),
    #[error("the proxy cannot be reached: {0}")]
    Unreachable(String),
    #[error("the proxy did not answer in time")]
    Silent,
    #[error("the proxy refused the user name or the password")]
    Login,
    #[error("the proxy refused the connection ({0})")]
    Refused(String),
    #[error("the proxy answered something else, is it really {0}?")]
    Foreign(&'static str),
    #[error("the proxy works, but {0}")]
    Useless(String),
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Socks5 => "socks5",
        }
    }
}

impl FromStr for Proxy {
    type Err = ProxyError;

    /// `socks5://user:password@host:port`, or `host:port:user:password` as
    /// sellers write it. Without a scheme it is an HTTP proxy.
    fn from_str(text: &str) -> Result<Self, ProxyError> {
        let bad = |why| Err(ProxyError::Address(why));
        let text = text.trim();
        if text.is_empty() || text.len() > 1000 {
            return bad("it is empty or too long");
        }
        if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return bad("there is a space in it");
        }
        let (scheme, rest) = text.split_once("://").unwrap_or(("http", text));
        let kind = match scheme.to_ascii_lowercase().as_str() {
            "http" => Kind::Http,
            "socks5" | "socks5h" => Kind::Socks5,
            _ => return bad("only http and socks5 are known"),
        };
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        let (place, login) = match rest.rsplit_once('@') {
            Some((login, place)) => {
                let (user, password) = login.split_once(':').unwrap_or((login, ""));
                let (Some(user), Some(password)) = (decoded(user), decoded(password)) else {
                    return bad("a % in the login has to be written as %25");
                };
                (place, Some((user, password)))
            }
            None => (rest, None),
        };
        // The colons of an IPv6 address are inside of its brackets.
        let end = if place.starts_with('[') { place.find(']').unwrap_or(0) } else { 0 };
        let Some(colon) = place[end..].find(':').map(|at| end + at) else {
            return bad("it has no port");
        };
        let (host, tail) = (&place[..colon], &place[colon + 1..]);
        let (port, login) = match (tail.split_once(':'), login) {
            (None, login) => (tail, login),
            (Some((port, own)), None) => {
                let Some((user, password)) = own.split_once(':') else {
                    return bad("it has a user name without a password");
                };
                (port, Some((user.to_string(), password.to_string())))
            }
            (Some(_), Some(_)) => return bad("there are too many colons in it"),
        };
        let Some(port) = port.parse().ok().filter(|port| *port != 0) else {
            return bad("the port is not a number from 1 to 65535");
        };
        if !is_host(host) {
            return bad("the host is neither a name nor an address");
        }
        let login = login.filter(|(user, password)| !user.is_empty() || !password.is_empty());
        if login.iter().any(|(user, password)| user.len() > 255 || password.len() > 255) {
            return bad("the login is too long");
        }
        Ok(Self { kind, host: host.to_string(), port, login })
    }
}

fn is_host(host: &str) -> bool {
    if let Some(inner) = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')) {
        return inner.parse::<std::net::Ipv6Addr>().is_ok();
    }
    !host.is_empty()
        && host.len() <= 253
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn decoded(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        if byte == b'%' {
            let mut digit = || char::from(rest.next()?).to_digit(16);
            bytes.push((digit()? * 16 + digit()?) as u8);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

fn encoded(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=".contains(&b);
    let one = |b| if plain(b) { char::from(b).to_string() } else { format!("%{b:02X}") };
    text.bytes().map(one).collect()
}

/// The whole address, with the password: people copy it from here.
impl fmt::Display for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}://", self.kind.name())?;
        if let Some((user, password)) = &self.login {
            write!(f, "{}:{}@", encoded(user), encoded(password))?;
        }
        write!(f, "{}:{}", self.host, self.port)
    }
}

/// Goes into logs, so without the login.
impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}://{}:{}", self.kind.name(), self.host, self.port)
    }
}

impl TryFrom<String> for Proxy {
    type Error = ProxyError;

    fn try_from(text: String) -> Result<Self, ProxyError> {
        text.parse()
    }
}

impl From<Proxy> for String {
    fn from(proxy: Proxy) -> Self {
        proxy.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_sellers_write() {
        for (text, same) in [
            ("socks5://u:p@1.2.3.4:1080", "socks5://u:p@1.2.3.4:1080"),
            ("SOCKS5h://1.2.3.4:1080/", "socks5://1.2.3.4:1080"),
            ("proxy.example:8080", "http://proxy.example:8080"),
            ("proxy.example:8080:user:p@ss:word", "http://proxy.example:8080"),
            (" http://a%40b:p%3Aw@[2001:db8::1]:3128 ", "http://a%40b:p%3Aw@[2001:db8::1]:3128"),
            ("socks5://h:1:user:pa%ss", "socks5://user:pa%25ss@h:1"),
        ] {
            let read = text.parse::<Proxy>();
            // The third one has an `@` in its password, which only works encoded.
            if text.contains("p@ss") {
                assert!(read.is_err(), "{read:?}");
                continue;
            }
            let read = read.unwrap();
            assert_eq!(read.to_string(), same);
            assert_eq!(same.parse::<Proxy>().unwrap(), read);
        }
    }

    #[test]
    fn refuses_what_is_no_proxy() {
        for text in [
            "",
            "host",
            "host:0",
            "host:70000",
            "https://host:1",
            "host:1:user",
            "a b:1",
            "ho/st:1",
            "[::1:1",
            "u%zz:p@host:1",
            "u:p@host:1:x:y",
        ] {
            assert!(text.parse::<Proxy>().is_err(), "{text}");
        }
    }

    #[test]
    fn a_log_never_has_the_login() {
        let proxy: Proxy = "socks5://name:secret@host:1".parse().unwrap();
        assert_eq!(format!("{proxy:?}"), "socks5://host:1");
        assert_eq!(serde_json::to_string(&proxy).unwrap(), "\"socks5://name:secret@host:1\"");
    }
}
