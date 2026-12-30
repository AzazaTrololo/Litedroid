//! A network card of a phone whose connections go through a proxy.
//!
//! Nothing here opens a connection but `proxy::connect`, so the address of this
//! computer cannot get out: what does not fit through the proxy is refused.

use std::io;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedReadHalf;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::time::sleep;

use crate::downloads;
use crate::proxy::{self, Names, Proxy, ProxyError, Target};
use crate::router::{self, Router, Udp};
use crate::stack::{Flow, Knock, Stack, Stream};

const DNS: u16 = 53;
/// A phone has some dozens; an app that wants more of them is broken.
const MOST_CONNECTIONS: usize = 512;
/// Longer answers do not fit into one frame.
const LONGEST_DATAGRAM: usize = 1400;
const LONGEST_FRAME: usize = 64 * 1024;
const NOTE_EVERY: Duration = Duration::from_secs(60);

/// The only way out for a phone.
pub(crate) struct Way {
    proxy: Proxy,
    names: Names,
    saving: bool,
    noted: Mutex<Option<Instant>>,
}

impl Way {
    pub fn new(proxy: Proxy, names: Names, saving: bool) -> Self {
        Self { proxy, names, saving, noted: Mutex::default() }
    }

    /// Into the log, but not for each of a hundred connections.
    fn note(&self, error: &ProxyError) {
        let mut noted = self.noted.lock().unwrap_or_else(PoisonError::into_inner);
        if noted.is_none_or(|last| last.elapsed() > NOTE_EVERY) {
            eprintln!("{error}");
            *noted = Some(Instant::now());
        }
    }

    async fn ask(&self, question: &[u8]) -> Option<Vec<u8>> {
        if self.saving && downloads::is_one(question) {
            return proxy::unknown(question);
        }
        match self.names.ask(&self.proxy, question).await {
            Ok(answer) => Some(answer),
            Err(error) => {
                self.note(&error);
                proxy::failure(question)
            }
        }
    }
}

pub(crate) struct Card {
    way: Arc<Way>,
    stack: Arc<Stack>,
    router: Router,
    own: Vec<Ipv4Addr>,
}

impl Card {
    /// The computer has these addresses in the network of the phone; the first
    /// one is the gateway.
    pub fn new(way: Arc<Way>, own: Vec<Ipv4Addr>) -> Self {
        let stack = Arc::new(Stack::new(router::mac(own[0]), own[0], &own[1..]));
        Self { way, stack, router: Router::at(own[0]), own }
    }

    /// Serve the phone until its engine closes.
    pub async fn serve(self, engine: TcpStream) -> io::Result<()> {
        let (reader, mut writer) = engine.into_split();
        let (sender, mut frames) = mpsc::channel(512);
        let (answer, mut answers) = mpsc::unbounded_channel();
        tokio::spawn(read(reader, sender));
        let (mut came, mut out) = (Vec::new(), Vec::new());
        loop {
            let (more, wait) = self.stack.turn();
            for frame in more {
                pack(&mut out, &frame);
            }
            if !out.is_empty() {
                writer.write_all(&out).await?;
                out.clear();
            }
            tokio::select! {
                count = frames.recv_many(&mut came, 64) => {
                    if count == 0 {
                        return Ok(());
                    }
                    for frame in came.drain(..) {
                        self.said_by_phone(frame, &answer);
                    }
                }
                Some(frame) = answers.recv() => pack(&mut out, &frame),
                () = self.stack.stirred.notified() => {}
                () = sleep(wait.unwrap_or(NOTE_EVERY)) => {}
            }
        }
    }

    fn said_by_phone(&self, frame: Vec<u8>, answer: &UnboundedSender<Vec<u8>>) {
        // The receiver lives as long as `serve`, which calls this.
        let tell = |frame: Option<Vec<u8>>| drop(frame.map(|frame| answer.send(frame)));
        if let Some(asked) = router::arp(&frame) {
            // Android also asks whether its own address is taken. Its answers
            // matter: resumed, it knows us and says who it is only when asked.
            if self.own.contains(&asked) {
                self.stack.take(frame);
            }
        } else if let Some((flow, opens)) = router::tcp(&frame) {
            match if opens { self.stack.knock(flow) } else { Knock::Known } {
                Knock::New => {
                    let (way, stack) = (Arc::clone(&self.way), Arc::clone(&self.stack));
                    tokio::spawn(open(way, stack, flow, frame));
                }
                Knock::Again => {}
                Knock::Known => self.stack.take(frame),
            }
        } else if let Some(datagram) = Udp::of(&frame) {
            if datagram.to.port() == 67 {
                tell(self.router.lease(&frame));
            } else if datagram.to.port() == DNS {
                let (way, answer) = (Arc::clone(&self.way), answer.clone());
                let question = datagram.body.to_vec();
                tokio::spawn(async move {
                    let Some(said) = way.ask(&question).await else { return };
                    let fits = said.len() <= LONGEST_DATAGRAM;
                    let said = if fits { Some(said) } else { proxy::cut(&said) };
                    if let Some(said) = said {
                        let _ = answer.send(router::answer(&frame, &said));
                    }
                });
            } else if !datagram.to.ip().is_multicast() && !datagram.to.ip().is_broadcast() {
                // Apps that prefer UDP, as Chrome does, take TCP at once then.
                // A call that asks a server for its address (STUN) hears nothing
                // either: an answer of our own would be a lie easy to notice.
                tell(Some(router::unreachable(&frame)));
            }
        }
    }
}

/// As the engine wants it: the length first.
fn pack(out: &mut Vec<u8>, frame: &[u8]) {
    out.extend((frame.len() as u32).to_be_bytes());
    out.extend(frame);
}

async fn read(mut engine: OwnedReadHalf, frames: mpsc::Sender<Vec<u8>>) {
    while let Ok(length) = engine.read_u32().await {
        let mut frame = vec![0; length as usize];
        if length as usize > LONGEST_FRAME
            || engine.read_exact(&mut frame).await.is_err()
            || frames.send(frame).await.is_err()
        {
            break;
        }
    }
}

/// The phone hears about its connection only when the proxy has opened it.
async fn open(way: Arc<Way>, stack: Arc<Stack>, flow: Flow, first: Vec<u8>) {
    if flow.server.port() == DNS {
        if let Ok(phone) = stack.accept(flow, first) {
            let _ = answer_names(&way, phone).await;
        }
        return;
    }
    // Nothing at home can be reached: that would be the home of the proxy.
    if !is_public(*flow.server.ip()) || stack.count() > MOST_CONNECTIONS {
        return stack.refuse(flow, first);
    }
    let target = Target::Address(*flow.server.ip());
    match proxy::connect(&way.proxy, &target, flow.server.port()).await {
        Ok(server) => {
            if let Ok(phone) = stack.accept(flow, first) {
                let _ = proxy::join(phone, server).await;
            }
        }
        Err(error) => {
            // A site that is down is nothing special.
            if !matches!(error, ProxyError::Refused(_)) {
                way.note(&error);
            }
            stack.refuse(flow, first);
        }
    }
}

/// Long answers are asked for over TCP, each with its length in front.
async fn answer_names(way: &Way, mut phone: Stream) -> io::Result<()> {
    loop {
        let mut question = vec![0; usize::from(phone.read_u16().await?)];
        phone.read_exact(&mut question).await?;
        let Some(answer) = way.ask(&question).await else { return Ok(()) };
        phone.write_all(&[&(answer.len() as u16).to_be_bytes()[..], &answer].concat()).await?;
    }
}

fn is_public(address: Ipv4Addr) -> bool {
    let [a, b, ..] = address.octets();
    let shared = a == 100 && b & 0xc0 == 64;
    !(a == 0
        || a >= 224
        || shared
        || address.is_private()
        || address.is_loopback()
        || address.is_link_local())
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddrV4;

    use super::*;
    use crate::proxy::tests_of_proxies::{Seen, Site, proxy};
    use crate::stack::Phone;
    use tokio::net::TcpListener;

    const GATEWAY: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);

    /// A phone whose card is served, and where the proxy was asked to go.
    async fn phone() -> (Phone, Seen) {
        let (proxy, seen) = proxy("socks5", Some(("user", "secret"))).await;
        (behind(proxy).await, seen)
    }

    async fn behind(proxy: Proxy) -> Phone {
        with(proxy, false).await
    }

    async fn with(proxy: Proxy, saving: bool) -> Phone {
        let names = Names::at(&Site::dns().await).unwrap();
        let way = Arc::new(Way::new(proxy, names, saving));
        let engine = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = engine.local_addr().unwrap();
        tokio::spawn(async move {
            let line = TcpStream::connect(address).await.unwrap();
            let others = vec![GATEWAY, Ipv4Addr::new(192, 168, 1, 3)];
            Card::new(way, others).serve(line).await.unwrap();
        });
        Phone::at(Ipv4Addr::new(192, 168, 1, 23), GATEWAY, engine.accept().await.unwrap().0)
    }

    /// A server that sends back what it gets, on some port of this computer.
    async fn echo() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (mut from, mut to) = client.into_split();
                    tokio::io::copy(&mut from, &mut to).await
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn connections_go_through_the_proxy_and_lose_nothing() {
        let (mut phone, seen) = phone().await;
        let port = echo().await;
        let sent: Vec<u8> = (0..3_000_000u32).map(|n| (n % 251) as u8).collect();
        let server = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 9), port);
        let got = phone.talk(server, &sent).await.unwrap();
        assert!(got == sent, "{} of {} bytes", got.len(), sent.len());
        assert_eq!(*seen.lock().unwrap(), [server.to_string()]);
    }

    #[tokio::test]
    async fn a_resumed_phone_has_the_network_at_once() {
        let (mut phone, _) = phone().await;
        phone.knows_the_gateway();
        let server = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 9), echo().await);
        let talk = tokio::time::timeout(Duration::from_secs(3), phone.talk(server, b"hello"));
        assert_eq!(talk.await.expect("no answer in time").as_deref(), Some(&b"hello"[..]));
    }

    #[tokio::test]
    async fn what_the_proxy_refuses_is_refused() {
        let (mut phone, seen) = phone().await;
        for server in ["198.51.100.9:1", "10.0.0.5:80", "192.168.1.1:853", "127.0.0.1:80"] {
            assert_eq!(phone.talk(server.parse().unwrap(), b"hello").await, None, "{server}");
        }
        // The other three never left.
        assert_eq!(*seen.lock().unwrap(), ["198.51.100.9:1"]);
    }

    #[tokio::test]
    async fn a_phone_that_saves_does_not_find_the_downloads_of_google() {
        let (proxy, _) = proxy("socks5", Some(("user", "secret"))).await;
        for saving in [true, false] {
            let mut phone = with(proxy.clone(), saving).await;
            let mut says = async |name: &str| {
                let names = SocketAddrV4::new(GATEWAY, DNS);
                phone.ask(names, &proxy::question(name)).await.unwrap()[3] & 15
            };
            assert_eq!(says("dl.google.com").await, if saving { 3 } else { 0 }, "no such name");
            assert_eq!(says("example.com").await, 0);
        }
    }

    #[tokio::test]
    async fn without_the_proxy_there_is_no_way_out() {
        let gone = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let mut phone = behind(format!("socks5://{gone}").parse().unwrap()).await;
        // Both the site and the server for names could be reached directly.
        let site = SocketAddrV4::new(Ipv4Addr::LOCALHOST, echo().await);
        for server in [site, SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 9), site.port())] {
            assert_eq!(phone.talk(server, b"hello").await, None, "{server}");
        }
        let question = [&[9, 9, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1, b'a', 0, 0, 1, 0, 1][..]].concat();
        let answer = phone.ask("8.8.8.8:53".parse().unwrap(), &question).await.unwrap();
        // "Server failure", and no address.
        assert_eq!((answer[3] & 15, &answer[6..8]), (2, &[0, 0][..]));
    }

    #[tokio::test]
    async fn datagrams_never_leave() {
        let (mut phone, seen) = phone().await;
        let names = "8.8.8.8:53".parse().unwrap();
        let question = [&[9, 9, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1, b'a', 0, 0, 1, 0, 1][..]].concat();
        let answer = phone.ask(names, &question).await.unwrap();
        assert_eq!((&answer[..2], &answer[answer.len() - 4..]), (&[9, 9][..], &[192, 0, 2, 1][..]));
        // Only the server for names was asked, through the proxy.
        assert_eq!(seen.lock().unwrap().len(), 1);

        let stun = [&[0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42][..], &[7; 12]].concat();
        assert_eq!(phone.ask("74.125.250.129:19302".parse().unwrap(), &stun).await, None);
        assert_eq!(phone.ask("198.51.100.9:443".parse().unwrap(), b"quic").await, None);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn knows_addresses_at_home() {
        for home in ["10.1.1.1", "127.0.0.1", "192.168.1.1", "169.254.1.1", "100.64.0.1", "0.0.0.0"]
        {
            assert!(!is_public(home.parse().unwrap()), "{home}");
        }
        for far in ["8.8.8.8", "100.128.0.1", "172.32.0.1", "223.255.255.1"] {
            assert!(is_public(far.parse().unwrap()), "{far}");
        }
    }
}
