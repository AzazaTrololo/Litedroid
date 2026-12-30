//! The processors of a phone in its saved state.
//!
//! Each processor remembers the interrupts it is working on. The engine now and
//! then saves one of them as still in work although Android is through with it.
//! After such a start the processor waits for its end for ever: no interrupt of
//! the same or a lower rank reaches it, its clock stands, and the phone hangs.
//! Both emulator 37.3.10 and 37.4.5 do this.
//!
//! Taking the mark away is right in both cases. If Android was through with the
//! interrupt, it does not wait any more. If it was not, it reports the end of
//! something that is over already, which does nothing, and until then it takes
//! no other interrupts anyway. The one exception are interrupts of devices that
//! wait for this report themselves.
//!
//! It also loses one: the clock of a processor has rung just before the state
//! is saved, and the interrupt is nowhere. Android waits for it before it sets
//! the clock again, so whatever runs on this processor hangs, while the others
//! go on and the phone seems to be well. Putting it back is right in all cases:
//! Android looks what is due, and if nothing is, it only sets the clock again.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// The interrupt controllers are within the first hundred kilobytes.
const PART: u64 = 1 << 20;
/// Of an entry in the tables of a disk: where it leads to.
const PLACE: u64 = 0x00ff_ffff_ffff_fe00;
const COMPRESSED: u64 = 1 << 62;
/// The layout of both controllers that is known here.
const LAYOUT: u32 = 3;
/// From the beginning of the fields to the interrupts in work.
const IN_WORK: usize = 13;
/// From the beginning of the fields to the table of the devices.
const TABLE: usize = 14;
const WAITS: u64 = 1 << 14;
const PINS: usize = 24;
/// From the beginning of the fields to the interrupts that wait their turn.
const ASKED: usize = 77;
/// The same for the clock: its interrupt and mode, what it counts from, and when
/// it rings.
const CLOCK: usize = 109;
const COUNT: usize = 153;
const RINGS: usize = 173;
/// Bits of the mode: it is off, or it is not one that rings only once.
const OFF_OR_OTHER: u64 = 0b111 << 16;
/// Instead of a time: it has rung.
const OVER: u64 = u64::MAX;

/// Take away the interrupts that would stop a processor for ever, and put back
/// those of its clock without which it stands, too. The phone in this folder
/// must not run. Returns how many there were. A state that looks different from
/// what is known here is left as it is.
pub fn free_processors(folder: &Path) -> usize {
    let Ok(files) = fs::read_dir(folder) else { return 0 };
    let disks = files.flatten().map(|file| file.path());
    disks
        .filter(|path| path.extension().is_some_and(|kind| kind == "qcow2"))
        .filter_map(|path| free(&path).ok().flatten())
        .sum()
}

fn free(disk: &Path) -> io::Result<Option<usize>> {
    let mut file = OpenOptions::new().read(true).write(true).open(disk)?;
    let Some((cluster, clusters)) = places(&mut file)? else { return Ok(None) };
    let mut state = Vec::new();
    for place in &clusters {
        state.extend(read(&mut file, *place, cluster)?);
    }
    let Some(marks) = marks(&state) else { return Ok(None) };
    let mut freed = 0;
    for (at, bits) in marks {
        let place = clusters[at / cluster] + (at % cluster) as u64;
        file.seek(SeekFrom::Start(place))?;
        file.write_all(&[state[at] ^ bits])?;
        freed += bits.count_ones() as usize;
    }
    Ok(Some(freed))
}

/// Where in the file the beginning of the saved machine is: the size of a
/// cluster and the place of each. `None` if this disk does not hold it.
fn places(file: &mut File) -> io::Result<Option<(usize, Vec<u64>)>> {
    let header = read(file, 0, 72)?;
    let bits = number(&header, 20, 4);
    // One snapshot is all that litedroid makes.
    if !header.starts_with(b"QFI\xfb") || !(9..=21).contains(&bits) || number(&header, 60, 4) != 1 {
        return Ok(None);
    }
    let cluster = 1u64 << bits;
    let snapshot = read(file, number(&header, 64, 8), 56)?;
    let (table, entries) = (number(&snapshot, 0, 8) & PLACE, number(&snapshot, 8, 4));
    let size = if number(&snapshot, 36, 4) >= 8 { number(&snapshot, 40, 8) } else { 0 };
    // The machine lies behind the end of the disk, where a new table begins.
    let first = number(&header, 24, 8).div_ceil(cluster * (cluster / 8));
    if size == 0 || first >= entries {
        return Ok(None);
    }
    let entry = read(file, table + first * 8, 8)?;
    let table = number(&entry, 0, 8) & PLACE;
    if table == 0 {
        return Ok(None);
    }
    let count = size.min(PART).div_ceil(cluster).min(cluster / 8);
    let entries = read(file, table, count as usize * 8)?;
    let place = |entry: &[u8; 8]| {
        let entry = u64::from_be_bytes(*entry);
        (entry & COMPRESSED == 0 && entry & PLACE != 0).then_some(entry & PLACE)
    };
    let all: Option<Vec<u64>> = entries.as_chunks().0.iter().map(place).collect();
    Ok(all.map(|all| (cluster as usize, all)))
}

/// The bytes of the state that hold a wrong mark or miss one, each with the bits
/// to turn over.
fn marks(state: &[u8]) -> Option<Vec<(usize, u8)>> {
    let shared = fields(state, "ioapic").next()?;
    let table = state.get(shared + TABLE..shared + TABLE + PINS * 8)?;
    let awaited: Vec<usize> = table
        .as_chunks()
        .0
        .iter()
        .map(|entry| u64::from_be_bytes(*entry))
        .filter(|entry| entry & WAITS != 0)
        .map(|entry| (entry & 0xff) as usize)
        .collect();
    let mut marks = Vec::new();
    for processor in fields(state, "apic") {
        let Some(in_work) = state.get(processor + IN_WORK..processor + IN_WORK + 32) else {
            continue;
        };
        for (index, byte) in in_work.iter().enumerate() {
            // Numbers of four bytes, the highest first.
            let lowest = (index / 4 * 4 + 3 - index % 4) * 8;
            let kept = (0..8).filter(|bit| awaited.contains(&(lowest + bit)));
            let wrong = byte & !kept.fold(0, |kept, bit| kept | 1 << bit);
            if wrong != 0 {
                marks.push((processor + IN_WORK + index, wrong));
            }
        }
        marks.extend(lost_ring(state, processor));
    }
    Some(marks)
}

/// The mark that is missing if the clock of this processor has rung unheard.
fn lost_ring(state: &[u8], processor: usize) -> Option<(usize, u8)> {
    let fields = state.get(processor..processor + RINGS + 8)?;
    let clock = number(fields, CLOCK, 4);
    let rung = clock & OFF_OR_OTHER == 0
        && number(fields, COUNT, 4) != 0
        && number(fields, RINGS, 8) == OVER;
    let (at, bit) = mark(ASKED, (clock & 0xff) as usize);
    (rung && fields[at] & bit == 0).then_some((processor + at, bit))
}

/// The byte and the bit of an interrupt in a list that begins at `list`: numbers
/// of four bytes, the highest first.
fn mark(list: usize, interrupt: usize) -> (usize, u8) {
    (list + interrupt / 32 * 4 + 3 - interrupt % 32 / 8, 1 << (interrupt % 8))
}

/// Where the fields of all devices with this name begin.
fn fields<'a>(state: &'a [u8], name: &str) -> impl Iterator<Item = usize> + 'a {
    let mark = [&[name.len() as u8], name.as_bytes()].concat();
    let length = mark.len();
    let places = state.windows(length).enumerate();
    places.filter(move |(_, bytes)| *bytes == mark).filter_map(move |(at, _)| {
        // Before the name: what follows is a whole device, and its number. After
        // it: which of several, and the layout.
        let whole = at.checked_sub(5).is_some_and(|start| state[start] == 4);
        let layout = state.get(at + length + 4..at + length + 8)?;
        (whole && number(layout, 0, 4) == u64::from(LAYOUT)).then_some(at + length + 8)
    })
}

fn read(file: &mut File, place: u64, length: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; length];
    file.seek(SeekFrom::Start(place))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// A number of `length` bytes, the highest first.
fn number(bytes: &[u8], at: usize, length: usize) -> u64 {
    bytes[at..at + length].iter().fold(0, |sum, byte| sum << 8 | u64::from(*byte))
}
