//! The other end of every TCP connection a phone opens.
//!
//! Android believes that it talks with a server. It talks with this, and what
//! it says goes on through a proxy.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, Checksum, Device, DeviceCapabilities, Medium};
use smoltcp::socket::tcp::{Socket, SocketBuffer, State};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, IpCidr, IpListenEndpoint};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::Notify;

/// What may be on its way to the phone in one connection, and from it.
const TO_PHONE: usize = 256 * 1024;
const FROM_PHONE: usize = 128 * 1024;
const LONGEST_FRAME: usize = 1514;

/// Both ends of a connection, as the phone sees them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Flow {
    pub phone: SocketAddrV4,
    pub server: SocketAddrV4,
}

/// What to do with the first frame of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Knock {
    /// Somebody has to `accept` or `refuse` it.
    New,
    /// The phone asks again while this is being decided.
    Again,
    /// It belongs to a connection that is there.
    Known,
}

pub(crate) struct Stack {
    core: Mutex<Core>,
    /// Somebody has given or taken data, so there may be frames to send.
    pub stirred: Notify,
}

struct Core {
    interface: Interface,
    sockets: SocketSet<'static>,
    wire: Wire,
    connections: HashMap<Flow, Connection>,
    waiting: HashSet<Flow>,
    begun: std::time::Instant,
}

struct Connection {
    handle: SocketHandle,
    /// Nobody holds its `Stream` any more.
    left: bool,
}

/// Frames on their way in and out.
#[derive(Default)]
struct Wire {
    from_phone: VecDeque<Vec<u8>>,
    to_phone: Vec<Vec<u8>>,
}

impl Stack {
    /// With these addresses of its own, all with the same hardware address.
    pub fn new(mac: [u8; 6], gateway: Ipv4Addr, others: &[Ipv4Addr]) -> Self {
        let mut wire = Wire::default();
        let mut config = Config::new(EthernetAddress(mac).into());
        config.random_seed = seed();
        let mut interface = Interface::new(config, &mut wire, Instant::ZERO);
        interface.update_ip_addrs(|own| {
            for address in [gateway].iter().chain(others) {
                // There is room for more than anybody asks for.
                let _ = own.push(IpCidr::new((*address).into(), 24));
            }
        });
        // Together these two take packets for any address as our own.
        interface.set_any_ip(true);
        let _ = interface.routes_mut().add_default_ipv4_route(gateway);
        let core = Core {
            interface,
            sockets: SocketSet::new(Vec::new()),
            wire,
            connections: HashMap::new(),
            waiting: HashSet::new(),
            begun: std::time::Instant::now(),
        };
        Self { core: Mutex::new(core), stirred: Notify::new() }
    }

    fn core(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A phone wants to open a connection.
    pub fn knock(&self, flow: Flow) -> Knock {
        let mut core = self.core();
        if core.connections.contains_key(&flow) {
            Knock::Known
        } else if core.waiting.insert(flow) {
            Knock::New
        } else {
            Knock::Again
        }
    }

    /// How many connections there are, with those that are being opened.
    pub fn count(&self) -> usize {
        let core = self.core();
        core.connections.len() + core.waiting.len()
    }

    /// Open the connection the phone asked for with this frame.
    pub fn accept(self: &Arc<Self>, flow: Flow, first: Vec<u8>) -> io::Result<Stream> {
        let mut core = self.core();
        core.waiting.remove(&flow);
        let buffer = |size| SocketBuffer::new(vec![0; size]);
        let mut socket = Socket::new(buffer(FROM_PHONE), buffer(TO_PHONE));
        // The proxy waits for more by itself; twice would only be slower.
        socket.set_nagle_enabled(false);
        let place =
            IpListenEndpoint { addr: Some((*flow.server.ip()).into()), port: flow.server.port() };
        socket.listen(place).map_err(|error| io::Error::other(error.to_string()))?;
        let handle = core.sockets.add(socket);
        core.connections.insert(flow, Connection { handle, left: false });
        core.take(first);
        drop(core);
        self.stirred.notify_one();
        Ok(Stream { stack: Arc::clone(self), flow, handle })
    }

    /// Say no to the frame that asked for a connection.
    pub fn refuse(&self, flow: Flow, first: Vec<u8>) {
        let mut core = self.core();
        core.waiting.remove(&flow);
        // Nobody listens there, so this is what the phone hears.
        core.take(first);
        drop(core);
        self.stirred.notify_one();
    }

    pub fn take(&self, frame: Vec<u8>) {
        self.core().take(frame);
    }

    /// Frames for the phone, and when to look again if nothing happens.
    pub fn turn(&self) -> (Vec<Vec<u8>>, Option<Duration>) {
        let mut core = self.core();
        let now = core.now();
        core.poll();
        core.sweep();
        let Core { interface, sockets, .. } = &mut *core;
        let wait = interface.poll_delay(now, sockets).map(Duration::from);
        (std::mem::take(&mut core.wire.to_phone), wait)
    }
}

impl Core {
    fn now(&self) -> Instant {
        Instant::from_micros(i64::try_from(self.begun.elapsed().as_micros()).unwrap_or(i64::MAX))
    }

    fn take(&mut self, frame: Vec<u8>) {
        self.wire.from_phone.push_back(frame);
        self.poll();
    }

    fn poll(&mut self) {
        let now = self.now();
        let Self { interface, sockets, wire, .. } = self;
        interface.poll(now, wire, sockets);
    }

    /// Forget connections that are over.
    fn sweep(&mut self) {
        let Self { connections, sockets, .. } = self;
        connections.retain(|_, connection| {
            let state = sockets.get::<Socket>(connection.handle).state();
            let over = connection.left && matches!(state, State::Closed | State::TimeWait);
            if over {
                sockets.remove(connection.handle);
            }
            !over
        });
    }
}

/// Where the numbers of new connections begin; nobody should guess them.
fn seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

/// One connection of a phone. Dropped before its end, it breaks.
pub(crate) struct Stream {
    stack: Arc<Stack>,
    flow: Flow,
    handle: SocketHandle,
}

impl Stream {
    fn with<T>(&self, work: impl FnOnce(&mut Socket) -> T) -> T {
        work(self.stack.core().sockets.get_mut::<Socket>(self.handle))
    }
}

fn is_opening(socket: &Socket) -> bool {
    matches!(socket.state(), State::Listen | State::SynReceived)
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context,
        buffer: &mut ReadBuf,
    ) -> Poll<io::Result<()>> {
        let result = self.with(|socket| {
            if socket.can_recv() {
                let length = socket.recv_slice(buffer.initialize_unfilled()).unwrap_or(0);
                buffer.advance(length);
                return Poll::Ready(Ok(()));
            }
            if socket.may_recv() || is_opening(socket) {
                socket.register_recv_waker(context.waker());
                return Poll::Pending;
            }
            if socket.state() == State::Closed {
                return Poll::Ready(Err(ErrorKind::ConnectionReset.into()));
            }
            Poll::Ready(Ok(()))
        });
        if result.is_ready() {
            // The phone may send more now.
            self.stack.stirred.notify_one();
        }
        result
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = self.with(|socket| {
            if socket.can_send() {
                return Poll::Ready(Ok(socket.send_slice(data).unwrap_or(0)));
            }
            if socket.may_send() || is_opening(socket) {
                socket.register_send_waker(context.waker());
                return Poll::Pending;
            }
            Poll::Ready(Err(ErrorKind::ConnectionReset.into()))
        });
        if result.is_ready() {
            self.stack.stirred.notify_one();
        }
        result
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context) -> Poll<io::Result<()>> {
        self.with(|socket| socket.close());
        self.stack.stirred.notify_one();
        Poll::Ready(Ok(()))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let mut core = self.stack.core();
        let socket = core.sockets.get_mut::<Socket>(self.handle);
        // Closed on both sides, it still has to say goodbye.
        if !matches!(socket.state(), State::LastAck | State::Closing | State::TimeWait) {
            socket.abort();
        }
        if let Some(connection) = core.connections.get_mut(&self.flow) {
            connection.left = true;
        }
        drop(core);
        self.stack.stirred.notify_one();
    }
}

struct Received(Vec<u8>);
struct Sent<'a>(&'a mut Vec<Vec<u8>>);

impl phy::RxToken for Received {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, work: F) -> R {
        work(&self.0)
    }
}

impl phy::TxToken for Sent<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, work: F) -> R {
        let mut frame = vec![0; length];
        let result = work(&mut frame);
        self.0.push(frame);
        result
    }
}

impl Device for Wire {
    type RxToken<'a> = Received;
    type TxToken<'a> = Sent<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Received, Sent<'_>)> {
        let frame = self.from_phone.pop_front()?;
        Some((Received(frame), Sent(&mut self.to_phone)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Sent<'_>> {
        Some(Sent(&mut self.to_phone))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut able = DeviceCapabilities::default();
        able.medium = Medium::Ethernet;
        able.max_transmission_unit = LONGEST_FRAME;
        // Nothing gets damaged inside of a computer.
        able.checksum.ipv4 = Checksum::Tx;
        able.checksum.tcp = Checksum::Tx;
        able
    }
}

/// A phone for the tests, at the other end of a wire.
#[cfg(test)]
pub(crate) struct Phone {
    address: Ipv4Addr,
    interface: Interface,
    line: tokio::net::TcpStream,
    wire: Wire,
    gateway: Ipv4Addr,
    port: u16,
    begun: std::time::Instant,
}

#[cfg(test)]
impl Phone {
    const MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];

    pub fn at(address: Ipv4Addr, gateway: Ipv4Addr, line: tokio::net::TcpStream) -> Self {
        let mut wire = Wire::default();
        let config = Config::new(EthernetAddress(Self::MAC).into());
        let mut interface = Interface::new(config, &mut wire, Instant::ZERO);
        interface.update_ip_addrs(|own| own.push(IpCidr::new(address.into(), 24)).unwrap());
        interface.routes_mut().add_default_ipv4_route(gateway).unwrap();
        let begun = std::time::Instant::now();
        Self { address, interface, line, wire, gateway, port: 40_000, begun }
    }

    /// As after a saved state: it knows the gateway and has no reason to ask.
    pub fn knows_the_gateway(&mut self) {
        let mut told = [&Self::MAC[..], &crate::router::mac(self.gateway), &[8, 6]].concat();
        told.extend([0, 1, 8, 0, 6, 4, 0, 2]);
        told.extend(crate::router::mac(self.gateway));
        told.extend(self.gateway.octets());
        told.extend(Self::MAC);
        told.extend(self.address.octets());
        self.wire.from_phone.push_back(told);
        let now = Instant::from_micros(self.begun.elapsed().as_micros() as i64);
        self.interface.poll(now, &mut self.wire, &mut SocketSet::new(Vec::new()));
    }

    /// Send all this and read until the other side closes; `None` if it does
    /// not open.
    pub async fn talk(&mut self, server: SocketAddrV4, data: &[u8]) -> Option<Vec<u8>> {
        self.port += 1;
        let mut sockets = SocketSet::new(Vec::new());
        let buffer = || SocketBuffer::new(vec![0; 100_000]);
        let mut socket = Socket::new(buffer(), buffer());
        let place = (smoltcp::wire::IpAddress::from(*server.ip()), server.port());
        socket.connect(self.interface.context(), place, self.port).unwrap();
        let handle = sockets.add(socket);
        let (mut sent, mut got, mut opened) = (0, Vec::new(), false);
        loop {
            let now = Instant::from_micros(self.begun.elapsed().as_micros() as i64);
            self.interface.poll(now, &mut self.wire, &mut sockets);
            let socket = sockets.get_mut::<Socket>(handle);
            opened |= socket.may_send();
            if socket.can_send() && sent < data.len() {
                sent += socket.send_slice(&data[sent..]).unwrap();
            }
            if sent == data.len() && socket.state() == State::Established {
                socket.close();
            }
            while socket.can_recv() {
                socket.recv(|bytes| (bytes.len(), got.extend(&*bytes))).unwrap();
            }
            if matches!(socket.state(), State::Closed | State::TimeWait) {
                return opened.then_some(got);
            }
            self.interface.poll(now, &mut self.wire, &mut sockets);
            self.exchange().await;
        }
    }

    /// Send a datagram; `None` if the answer is that nobody takes it.
    pub async fn ask(&mut self, server: SocketAddrV4, body: &[u8]) -> Option<Vec<u8>> {
        self.port += 1;
        // The way back of an empty one, filled with ours.
        let mut plain = [&Self::MAC[..], &crate::router::mac(self.gateway), &[8, 0]].concat();
        plain.extend([0x45, 0, 0, 28, 0, 0, 0, 0, 64, 17, 0, 0]);
        plain.extend([server.ip().octets(), self.address.octets()].concat());
        plain.extend([server.port().to_be_bytes(), self.port.to_be_bytes()].concat());
        plain.extend([0, 8, 0, 0]);
        self.wire.to_phone.push(crate::router::answer(&plain, body));
        loop {
            self.exchange().await;
            while let Some(frame) = self.wire.from_phone.pop_front() {
                if let Some(datagram) = crate::router::Udp::of(&frame) {
                    let from = [&frame[26..30], &frame[34..36]].concat();
                    let port = server.port().to_be_bytes();
                    assert_eq!(from, [&server.ip().octets()[..], &port].concat());
                    assert_eq!(datagram.to.port(), self.port);
                    return Some(datagram.body.to_vec());
                }
                // ICMP, with the head of what was refused.
                if frame[23] == 1 {
                    assert_eq!(frame[42 + 20..42 + 22], self.port.to_be_bytes());
                    return None;
                }
            }
        }
    }

    /// Send what is there and wait a little for more.
    async fn exchange(&mut self) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for frame in std::mem::take(&mut self.wire.to_phone) {
            let whole = [&(frame.len() as u32).to_be_bytes()[..], &frame].concat();
            self.line.write_all(&whole).await.unwrap();
        }
        let wait = Duration::from_millis(5);
        if tokio::time::timeout(wait, self.line.readable()).await.is_err() {
            return;
        }
        let mut frame = vec![0; self.line.read_u32().await.unwrap() as usize];
        self.line.read_exact(&mut frame).await.unwrap();
        self.wire.from_phone.push_back(frame);
    }
}
