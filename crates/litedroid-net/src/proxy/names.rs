//! Names are asked from a public server, through the proxy like everything else
//! (DNS over HTTPS, RFC 8484). The computer never hears them.

use std::net::Ipv4Addr;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::time::timeout;

use super::visit::{Stream, Url, exchange, open};
use super::{Proxy, ProxyError};

const PATIENCE: Duration = Duration::from_secs(12);
/// A connection that was silent for longer may be dead already.
const FRESH: Duration = Duration::from_secs(50);
/// How long one that is used again may take before a new one is made.
const QUICK: Duration = Duration::from_secs(3);
const KEPT: usize = 4;
/// Where the questions of a message begin.
const HEAD: usize = 12;

pub(crate) struct Names {
    server: Url,
    kept: Mutex<Vec<(Box<dyn Stream>, Instant)>>,
}

impl Names {
    pub fn at(server: &str) -> Option<Self> {
        Some(Self { server: Url::parse(server)?, kept: Mutex::default() })
    }

    /// Pass on a DNS message as it is, and bring back the answer.
    pub async fn ask(&self, proxy: &Proxy, question: &[u8]) -> Result<Vec<u8>, ProxyError> {
        if question.len() < HEAD {
            return Err(ProxyError::Useless("that is no question".into()));
        }
        // Servers want zero for the number of the question.
        let plain = [&[0, 0], &question[2..]].concat();
        let kind = "Content-Type: application/dns-message\r\n";
        let more = format!("{kind}Content-Length: {}\r\n", plain.len());
        let request = self.server.request("POST", &more, &plain);
        let mut answer = timeout(PATIENCE, self.send(proxy, &request))
            .await
            .unwrap_or(Err(ProxyError::Silent))?;
        if answer.len() < HEAD {
            return Err(ProxyError::Useless("a server for names said something else".into()));
        }
        answer[..2].copy_from_slice(&question[..2]);
        Ok(answer)
    }

    async fn send(&self, proxy: &Proxy, request: &[u8]) -> Result<Vec<u8>, ProxyError> {
        loop {
            // A statement of its own, or the lock would be held in the loop.
            let old = self.kept().pop();
            let Some((mut stream, since)) = old else { break };
            if since.elapsed() < FRESH
                && let Ok(Ok(answer)) = timeout(QUICK, exchange(&mut stream, request)).await
            {
                self.keep(stream);
                return Ok(answer);
            }
        }
        let mut stream = open(proxy, &self.server).await?;
        let answer = exchange(&mut stream, request).await?;
        self.keep(stream);
        Ok(answer)
    }

    fn keep(&self, stream: Box<dyn Stream>) {
        let mut kept = self.kept();
        if kept.len() < KEPT {
            kept.push((stream, Instant::now()));
        }
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, Vec<(Box<dyn Stream>, Instant)>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// For the IPv4 address of a name.
pub(crate) fn question(name: &str) -> Vec<u8> {
    let mut message = vec![0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for part in name.split('.') {
        message.push(part.len() as u8);
        message.extend(part.as_bytes());
    }
    message.extend([0, 0, 1, 0, 1]);
    message
}

/// The first IPv4 address of an answer.
pub(super) fn first_address(message: &[u8]) -> Option<Ipv4Addr> {
    let number = |at: usize| Some(u16::from_be_bytes([*message.get(at)?, *message.get(at + 1)?]));
    let after_name = |mut at: usize| loop {
        match *message.get(at)? {
            0 => return Some(at + 1),
            0xc0.. => return Some(at + 2),
            length => at += 1 + usize::from(length),
        }
    };
    let mut at = HEAD;
    for _ in 0..number(4)? {
        at = after_name(at)? + 4;
    }
    for _ in 0..number(6)? {
        at = after_name(at)?;
        let (kind, length) = (number(at)?, usize::from(number(at + 8)?));
        let data = message.get(at + 10..at + 10 + length)?;
        if let (1, &[a, b, c, d]) = (kind, data) {
            return Some(Ipv4Addr::new(a, b, c, d));
        }
        at += 10 + length;
    }
    None
}

/// The name a message asks for first.
pub(crate) fn name(question: &[u8]) -> Option<String> {
    let (mut name, mut at) = (String::new(), HEAD);
    loop {
        let length = usize::from(*question.get(at)?);
        if length == 0 {
            return Some(name);
        }
        let part = question.get(at + 1..at + 1 + length)?;
        if !name.is_empty() {
            name.push('.');
        }
        name.extend(part.iter().map(|byte| char::from(byte.to_ascii_lowercase())));
        at += 1 + length;
    }
}

/// What to say when there is no such name.
pub(crate) fn unknown(question: &[u8]) -> Option<Vec<u8>> {
    let mut answer = failure(question)?;
    answer[3] = 0x83;
    Some(answer)
}

/// What to say when nobody answered: apps then stop waiting.
pub(crate) fn failure(question: &[u8]) -> Option<Vec<u8>> {
    let mut answer = question.get(..HEAD)?.to_vec();
    // An answer, with the wish for recursion as it was, and "server failed".
    answer[2] = 0x80 | (question[2] & 0x79);
    answer[3] = 0x82;
    answer[6..].fill(0);
    let end = question[HEAD..].iter().position(|byte| *byte == 0)? + HEAD + 5;
    answer[4..6].copy_from_slice(&[0, 1]);
    answer.extend(question.get(HEAD..end)?);
    Some(answer)
}

/// Only the head and the question, with the sign that there is more: the phone
/// asks again over TCP.
pub(crate) fn cut(answer: &[u8]) -> Option<Vec<u8>> {
    let mut short = failure(answer)?;
    short[2] = answer[2] | 0x82;
    short[3] = answer[3];
    Some(short)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::tests_of_proxies::{self as fake, proxy};

    #[tokio::test]
    async fn asks_through_the_proxy_and_keeps_the_connection() {
        let server = fake::Site::dns().await;
        for kind in ["socks5", "http"] {
            let (proxy, seen) = proxy(kind, None).await;
            let names = Names::at(&server).unwrap();
            for number in 1..=3 {
                let mut asked = question("example.com");
                asked[1] = number;
                let answer = names.ask(&proxy, &asked).await.unwrap();
                assert_eq!(answer[..2], [0, number]);
                assert_eq!(first_address(&answer), Some(Ipv4Addr::new(192, 0, 2, 1)));
            }
            assert_eq!(seen.lock().unwrap().len(), 1, "{kind}");
        }
    }

    #[test]
    fn says_that_it_failed_or_that_there_is_more() {
        let mut asked = question("example.com");
        asked[..2].copy_from_slice(&[7, 8]);
        let failed = failure(&asked).unwrap();
        assert_eq!(failed[..8], [7, 8, 0x81, 0x82, 0, 1, 0, 0]);
        assert_eq!(failed[12..], asked[12..]);
        let mut long = asked.clone();
        long[2..4].copy_from_slice(&[0x81, 0x80]);
        long.extend([0; 2000]);
        assert_eq!(cut(&long).unwrap()[..4], [7, 8, 0x83, 0x80]);
        assert_eq!(cut(&long).unwrap().len(), asked.len());
        assert_eq!(failure(&[0; 5]), None);
    }
}
