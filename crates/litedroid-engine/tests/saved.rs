//! What the engine sometimes saves wrong, and how it is put right.

use std::path::{Path, PathBuf};
use std::{env, fs, process};

use litedroid_engine::saved::free_processors;

const CLUSTER: usize = 1 << 16;
const DISK: u64 = 66 << 20;
/// Where the state of the machine begins in the files these tests write.
const STATE: usize = 3 * CLUSTER;

/// The folder of a phone, gone when the test is over.
struct Phone(PathBuf);

impl Phone {
    fn new(name: &str) -> Self {
        let folder = env::temp_dir().join(format!("litedroid-saved-{name}-{}", process::id()));
        fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }
}

impl Drop for Phone {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// One device of a machine, as QEMU writes it.
fn device(name: &str, instance: u32, fields: &[u8]) -> Vec<u8> {
    let mut bytes = vec![4, 0, 0, 0, 9, u8::try_from(name.len()).unwrap()];
    bytes.extend(name.bytes());
    bytes.extend(instance.to_be_bytes());
    bytes.extend(3u32.to_be_bytes());
    bytes.extend(fields);
    bytes
}

/// The interrupt controller of one processor.
fn local(instance: u32, in_service: &[usize]) -> Vec<u8> {
    let mut fields = vec![0; 13 + 3 * 32 + 80];
    fields[..4].copy_from_slice(&0xfee0_0800_u32.to_be_bytes());
    for vector in in_service {
        // Eight numbers of 32 bits, the highest byte of each comes first.
        fields[13 + vector / 32 * 4 + 3 - vector % 32 / 8] |= 1 << (vector % 8);
    }
    device("apic", instance, &fields)
}

/// The same with a clock that was to ring as interrupt 236. `over`: it has.
fn with_clock(instance: u32, mode: u32, count: u32, over: bool, asked: bool) -> Vec<u8> {
    let mut bytes = local(instance, &[]);
    let fields = bytes.len() - (13 + 3 * 32 + 80);
    let mut put = |at: usize, new: &[u8]| bytes[fields + at..][..new.len()].copy_from_slice(new);
    put(109, &(mode << 16 | 236).to_be_bytes());
    put(153, &count.to_be_bytes());
    put(173, &if over { -1i64 } else { 45_699_140_000 }.to_be_bytes());
    if asked {
        put(ASKED, &[1 << (236 % 8)]);
    }
    bytes
}

/// From the beginning of the fields to the byte with interrupt 236 among those
/// that wait for the processor.
const ASKED: usize = 77 + 236 / 32 * 4 + 3 - 236 % 32 / 8;

/// The interrupt controller of the devices. `waits`: for the end of interrupt 44.
fn shared(waits: bool) -> Vec<u8> {
    let mut fields = vec![0; 14 + 24 * 8];
    let entry = 44 | 1 << 15 | u64::from(waits) << 14;
    fields[14 + 11 * 8..][..8].copy_from_slice(&entry.to_be_bytes());
    device("ioapic", 0, &fields)
}

/// A disk of a phone with the state of the machine in it.
fn disk(state: &[u8]) -> Vec<u8> {
    let mut file = vec![0; 5 * CLUSTER];
    let mut put = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
    let at = |cluster: usize| (cluster * CLUSTER) as u64;
    put(0, b"QFI\xfb\0\0\0\x03");
    put(20, &16u32.to_be_bytes());
    put(24, &DISK.to_be_bytes());
    put(60, &1u32.to_be_bytes());
    put(64, &at(4).to_be_bytes());
    // The snapshot: two entries, the second one leads to the state.
    put(4 * CLUSTER, &at(1).to_be_bytes());
    put(4 * CLUSTER + 8, &2u32.to_be_bytes());
    put(4 * CLUSTER + 12, &[0, 1, 0, 12]);
    put(4 * CLUSTER + 36, &16u32.to_be_bytes());
    put(4 * CLUSTER + 40, &(state.len() as u64).to_be_bytes());
    put(CLUSTER + 8, &(at(2) | 1 << 63).to_be_bytes());
    put(2 * CLUSTER, &(at(3) | 1 << 63).to_be_bytes());
    put(STATE, state);
    file
}

fn machine(first: &[usize], second: &[usize], waits: bool) -> Vec<u8> {
    [b"QEVM\0\0\0\x03".to_vec(), local(0, first), local(1, second), shared(waits)].concat()
}

/// How many interrupts were taken away, and how many bytes of the file differ.
fn mend(folder: &Path, before: &[u8]) -> (usize, usize) {
    let path = folder.join("cache.img.qcow2");
    fs::write(&path, before).unwrap();
    let freed = free_processors(folder);
    let after = fs::read(&path).unwrap();
    assert_eq!(after.len(), before.len());
    (freed, after.iter().zip(before).filter(|(new, old)| new != old).count())
}

#[test]
fn a_processor_does_not_wait_for_an_interrupt_that_is_over() {
    // Such a phone hung at every start; without this bit it started every time.
    let phone = Phone::new("over");
    fs::write(phone.0.join("userdata-qemu.img.qcow2"), disk(b"")).unwrap();
    assert_eq!(mend(&phone.0, &disk(&machine(&[], &[236], false))), (1, 1));
    assert_eq!(free_processors(&phone.0), 0, "nothing is left to do");
    assert_eq!(mend(&phone.0, &disk(&machine(&[36], &[35, 36, 236], false))), (4, 3));
    assert_eq!(mend(&phone.0, &disk(&machine(&[], &[], false))), (0, 0));
}

#[test]
fn a_processor_gets_the_ring_of_its_clock_that_was_lost() {
    // Such a phone answered, but whatever ran on this processor hung; with the
    // interrupt in its place it was well every time.
    let phone = Phone::new("clock");
    let file = |first: Vec<u8>| {
        disk(&[b"QEVM\0\0\0\x03".to_vec(), first, local(1, &[]), shared(false)].concat())
    };
    let lost = file(with_clock(0, 0, 0xeb59, true, false));
    assert_eq!(mend(&phone.0, &lost), (1, 1));
    assert_eq!(free_processors(&phone.0), 0, "nothing is left to do");
    let whole = file(with_clock(0, 0, 0xeb59, true, true));
    assert_eq!(fs::read(phone.0.join("cache.img.qcow2")).unwrap(), whole);

    assert_eq!(mend(&phone.0, &whole), (0, 0), "it is there");
    for (what, clock) in [
        ("it has not rung yet", with_clock(0, 0, 0xeb59, false, false)),
        ("it is not set", with_clock(0, 0, 0, true, false)),
        ("it is switched off", with_clock(0, 1, 0xeb59, true, false)),
        ("it rings again by itself", with_clock(0, 2, 0xeb59, true, false)),
    ] {
        assert_eq!(mend(&phone.0, &file(clock)), (0, 0), "{what}");
    }
}

#[test]
fn an_interrupt_a_device_waits_for_stays() {
    // Nobody would tell the device that it is over, and it would fall silent.
    let phone = Phone::new("waits");
    assert_eq!(mend(&phone.0, &disk(&machine(&[], &[44], true))), (0, 0));
    assert_eq!(mend(&phone.0, &disk(&machine(&[], &[44, 236], true))), (1, 1));
    assert_eq!(mend(&phone.0, &disk(&machine(&[], &[44], false))), (1, 1));
}

#[test]
fn a_file_that_looks_different_is_left_alone() {
    let phone = Phone::new("other");
    assert_eq!(free_processors(&phone.0), 0, "no disks at all");
    assert_eq!(free_processors(&phone.0.join("nowhere")), 0);

    let good = disk(&machine(&[], &[236], false));
    for length in [0, 3, 60, 100, 4 * CLUSTER, 4 * CLUSTER + 20] {
        assert_eq!(mend(&phone.0, &good[..length]), (0, 0), "cut at {length}");
    }
    let other = |at: usize, byte: u8| {
        let mut file = good.clone();
        file[at] = byte;
        assert_eq!(mend(&phone.0, &file), (0, 0), "byte {at} is {byte}");
    };
    other(0, b'x');
    other(23, 40);
    other(63, 0);
    other(63, 2);
    // The state is compressed, or is not there.
    other(2 * CLUSTER, 0x40);
    other(2 * CLUSTER + 5, 0);
    let without = [local(0, &[]), local(1, &[236])].concat();
    assert_eq!(mend(&phone.0, &disk(&without)), (0, 0), "who waits is unknown");
}
