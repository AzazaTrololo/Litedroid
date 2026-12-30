//! What a home router does for a phone, as far as Windows does not do it.
//!
//! Windows translates the addresses and passes connections on. Here the phone
//! gets its address, and names are asked from the server the computer uses.
//!
//! Every adapter has a network of its own, but a phone stays at home: a saved
//! one goes on with the address it had, even if another phone has its adapter
//! now. Then the addresses of its home become those of the adapter on the way
//! out, and back on the way in.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddrV4};

use crate::stack::Flow;

const IPV4: [u8; 2] = [0x08, 0x00];
const ARP: [u8; 2] = [0x08, 0x06];
/// Where a question for a hardware address and its answer name the two ends.
const ARP_ENDS: [usize; 2] = [PACKET + 14, PACKET + 24];
const EVERYONE: [u8; 6] = [0xff; 6];
const ICMP: u8 = 1;
const TCP: u8 = 6;
const UDP: u8 = 17;
const DNS_PORT: u16 = 53;
/// Where the parts of a frame begin: of the packet, of what it carries.
const PACKET: usize = 14;
const FROM: usize = PACKET + 12;
const TO: usize = PACKET + 16;
const BODY: usize = PACKET + 20;
/// Of a DHCP message, and of its options.
const DHCP: usize = BODY + 8;
const OPTIONS: usize = DHCP + 240;
const COOKIE: [u8; 4] = [0x63, 0x82, 0x53, 0x63];
/// One day.
const LEASE: u32 = 86_400;
const SERVER: [u8; 2] = 67u16.to_be_bytes();
const CLIENT: [u8; 2] = 68u16.to_be_bytes();

/// Where a frame goes.
#[derive(Debug, PartialEq, Eq)]
pub enum To {
    Windows,
    /// Our own answer, back to the phone.
    Phone(Vec<u8>),
    Nobody,
}

pub struct Router {
    /// The address of the router in the home of the phone.
    gateway: Ipv4Addr,
    /// The one Windows has on the adapter.
    outside: Ipv4Addr,
    /// The hardware address of Windows, as soon as it is known.
    windows: Option<[u8; 6]>,
    dns: Ipv4Addr,
    /// The engine hangs if it gets a frame before the Wi-Fi of the phone works.
    spoken: bool,
    /// Ports of the phone that asked the gateway for a name, and who was asked.
    asked: HashMap<u16, Ipv4Addr>,
}

impl Router {
    /// For the adapter with this number.
    pub fn new(number: u8) -> Self {
        Self::at(gateway(number))
    }

    /// With this address of its own.
    pub(crate) fn at(gateway: Ipv4Addr) -> Self {
        let dns = Ipv4Addr::UNSPECIFIED;
        let (outside, windows) = (gateway, None);
        Self { gateway, outside, windows, dns, spoken: false, asked: HashMap::new() }
    }

    /// A saved phone sends to the hardware address of the adapter it had last.
    pub fn set_windows(&mut self, mac: [u8; 6]) {
        self.windows = Some(mac);
    }

    /// The server that knows names; it changes with the network of the computer.
    pub fn set_dns(&mut self, server: Ipv4Addr) {
        self.dns = server;
    }

    pub fn from_phone(&mut self, frame: &mut [u8]) -> To {
        self.spoken = true;
        self.follow_home(sender(frame));
        if let Some((protocol, from, to)) = ports(frame) {
            if protocol == UDP && to == u16::from_be_bytes(SERVER) {
                self.follow_home(asked_for(frame).map(|(_, address)| address));
                return self.lease(frame).map_or(To::Nobody, To::Phone);
            }
            if to == DNS_PORT && frame[TO..TO + 4] == self.gateway.octets() {
                self.asked.insert(from, self.dns);
                replace(frame, TO, self.dns);
            } else if to == DNS_PORT {
                // An app asks some server itself, and that one has to answer.
                self.asked.remove(&from);
            }
        }
        if self.gateway != self.outside {
            carry(frame, self.gateway, self.outside);
        }
        // Also at home, as it may have been away the last time.
        if let (Some(to), Some(mac)) = (frame.get_mut(..6), self.windows)
            && to[0] & 1 == 0
        {
            to.copy_from_slice(&mac);
        }
        To::Windows
    }

    /// The phone says where it is at home.
    fn follow_home(&mut self, address: Option<Ipv4Addr>) {
        let Some([a, b, c, _]) = address.map(|address| address.octets()) else { return };
        let home = Ipv4Addr::new(a, b, c, 1);
        if ADAPTERS.map(gateway).contains(&home) {
            self.gateway = home;
        }
    }

    /// Whether the phone should get this frame. Windows also tells everyone its
    /// name and looks for printers, which is nothing for apps.
    pub fn from_windows(&mut self, frame: &mut [u8]) -> bool {
        if !self.spoken || frame.len() < PACKET {
            return false;
        }
        let kind = [frame[12], frame[13]];
        if self.gateway != self.outside {
            carry(frame, self.outside, self.gateway);
        }
        if kind == ARP {
            return true;
        }
        if kind != IPV4 || frame[0] & 1 == 1 {
            return false;
        }
        if let Some((_, DNS_PORT, to)) = ports(frame)
            && self.asked.get(&to).is_some_and(|server| frame[FROM..FROM + 4] == server.octets())
        {
            replace(frame, FROM, self.gateway);
        }
        true
    }

    /// The answer to a phone that asks for an address.
    pub(crate) fn lease(&self, frame: &[u8]) -> Option<Vec<u8>> {
        let (asks, wanted) = asked_for(frame)?;
        let body = &frame[DHCP..];
        let mac = &body[28..34];
        let own = self.address(mac);
        let kind = match asks {
            1 => 2,
            3 if wanted == own => 5,
            // A state saved in another network still has the address from there.
            3 => 6,
            _ => return None,
        };
        let mut options = [&COOKIE[..], &[53, 1, kind], &[54, 4], &self.gateway.octets()].concat();
        if kind != 6 {
            let gateway = self.gateway.octets();
            options
                .extend([&[51, 4][..], &LEASE.to_be_bytes(), &[1, 4, 255, 255, 255, 0]].concat());
            options.extend([&[3, 4][..], &gateway, &[6, 4], &gateway].concat());
        }
        options.push(255);
        let given = if kind == 6 { Ipv4Addr::UNSPECIFIED } else { own };
        let mut answer = [&[2, 1, 6, 0][..], &body[4..8], &[0, 0], &body[10..12], &[0; 4]].concat();
        answer.extend([given.octets(), self.gateway.octets(), [0; 4]].concat());
        answer.extend(&body[28..44]);
        answer.resize(236, 0);
        answer.extend(options);
        Some(self.to_everyone(&answer))
    }

    /// Always the same for a phone, so that it may keep it.
    fn address(&self, mac: &[u8]) -> Ipv4Addr {
        let [a, b, c, _] = self.gateway.octets();
        let sum: u32 = mac.iter().map(|byte| u32::from(*byte)).sum();
        Ipv4Addr::new(a, b, c, 20 + (sum % 200) as u8)
    }

    fn to_everyone(&self, message: &[u8]) -> Vec<u8> {
        let length = |more: usize| ((message.len() + more) as u16).to_be_bytes();
        let addresses = [self.gateway.octets(), Ipv4Addr::BROADCAST.octets()].concat();
        let mut packet = [&[0x45, 0][..], &length(28), &[0, 0, 0, 0, 64, UDP, 0, 0]].concat();
        packet.extend(&addresses);
        let sum = checksum(&packet);
        packet[10..12].copy_from_slice(&sum);
        let mut body = [&SERVER[..], &CLIENT, &length(8), &[0, 0], message].concat();
        let sum = checksum(&[&addresses[..], &[0, UDP], &length(8), &body].concat());
        body[6..8].copy_from_slice(&sum);
        // Not the address of Windows, as we answer in its place only here.
        let own = mac(self.gateway);
        [&EVERYONE[..], &own, &IPV4, &packet, &body].concat()
    }
}

/// What a phone wants from whoever gives out addresses: the kind of its
/// message, and the address it had before.
fn asked_for(frame: &[u8]) -> Option<(u8, Ipv4Addr)> {
    let body = frame.get(DHCP..)?;
    let mut rest = frame.get(OPTIONS..)?;
    if body[0] != 1 || body[236..240] != COOKIE {
        return None;
    }
    let (mut asks, mut wanted) = (0, Ipv4Addr::from(first4(&body[12..])));
    while let [name, length, tail @ ..] = rest
        && *name != 255
    {
        // A single zero only fills up.
        if *name == 0 {
            rest = &rest[1..];
            continue;
        }
        let value = tail.get(..usize::from(*length))?;
        match (*name, value) {
            (53, [kind]) => asks = *kind,
            (50, [_, _, _, _]) => wanted = Ipv4Addr::from(first4(value)),
            _ => {}
        }
        rest = &tail[value.len()..];
    }
    Some((asks, wanted))
}

/// Who sent a frame.
fn sender(frame: &[u8]) -> Option<Ipv4Addr> {
    let at = match [*frame.get(12)?, *frame.get(13)?] {
        ARP => ARP_ENDS[0],
        IPV4 => FROM,
        _ => return None,
    };
    frame.get(at..at + 4).map(|address| first4(address).into())
}

/// Every address from the first network becomes the same one in the second.
fn carry(frame: &mut [u8], from: Ipv4Addr, to: Ipv4Addr) {
    let (from, to) = (from.octets(), to.octets());
    let moved = |bytes: &[u8]| {
        (bytes[..3] == from[..3]).then(|| Ipv4Addr::new(to[0], to[1], to[2], bytes[3]))
    };
    match frame.get(12..PACKET) {
        Some(kind) if kind == ARP => {
            for at in ARP_ENDS {
                if let Some(end) = frame.get_mut(at..at + 4)
                    && let Some(address) = moved(end)
                {
                    end.copy_from_slice(&address.octets());
                }
            }
        }
        Some(kind) if kind == IPV4 && frame.len() >= BODY => {
            for at in [FROM, TO] {
                if let Some(address) = moved(&frame[at..]) {
                    replace(frame, at, address);
                }
            }
            // Bad news about a packet has the beginning of that packet inside.
            // Its two changes cancel each other in the checksum around it.
            let news = frame[PACKET] == 0x45
                && frame[PACKET + 9] == ICMP
                && matches!(frame.get(BODY), Some(3 | 11 | 12));
            if news && frame.len() >= BODY + 8 + 20 {
                let inside = &mut frame[BODY + 8 - PACKET..];
                for at in [FROM, TO] {
                    if let Some(address) = moved(&inside[at..]) {
                        exchange(inside, at, address, &[PACKET + 10]);
                    }
                }
            }
        }
        _ => {}
    }
}

/// The numbers adapters may have, see `adapter.ps1`.
const ADAPTERS: [u8; 15] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

/// The address Windows has on the adapter with this number, see `adapter.ps1`.
pub(crate) fn gateway(number: u8) -> Ipv4Addr {
    // 192.168.88.0 is the usual home network of MikroTik routers.
    let network = if number == 8 { 80 } else { 80 + number };
    Ipv4Addr::new(192, 168, network, 1)
}

/// Our hardware address in the network with this gateway.
pub(crate) fn mac(gateway: Ipv4Addr) -> [u8; 6] {
    [0x02, 0x4c, 0x44, 0, 0, gateway.octets()[2]]
}

/// The address a question about hardware addresses (ARP) is for, or the answer to one.
pub(crate) fn arp(frame: &[u8]) -> Option<Ipv4Addr> {
    let is_one = frame.get(12..PACKET)? == ARP && matches!(frame.get(20..22)?, [0, 1 | 2]);
    is_one.then(|| frame.get(38..42).map(|address| first4(address).into())).flatten()
}

fn ends(frame: &[u8], from: u16, to: u16) -> (SocketAddrV4, SocketAddrV4) {
    let end = |at: usize, port| SocketAddrV4::new(first4(&frame[at..]).into(), port);
    (end(FROM, from), end(TO, to))
}

/// The connection a frame belongs to, and whether it is its first one.
pub(crate) fn tcp(frame: &[u8]) -> Option<(Flow, bool)> {
    let (TCP, from, to) = ports(frame)? else { return None };
    let (phone, server) = ends(frame, from, to);
    // SYN without ACK.
    Some((Flow { phone, server }, frame[BODY + 13] & 0x12 == 0x02))
}

/// A datagram inside of a frame.
pub(crate) struct Udp<'a> {
    pub to: SocketAddrV4,
    pub body: &'a [u8],
}

impl<'a> Udp<'a> {
    pub fn of(frame: &'a [u8]) -> Option<Self> {
        let (UDP, from, to) = ports(frame)? else { return None };
        let (_, to) = ends(frame, from, to);
        let length = usize::from(u16::from_be_bytes([frame[BODY + 4], frame[BODY + 5]]));
        // Short frames are filled up, so their length says nothing.
        Some(Self { to, body: frame.get(BODY + 8..BODY + length)? })
    }
}

/// The frame that brings the answer to a datagram.
pub(crate) fn answer(frame: &[u8], body: &[u8]) -> Vec<u8> {
    let (ours, theirs) = (&frame[BODY + 2..BODY + 4], &frame[BODY..BODY + 2]);
    let length = ((body.len() + 8) as u16).to_be_bytes();
    let mut whole = [ours, theirs, &length, &[0, 0], body].concat();
    let ends = [&frame[TO..TO + 4], &frame[FROM..FROM + 4]].concat();
    let sum = checksum(&[&ends[..], &[0, UDP], &length, &whole].concat());
    // Zero would mean that there is no checksum.
    whole[6..8].copy_from_slice(if sum == [0, 0] { &[0xff, 0xff] } else { &sum });
    back(frame, UDP, &whole)
}

/// The frame that says that nobody takes such datagrams there.
pub(crate) fn unreachable(frame: &[u8]) -> Vec<u8> {
    let mut whole = [&[3, 3, 0, 0, 0, 0, 0, 0], &frame[PACKET..BODY + 8]].concat();
    let sum = checksum(&whole);
    whole[2..4].copy_from_slice(&sum);
    back(frame, ICMP, &whole)
}

/// A packet from where this one wanted to go.
fn back(frame: &[u8], protocol: u8, body: &[u8]) -> Vec<u8> {
    let length = ((body.len() + 20) as u16).to_be_bytes();
    let ends = [&frame[TO..TO + 4], &frame[FROM..FROM + 4]].concat();
    let mut packet =
        [&[0x45, 0][..], &length, &[0, 0, 0x40, 0, 64, protocol, 0, 0], &ends].concat();
    let sum = checksum(&packet);
    packet[10..12].copy_from_slice(&sum);
    [&frame[6..12], &frame[..6], &IPV4, &packet, body].concat()
}

/// Protocol and both ports of a frame, if it has any.
fn ports(frame: &[u8]) -> Option<(u8, u16, u16)> {
    // Android and Windows send no options in the head of a packet, and only
    // the first piece of a divided one has ports.
    let plain = frame.get(12..PACKET)? == IPV4
        && *frame.get(PACKET)? == 0x45
        && u16::from_be_bytes([*frame.get(PACKET + 6)?, *frame.get(PACKET + 7)?]) & 0x1fff == 0;
    let protocol = *frame.get(PACKET + 9)?;
    let least = if protocol == TCP { 20 } else { 8 };
    let body = frame.get(BODY..)?;
    if !plain || !matches!(protocol, TCP | UDP) || body.len() < least {
        return None;
    }
    Some((protocol, u16::from_be_bytes([body[0], body[1]]), u16::from_be_bytes([body[2], body[3]])))
}

/// Put another address into a frame, and correct its checksums.
fn replace(frame: &mut [u8], at: usize, address: Ipv4Addr) {
    match ports(frame) {
        Some((TCP, ..)) => exchange(frame, at, address, &[PACKET + 10, BODY + 16]),
        // For UDP zero means that there is no checksum.
        Some(_) if frame[BODY + 6..BODY + 8] != [0, 0] => {
            exchange(frame, at, address, &[PACKET + 10, BODY + 6]);
            if frame[BODY + 6..BODY + 8] == [0, 0] {
                frame[BODY + 6..BODY + 8].copy_from_slice(&[0xff, 0xff]);
            }
        }
        _ => exchange(frame, at, address, &[PACKET + 10]),
    }
}

/// Put another address there, and correct the checksums at these places.
fn exchange(frame: &mut [u8], at: usize, address: Ipv4Addr, sums: &[usize]) {
    let (old, new) = (first4(&frame[at..]), address.octets());
    frame[at..at + 4].copy_from_slice(&new);
    for place in sums {
        let mut sum = u32::from(!u16::from_be_bytes([frame[*place], frame[place + 1]]));
        for part in 0..2 {
            let word = |from: &[u8; 4]| u16::from_be_bytes([from[part * 2], from[part * 2 + 1]]);
            sum += u32::from(!word(&old)) + u32::from(word(&new));
        }
        frame[*place..place + 2].copy_from_slice(&(!folded(sum)).to_be_bytes());
    }
}

fn checksum(bytes: &[u8]) -> [u8; 2] {
    let word = |pair: &[u8]| u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]));
    (!folded(bytes.chunks(2).map(word).sum())).to_be_bytes()
}

fn folded(mut sum: u32) -> u16 {
    while sum > 0xffff {
        sum = (sum >> 16) + (sum & 0xffff);
    }
    sum as u16
}

fn first4(bytes: &[u8]) -> [u8; 4] {
    [bytes[0], bytes[1], bytes[2], bytes[3]]
}
