use std::net::Ipv4Addr;

use litedroid_net::{Router, To};

const PHONE: [u8; 6] = [0x02, 0x15, 0xb8, 0, 0, 0x11];
const WINDOWS: [u8; 6] = [0, 0xff, 0xf3, 0xc5, 0xc6, 0x66];
const ALL: [u8; 6] = [0xff; 6];
const DNS: Ipv4Addr = Ipv4Addr::new(192, 168, 0, 1);
const GATEWAY: Ipv4Addr = Ipv4Addr::new(192, 168, 82, 1);

fn sum(parts: &[&[u8]]) -> u16 {
    let bytes = parts.concat();
    let mut sum: u32 = bytes
        .chunks(2)
        .map(|pair| u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)])))
        .sum();
    while sum > 0xffff {
        sum = (sum >> 16) + (sum & 0xffff);
    }
    !(sum as u16)
}

fn frame(to: [u8; 6], from: [u8; 6], kind: u16, body: &[u8]) -> Vec<u8> {
    [&to[..], &from, &kind.to_be_bytes(), body].concat()
}

fn ip(protocol: u8, from: Ipv4Addr, to: Ipv4Addr, body: &[u8]) -> Vec<u8> {
    let length = (20 + body.len() as u16).to_be_bytes();
    let mut head = [&[0x45, 0][..], &length, &[0, 1, 0, 0, 64, protocol, 0, 0]].concat();
    head.extend([from.octets(), to.octets()].concat());
    let check = sum(&[&head]).to_be_bytes();
    head[10..12].copy_from_slice(&check);
    [head, body.to_vec()].concat()
}

fn pseudo(protocol: u8, from: Ipv4Addr, to: Ipv4Addr, length: usize) -> Vec<u8> {
    let length = (length as u16).to_be_bytes();
    [&from.octets()[..], &to.octets(), &[0, protocol], &length].concat()
}

fn udp(from: (Ipv4Addr, u16), to: (Ipv4Addr, u16), body: &[u8]) -> Vec<u8> {
    let length = 8 + body.len();
    let mut packet = [
        &from.1.to_be_bytes()[..],
        &to.1.to_be_bytes(),
        &(length as u16).to_be_bytes(),
        &[0, 0],
        body,
    ]
    .concat();
    let check = sum(&[&pseudo(17, from.0, to.0, length), &packet]).to_be_bytes();
    packet[6..8].copy_from_slice(&check);
    ip(17, from.0, to.0, &packet)
}

fn tcp(from: (Ipv4Addr, u16), to: (Ipv4Addr, u16)) -> Vec<u8> {
    let mut packet = [&from.1.to_be_bytes()[..], &to.1.to_be_bytes()].concat();
    packet.extend([0, 0, 0, 1, 0, 0, 0, 0, 0x50, 2, 0xff, 0xff, 0, 0, 0, 0]);
    let check = sum(&[&pseudo(6, from.0, to.0, 20), &packet]).to_be_bytes();
    packet[16..18].copy_from_slice(&check);
    ip(6, from.0, to.0, &packet)
}

/// Both checksums of a packet in a frame are right.
fn is_sound(frame: &[u8]) -> bool {
    let packet = &frame[14..];
    let (from, to) = (address(&packet[12..16]), address(&packet[16..20]));
    let body = &packet[20..];
    sum(&[&packet[..20]]) == 0 && sum(&[&pseudo(packet[9], from, to, body.len()), body]) == 0
}

fn address(bytes: &[u8]) -> Ipv4Addr {
    Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3])
}

/// What a phone asks for its address; `options` go after the kind of message.
fn dhcp(kind: u8, options: &[u8]) -> Vec<u8> {
    let mut body = vec![1, 1, 6, 0, 0xde, 0xad, 0xbe, 0xef];
    body.resize(28, 0);
    body.extend(PHONE);
    body.resize(236, 0);
    body.extend([0x63, 0x82, 0x53, 0x63, 53, 1, kind]);
    body.extend(options);
    body.push(255);
    let packet = udp((Ipv4Addr::UNSPECIFIED, 68), (Ipv4Addr::BROADCAST, 67), &body);
    frame(ALL, PHONE, 0x0800, &packet)
}

struct Lease {
    kind: u8,
    address: Ipv4Addr,
    options: Vec<(u8, Vec<u8>)>,
}

fn lease(to: To) -> Lease {
    lease_of(GATEWAY, to)
}

fn lease_of(gateway: Ipv4Addr, to: To) -> Lease {
    let To::Phone(reply) = to else { panic!("no answer: {to:?}") };
    assert!(is_sound(&reply));
    assert_eq!(&reply[12..14], [8, 0]);
    assert_eq!(address(&reply[26..30]), gateway);
    let body = &reply[42..];
    assert_eq!(body[..8], [2, 1, 6, 0, 0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(body[28..34], PHONE);
    let (mut rest, mut options) = (&body[240..], Vec::new());
    while rest[0] != 255 {
        let length = usize::from(rest[1]);
        options.push((rest[0], rest[2..2 + length].to_vec()));
        rest = &rest[2 + length..];
    }
    let kind = options.iter().find(|(name, _)| *name == 53).unwrap().1[0];
    Lease { kind, address: address(&body[16..20]), options }
}

fn router() -> Router {
    let mut router = Router::new(2);
    router.set_dns(DNS);
    router
}

/// A router whose phone is already there.
fn busy() -> Router {
    let mut router = router();
    router.from_phone(&mut frame(ALL, PHONE, 0x0806, &[0; 28]));
    router
}

#[test]
fn a_phone_gets_an_address_in_the_network_of_its_adapter() {
    let mut router = router();
    let offer = lease(router.from_phone(&mut dhcp(1, &[])));
    assert_eq!(offer.kind, 2);
    assert_eq!(offer.address.octets()[..3], [192, 168, 82]);
    assert!((20..=219).contains(&offer.address.octets()[3]));
    let own = offer.address.octets();
    let wanted = [&[50, 4][..], &own].concat();
    let given = lease(router.from_phone(&mut dhcp(3, &wanted)));
    assert_eq!((given.kind, given.address), (5, offer.address));
    let option = |name| given.options.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone());
    assert_eq!(option(1).unwrap(), [255, 255, 255, 0]);
    for name in [3, 6, 54] {
        assert_eq!(option(name).unwrap(), GATEWAY.octets(), "option {name}");
    }
    assert!(option(51).is_some());
}

#[test]
fn every_adapter_has_a_network_and_none_is_that_of_a_common_router() {
    let networks = [81, 82, 83, 84, 85, 86, 87, 80, 89, 90, 91, 92, 93, 94, 95];
    for (number, network) in (1..).zip(networks) {
        let gateway = Ipv4Addr::new(192, 168, network, 1);
        let offer = lease_of(gateway, Router::new(number).from_phone(&mut dhcp(1, &[])));
        assert_eq!(offer.address.octets()[2], network, "adapter {number}");
    }
}

#[test]
fn an_address_from_another_network_is_refused() {
    let mut router = router();
    // Android asks for the one it had, in one of two ways.
    let wanted = lease(router.from_phone(&mut dhcp(3, &[50, 4, 192, 168, 1, 33])));
    assert_eq!((wanted.kind, wanted.address), (6, Ipv4Addr::UNSPECIFIED));
    let mut renewed = dhcp(3, &[]);
    renewed[42 + 12..42 + 16].copy_from_slice(&[192, 168, 1, 33]);
    assert_eq!(lease(router.from_phone(&mut renewed)).kind, 6);
}

#[test]
fn a_damaged_question_is_ignored() {
    let whole = dhcp(3, &[50, 4, 192, 168, 82, 33]);
    for length in 0..whole.len() {
        let mut cut = whole[..length].to_vec();
        if let To::Phone(_) = router().from_phone(&mut cut) {
            // Only the closing mark may be missing.
            assert!(length >= whole.len() - 7, "{length}");
        }
    }
}

#[test]
fn windows_has_to_wait_until_the_phone_has_spoken() {
    let mut router = router();
    let question = || frame(ALL, WINDOWS, 0x0806, &[0; 28]);
    assert!(!router.from_windows(&mut question()));
    router.from_phone(&mut question());
    assert!(router.from_windows(&mut question()));
}

#[test]
fn chatter_of_windows_stays_outside() {
    let (mut router, server) = (busy(), Ipv4Addr::new(1, 1, 1, 1));
    let phone = Ipv4Addr::new(192, 168, 82, 40);
    let answer = tcp((server, 443), (phone, 40000));
    assert!(router.from_windows(&mut frame(PHONE, WINDOWS, 0x0800, &answer)));
    let group = [1, 0, 0x5e, 0, 0, 0xfb];
    let name = udp((GATEWAY, 5353), (Ipv4Addr::new(224, 0, 0, 251), 5353), b"DESKTOP");
    assert!(!router.from_windows(&mut frame(group, WINDOWS, 0x0800, &name)));
    let name = udp((GATEWAY, 137), (Ipv4Addr::new(192, 168, 82, 255), 137), b"DESKTOP");
    assert!(!router.from_windows(&mut frame(ALL, WINDOWS, 0x0800, &name)));
    assert!(!router.from_windows(&mut frame(PHONE, WINDOWS, 0x86dd, &[0; 40])));
    assert!(!router.from_windows(&mut [0; 5]));
}

#[test]
fn a_connection_of_the_phone_passes_untouched() {
    let packet = tcp((Ipv4Addr::new(192, 168, 82, 40), 40000), (Ipv4Addr::new(1, 1, 1, 1), 443));
    let mut sent = frame(WINDOWS, PHONE, 0x0800, &packet);
    let before = sent.clone();
    assert_eq!(router().from_phone(&mut sent), To::Windows);
    assert_eq!(sent, before);
}

#[test]
fn names_are_asked_from_the_server_the_computer_uses() {
    let phone = Ipv4Addr::new(192, 168, 82, 40);
    for make in [
        |from, to| udp(from, to, b"which address?"),
        |from: (Ipv4Addr, u16), to: (Ipv4Addr, u16)| tcp(from, to),
    ] {
        let mut router = busy();
        let mut question = frame(WINDOWS, PHONE, 0x0800, &make((phone, 40001), (GATEWAY, 53)));
        assert_eq!(router.from_phone(&mut question), To::Windows);
        assert_eq!(address(&question[30..34]), DNS);
        assert!(is_sound(&question));
        let mut answer = frame(PHONE, WINDOWS, 0x0800, &make((DNS, 53), (phone, 40001)));
        assert!(router.from_windows(&mut answer));
        assert_eq!(address(&answer[26..30]), GATEWAY);
        assert!(is_sound(&answer));
        // An app that asked this server itself expects it to answer.
        let mut own = frame(PHONE, WINDOWS, 0x0800, &make((DNS, 53), (phone, 40002)));
        assert!(router.from_windows(&mut own));
        assert_eq!(address(&own[26..30]), DNS);
        // Even if the port belonged to a question for the gateway before.
        let mut itself = frame(WINDOWS, PHONE, 0x0800, &make((phone, 40001), (DNS, 53)));
        router.from_phone(&mut itself);
        let mut answer = frame(PHONE, WINDOWS, 0x0800, &make((DNS, 53), (phone, 40001)));
        assert!(router.from_windows(&mut answer));
        assert_eq!(address(&answer[26..30]), DNS);
    }
}

#[test]
fn an_answer_is_known_even_after_the_computer_changed_its_server() {
    let phone = Ipv4Addr::new(192, 168, 82, 40);
    let mut router = busy();
    let packet = udp((phone, 40001), (GATEWAY, 53), b"which address?");
    router.from_phone(&mut frame(WINDOWS, PHONE, 0x0800, &packet));
    router.set_dns(Ipv4Addr::new(9, 9, 9, 9));
    let mut answer = frame(PHONE, WINDOWS, 0x0800, &udp((DNS, 53), (phone, 40001), b"this one"));
    assert!(router.from_windows(&mut answer));
    assert_eq!(address(&answer[26..30]), GATEWAY);
}

/// The home of a phone that was saved with adapter 4, and what it knows of there.
const HOME: Ipv4Addr = Ipv4Addr::new(192, 168, 84, 1);
const AT_HOME: Ipv4Addr = Ipv4Addr::new(192, 168, 84, 29);
const OUTSIDE: Ipv4Addr = Ipv4Addr::new(192, 168, 82, 29);
const OLD: [u8; 6] = [0, 0xff, 1, 2, 3, 4];

fn question(asks: u8, from: Ipv4Addr, to: Ipv4Addr) -> Vec<u8> {
    let head = [0, 1, 8, 0, 6, 4, 0, asks];
    [&head[..], &PHONE, &from.octets(), &[0; 6], &to.octets()].concat()
}

/// Such a phone at adapter 2, after its first question.
fn moved() -> Router {
    let mut router = router();
    router.set_windows(WINDOWS);
    let mut asked = frame(ALL, PHONE, 0x0806, &question(1, AT_HOME, HOME));
    assert_eq!(router.from_phone(&mut asked), To::Windows);
    assert_eq!(asked, frame(ALL, PHONE, 0x0806, &question(1, OUTSIDE, GATEWAY)));
    router
}

#[test]
fn a_phone_does_not_notice_that_it_has_another_adapter() {
    // Otherwise Android has to connect anew, which takes ten seconds to a minute.
    let mut router = moved();
    let mut told = frame(PHONE, WINDOWS, 0x0806, &question(2, GATEWAY, OUTSIDE));
    assert!(router.from_windows(&mut told));
    assert_eq!(told, frame(PHONE, WINDOWS, 0x0806, &question(2, HOME, AT_HOME)));

    let server = Ipv4Addr::new(1, 1, 1, 1);
    for make in [|from, to| udp(from, to, b"hello"), |from, to| tcp(from, to)] {
        // It still sends to the hardware address of the adapter it had.
        let mut sent = frame(OLD, PHONE, 0x0800, &make((AT_HOME, 40000), (server, 443)));
        assert_eq!(router.from_phone(&mut sent), To::Windows);
        assert_eq!(sent, frame(WINDOWS, PHONE, 0x0800, &make((OUTSIDE, 40000), (server, 443))));
        let mut answer = frame(PHONE, WINDOWS, 0x0800, &make((server, 443), (OUTSIDE, 40000)));
        assert!(router.from_windows(&mut answer));
        assert_eq!(answer, frame(PHONE, WINDOWS, 0x0800, &make((server, 443), (AT_HOME, 40000))));

        let mut name = frame(OLD, PHONE, 0x0800, &make((AT_HOME, 40001), (HOME, 53)));
        assert_eq!(router.from_phone(&mut name), To::Windows);
        assert_eq!(name, frame(WINDOWS, PHONE, 0x0800, &make((OUTSIDE, 40001), (DNS, 53))));
        let mut answer = frame(PHONE, WINDOWS, 0x0800, &make((DNS, 53), (OUTSIDE, 40001)));
        assert!(router.from_windows(&mut answer));
        assert_eq!(answer, frame(PHONE, WINDOWS, 0x0800, &make((HOME, 53), (AT_HOME, 40001))));
    }
}

#[test]
fn a_phone_that_comes_home_again_finds_the_adapter_there() {
    // It was away meanwhile, and knows the hardware address of that adapter.
    let mut router = router();
    router.set_windows(WINDOWS);
    let packet = udp((OUTSIDE, 40000), (GATEWAY, 443), b"hello");
    let mut sent = frame(OLD, PHONE, 0x0800, &packet);
    assert_eq!(router.from_phone(&mut sent), To::Windows);
    assert_eq!(sent, frame(WINDOWS, PHONE, 0x0800, &packet));
    let mut sent = frame(ALL, PHONE, 0x0800, &packet);
    assert_eq!(router.from_phone(&mut sent), To::Windows);
    assert_eq!(sent, frame(ALL, PHONE, 0x0800, &packet), "for everyone");
}

#[test]
fn packets_without_ports_move_as_well() {
    let mut router = moved();
    let echo = [8, 0, 0xf7, 0xfd, 0, 1, 0, 1];
    let mut sent = frame(OLD, PHONE, 0x0800, &ip(1, AT_HOME, HOME, &echo));
    assert_eq!(router.from_phone(&mut sent), To::Windows);
    assert_eq!(sent, frame(WINDOWS, PHONE, 0x0800, &ip(1, OUTSIDE, GATEWAY, &echo)));

    // A piece of a large datagram in the middle has no checksum of its own.
    let piece = |from: Ipv4Addr| {
        let mut packet = ip(17, from, Ipv4Addr::new(1, 1, 1, 1), &[7; 64]);
        packet[6..8].copy_from_slice(&[0, 100]);
        packet[10..12].copy_from_slice(&[0, 0]);
        let check = sum(&[&packet[..20]]).to_be_bytes();
        packet[10..12].copy_from_slice(&check);
        packet
    };
    let mut sent = frame(OLD, PHONE, 0x0800, &piece(AT_HOME));
    router.from_phone(&mut sent);
    assert_eq!(sent, frame(WINDOWS, PHONE, 0x0800, &piece(OUTSIDE)));

    // Somebody on the way returns a packet that was too long for him. Android
    // looks inside for whose it was.
    let server = Ipv4Addr::new(1, 1, 1, 1);
    let returned = |phone: Ipv4Addr| {
        let inside = tcp((phone, 40000), (server, 443));
        let mut body = [&[3, 4, 0, 0, 0, 0, 5, 0][..], &inside[..28]].concat();
        let check = sum(&[&body]).to_be_bytes();
        body[2..4].copy_from_slice(&check);
        ip(1, Ipv4Addr::new(9, 8, 7, 6), phone, &body)
    };
    let mut told = frame(PHONE, WINDOWS, 0x0800, &returned(OUTSIDE));
    assert!(router.from_windows(&mut told));
    let wanted = frame(PHONE, WINDOWS, 0x0800, &returned(AT_HOME));
    // Only the checksum of the connection inside is another one, and nobody
    // reads it: those who return a packet often cut it off.
    assert_eq!(told[..14 + 20 + 8 + 20], wanted[..14 + 20 + 8 + 20]);
}

#[test]
fn a_phone_keeps_the_address_it_had_at_another_adapter() {
    let mut router = router();
    let given = lease_of(HOME, router.from_phone(&mut dhcp(1, &[50, 4, 192, 168, 84, 33])));
    assert_eq!((given.kind, given.address.octets()[2]), (2, 84));
    let wanted = [&[50, 4][..], &given.address.octets()].concat();
    let given = lease_of(HOME, router.from_phone(&mut dhcp(3, &wanted)));
    assert_eq!((given.kind, given.address.octets()[2]), (5, 84));
    // The networks of others are no home.
    let mut router = moved();
    let mut sent = frame(
        OLD,
        PHONE,
        0x0800,
        &udp((Ipv4Addr::new(192, 168, 1, 7), 1), (Ipv4Addr::new(1, 1, 1, 1), 2), b""),
    );
    router.from_phone(&mut sent);
    assert_eq!(address(&sent[26..30]), Ipv4Addr::new(192, 168, 1, 7));
}

#[test]
fn short_frames_of_a_phone_that_moved_do_no_harm() {
    for kind in [0x0800, 0x0806] {
        let whole = frame(OLD, PHONE, kind, &udp((AT_HOME, 1), (HOME, 53), b"x"));
        for length in 0..whole.len() {
            moved().from_phone(&mut whole[..length].to_vec());
            moved().from_windows(&mut whole[..length].to_vec());
        }
    }
}
