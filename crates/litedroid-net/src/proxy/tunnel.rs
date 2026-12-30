//! A connection through a proxy: SOCKS5 (RFC 1928 and 1929) or HTTP `CONNECT`.
//!
//! There is no other way out: whatever goes wrong here is an error.

use std::io;
use std::net::Ipv4Addr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep_until, timeout};

use super::{Kind, Proxy, ProxyError};

/// For the connection with the proxy and all it has to say before the data.
const HANDSHAKE: Duration = Duration::from_secs(15);
/// A router on the way forgets a silent connection within minutes, and nobody
/// learns about it.
const KEEP_ALIVE: Duration = Duration::from_secs(45);
/// How long one side may be silent after the other one has finished.
const HALF_OPEN: Duration = Duration::from_secs(60);
const LONGEST_HEAD: usize = 8 * 1024;
const PIECE: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    /// Only the proxy looks it up, never this computer.
    Name(String),
    Address(Ipv4Addr),
}

pub(crate) async fn connect(
    proxy: &Proxy,
    target: &Target,
    port: u16,
) -> Result<TcpStream, ProxyError> {
    let work = async {
        let place = (proxy.host.trim_matches(['[', ']']), proxy.port);
        let unreachable = |error: io::Error| ProxyError::Unreachable(error.kind().to_string());
        let mut stream = TcpStream::connect(place).await.map_err(unreachable)?;
        // Without these two everything is only slower.
        let _ = stream.set_nodelay(true);
        let alive = socket2::TcpKeepalive::new().with_time(KEEP_ALIVE).with_interval(KEEP_ALIVE);
        let _ = socket2::SockRef::from(&stream).set_tcp_keepalive(&alive);
        let done = match proxy.kind {
            Kind::Socks5 => socks5(&mut stream, proxy, target, port).await,
            Kind::Http => http(&mut stream, proxy, target, port).await,
        };
        done.map(|()| stream)
    };
    timeout(HANDSHAKE, work).await.unwrap_or(Err(ProxyError::Silent))
}

async fn socks5(
    stream: &mut TcpStream,
    proxy: &Proxy,
    target: &Target,
    port: u16,
) -> Result<(), ProxyError> {
    let foreign = |_| ProxyError::Foreign("a SOCKS5 proxy");
    // With a login only that is offered: a proxy that needs none would use us
    // without saying that the login is wrong.
    let method = if proxy.login.is_some() { 2 } else { 0 };
    stream.write_all(&[5, 1, method]).await.map_err(foreign)?;
    let mut answer = [0; 2];
    stream.read_exact(&mut answer).await.map_err(foreign)?;
    match (answer, &proxy.login) {
        ([5, 0], None) => {}
        ([5, 2], Some((user, password))) => {
            let mut login = vec![1];
            for text in [user, password] {
                // Not longer than 255, see `Proxy::from_str`.
                login.push(text.len() as u8);
                login.extend(text.as_bytes());
            }
            stream.write_all(&login).await.map_err(foreign)?;
            stream.read_exact(&mut answer).await.map_err(|_| ProxyError::Login)?;
            if answer[1] != 0 {
                return Err(ProxyError::Login);
            }
        }
        ([5, 0xff], _) => return Err(ProxyError::Login),
        _ => return Err(ProxyError::Foreign("a SOCKS5 proxy")),
    }
    let mut request = vec![5, 1, 0];
    match target {
        Target::Address(address) => request.extend([&[1][..], &address.octets()].concat()),
        Target::Name(name) => {
            request.extend([&[3, name.len() as u8][..], name.as_bytes()].concat())
        }
    }
    request.extend(port.to_be_bytes());
    stream.write_all(&request).await.map_err(foreign)?;
    let mut head = [0; 4];
    stream.read_exact(&mut head).await.map_err(foreign)?;
    if head[0] != 5 {
        return Err(ProxyError::Foreign("a SOCKS5 proxy"));
    }
    if head[1] != 0 {
        return Err(ProxyError::Refused(format!("SOCKS5 answer {}", head[1])));
    }
    let length = match head[3] {
        1 => 4,
        4 => 16,
        3 => usize::from(stream.read_u8().await.map_err(foreign)?),
        _ => return Err(ProxyError::Foreign("a SOCKS5 proxy")),
    };
    stream.read_exact(&mut vec![0; length + 2]).await.map_err(foreign)?;
    Ok(())
}

async fn http(
    stream: &mut TcpStream,
    proxy: &Proxy,
    target: &Target,
    port: u16,
) -> Result<(), ProxyError> {
    let foreign = |_| ProxyError::Foreign("an HTTP proxy");
    let place = match target {
        Target::Address(address) => format!("{address}:{port}"),
        Target::Name(name) => format!("{name}:{port}"),
    };
    let login = proxy.login.as_ref().map_or(String::new(), |(user, password)| {
        let both = base64(format!("{user}:{password}").as_bytes());
        format!("Proxy-Authorization: Basic {both}\r\n")
    });
    let request = format!("CONNECT {place} HTTP/1.1\r\nHost: {place}\r\n{login}\r\n");
    stream.write_all(request.as_bytes()).await.map_err(foreign)?;
    // One by one: what follows belongs to the connection already.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= LONGEST_HEAD {
            return Err(ProxyError::Foreign("an HTTP proxy"));
        }
        head.push(stream.read_u8().await.map_err(foreign)?);
    }
    match status(&head) {
        Some(200..300) => Ok(()),
        Some(407) => Err(ProxyError::Login),
        Some(code) => Err(ProxyError::Refused(format!("HTTP {code}"))),
        None => Err(ProxyError::Foreign("an HTTP proxy")),
    }
}

/// From the first line of an answer.
pub(super) fn status(head: &[u8]) -> Option<u16> {
    let rest = head.strip_prefix(b"HTTP/1.")?;
    let code = rest.get(2..5)?;
    std::str::from_utf8(code).ok()?.parse().ok()
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for part in bytes.chunks(3) {
        let whole = part.iter().fold(0, |sum, byte| sum << 8 | u32::from(*byte));
        let whole = whole << (8 * (3 - part.len()));
        for place in 0..4 {
            let letter = LETTERS[(whole >> (18 - 6 * place)) as usize & 63];
            text.push(if place > part.len() { '=' } else { char::from(letter) });
        }
    }
    text
}

/// Pass everything on both ways until both sides have finished or one breaks.
pub(crate) async fn join(
    one: impl AsyncRead + AsyncWrite,
    other: impl AsyncRead + AsyncWrite,
) -> io::Result<()> {
    let last = Mutex::new(Instant::now());
    let last_word = || *last.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (one, other) = (tokio::io::split(one), tokio::io::split(other));
    let there = pump(one.0, other.1, &last);
    let back = pump(other.0, one.1, &last);
    tokio::pin!(there, back);
    let (mut sent, mut received) = (false, false);
    while !(sent && received) {
        tokio::select! {
            done = &mut there, if !sent => { done?; sent = true; }
            done = &mut back, if !received => { done?; received = true; }
            () = sleep_until((last_word() + HALF_OPEN).into()), if sent || received => {
                if last_word().elapsed() >= HALF_OPEN {
                    break;
                }
            }
        }
    }
    Ok(())
}

async fn pump(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    last: &Mutex<Instant>,
) -> io::Result<()> {
    let mut piece = vec![0; PIECE];
    loop {
        let length = from.read(&mut piece).await?;
        *last.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();
        if length == 0 {
            return to.shutdown().await;
        }
        to.write_all(&piece[..length]).await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_login_for_http() {
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("user:p@ss", "dXNlcjpwQHNz"),
        ] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
    }

    #[test]
    fn reads_the_first_line() {
        assert_eq!(status(b"HTTP/1.0 200 Connection established\r\n\r\n"), Some(200));
        assert_eq!(status(b"HTTP/1.1 407\r\n\r\n"), Some(407));
        assert_eq!(status(b"SSH-2.0 200"), None);
    }
}
