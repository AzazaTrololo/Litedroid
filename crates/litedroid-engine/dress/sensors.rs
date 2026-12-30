//! Gives the engine's sensors the names of real ones.
//!
//! The names stand in the library that brings sensors to Android, and a command
//! of its code points at each. New ones go into the unused end of a page and the
//! commands point there. All sensors share one maker, whose address the code keeps
//! in a register, so its call is led through a few commands of ours. Where a page
//! has no unused end, as on Android 14, names must fit over the old ones and all
//! sensors keep one maker.

#[derive(Clone, Copy)]
pub struct Sensor<'a> {
    pub kind: &'a str,
    pub name: &'a str,
    pub vendor: &'a str,
    pub numbers: Numbers,
}

/// What is known about the real one.
#[derive(Clone, Copy, Default)]
pub struct Numbers {
    /// The largest value, in the unit Android has for this kind.
    pub range: Option<f32>,
    pub resolution: Option<f32>,
    /// The shortest time between two values, in millionths of a second.
    pub delay: Option<i32>,
}

/// What the engine calls each kind.
const OLD: [(&str, &str); 10] = [
    ("accelerometer", "Goldfish 3-axis Accelerometer"),
    ("accelerometer-uncalibrated", "Goldfish 3-axis Accelerometer Uncalibrated"),
    ("gyroscope", "Goldfish 3-axis Gyroscope"),
    ("gyroscope-uncalibrated", "Goldfish 3-axis Gyroscope (uncalibrated)"),
    ("magnetometer", "Goldfish 3-axis Magnetic field sensor"),
    ("magnetometer-uncalibrated", "Goldfish 3-axis Magnetic field sensor (uncalibrated)"),
    ("orientation", "Goldfish Orientation sensor"),
    ("proximity", "Goldfish Proximity sensor"),
    ("light", "Goldfish Light sensor"),
    ("barometer", "Goldfish Pressure sensor"),
];
const MAKER: &str = "The Android Open Source Project";
const PAGE: usize = 4096;
/// `lea rsi, [address]` and `jmp address`.
const DETOUR: usize = 12;
/// No description of a sensor is longer than this in the code.
const SPAN: usize = 0x70;

/// A part of the file and where it stands in memory.
struct Segment {
    offset: usize,
    address: usize,
    size: usize,
    runs: bool,
    writable: bool,
}

/// Unused bytes behind a segment, which are in memory all the same.
struct Room {
    offset: usize,
    address: usize,
    left: usize,
}

impl Room {
    fn behind(library: &[u8], segment: &Segment, all: &[Segment]) -> Self {
        let start = (segment.offset + segment.size).next_multiple_of(16);
        let page = (segment.offset + segment.size).next_multiple_of(PAGE);
        // Another segment may begin in the same page of the file.
        let next = all.iter().map(|other| other.offset).filter(|offset| *offset > segment.offset);
        let end = next.min().unwrap_or(library.len()).min(page).min(library.len());
        let unused = library.get(start..end).is_some_and(|bytes| bytes.iter().all(|b| *b == 0));
        let left = if unused { end - start } else { 0 };
        Self { offset: start, address: segment.address + start - segment.offset, left }
    }

    /// Put these bytes in and return their address.
    fn take(&mut self, library: &mut [u8], bytes: &[u8]) -> Option<usize> {
        if bytes.len() > self.left {
            return None;
        }
        library[self.offset..self.offset + bytes.len()].copy_from_slice(bytes);
        let address = self.address;
        self.offset += bytes.len();
        self.address += bytes.len();
        self.left -= bytes.len();
        Some(address)
    }
}

/// Returns how many sensors have got their names.
pub fn rename(library: &mut [u8], sensors: &[Sensor]) -> usize {
    let Some(segments) = segments(library) else { return 0 };
    let texts = segments.iter().find(|segment| !segment.runs && !segment.writable);
    let code = segments.iter().find(|segment| segment.runs);
    let (Some(texts), Some(code)) = (texts, code) else { return 0 };
    let mut room = Room::behind(library, texts, &segments);
    let mut detours = Room::behind(library, code, &segments);
    let mut done = 0;
    for sensor in sensors {
        let Some((_, old)) = OLD.iter().find(|(kind, _)| *kind == sensor.kind) else { continue };
        let Some(at) = find(library, texts, old) else { continue };
        let pointer = pointer_to(library, code, texts.address + at - texts.offset);
        let vendor = pointer.is_some_and(|pointer| {
            lead(library, code, pointer, sensor.vendor, &mut room, &mut detours).is_some()
        });
        if !vendor && done == 0 {
            // The one for all of them.
            if let Some(maker) = find(library, texts, MAKER) {
                replace(library, maker, MAKER.len(), sensor.vendor);
            }
        }
        if let Some(pointer) = pointer {
            count(library, code, pointer, sensor.numbers, &mut room);
        }
        let moved = pointer.and_then(|pointer| {
            let address = room.take(library, &ended(sensor.name))?;
            point(library, code, pointer, address)
        });
        if moved.is_some() || replace(library, at, old.len(), shortened(sensor.name, old.len())) {
            done += 1;
        }
    }
    done
}

fn segments(library: &[u8]) -> Option<Vec<Segment>> {
    if library.get(..5)? != b"\x7fELF\x02" {
        return None;
    }
    let headers = number(library, 32, 8)?;
    let count = number(library, 56, 2)?;
    let mut found = Vec::new();
    for at in (0..count).map(|index| headers + index * 56) {
        if number(library, at, 4)? == 1 {
            let flags = number(library, at + 4, 4)?;
            found.push(Segment {
                offset: number(library, at + 8, 8)?,
                address: number(library, at + 16, 8)?,
                size: number(library, at + 32, 8)?,
                runs: flags & 1 != 0,
                writable: flags & 2 != 0,
            });
        }
    }
    let inside = |segment: &Segment| {
        segment.offset.checked_add(segment.size).is_some_and(|end| end <= library.len())
    };
    found.iter().all(inside).then_some(found)
}

fn number(library: &[u8], at: usize, size: usize) -> Option<usize> {
    let bytes = library.get(at..at.checked_add(size)?)?;
    Some(bytes.iter().rev().fold(0, |sum, byte| sum << 8 | usize::from(*byte)))
}

fn ended(text: &str) -> Vec<u8> {
    text.bytes().chain([0]).collect()
}

/// Where a whole text stands in the file.
fn find(library: &[u8], texts: &Segment, text: &str) -> Option<usize> {
    let wanted: Vec<u8> = [0].into_iter().chain(ended(text)).collect();
    let bytes = &library[texts.offset..texts.offset + texts.size];
    let at = bytes.windows(wanted.len()).position(|bytes| bytes == wanted);
    // Compilers put a text that ends like this one before it.
    let bare = || bytes.windows(wanted.len() - 1).position(|bytes| bytes == &wanted[1..]);
    at.map(|at| at + 1).or_else(bare).map(|at| texts.offset + at)
}

/// As many words as there is room for.
fn shortened(name: &str, room: usize) -> &str {
    let mut name = name;
    while name.len() > room {
        name = name.rsplit_once(' ').map_or("", |(words, _)| words);
    }
    name
}

fn replace(library: &mut [u8], at: usize, room: usize, text: &str) -> bool {
    if text.is_empty() || text.len() > room {
        return false;
    }
    library[at..at + room].fill(0);
    library[at..at + text.len()].copy_from_slice(text.as_bytes());
    true
}

/// The distance inside `lea register, [address]` for this address.
fn pointer_to(library: &[u8], code: &Segment, address: usize) -> Option<usize> {
    (code.offset + 3..(code.offset + code.size).saturating_sub(4)).find(|at| {
        library[at - 2] == 0x8d
            && library[at - 1] & 0b1100_0111 == 0b101
            && target(library, code, *at) == Some(address)
    })
}

/// Where a distance leads, counted from the byte behind it.
fn target(library: &[u8], code: &Segment, at: usize) -> Option<usize> {
    let distance = i32::from_le_bytes(library.get(at..at + 4)?.try_into().ok()?);
    (code.address + at + 4 - code.offset).checked_add_signed(distance as isize)
}

fn point(library: &mut [u8], code: &Segment, at: usize, address: usize) -> Option<()> {
    let from = code.address + at + 4 - code.offset;
    let distance = i32::try_from(address as i64 - from as i64).ok()?;
    library.get_mut(at..at + 4)?.copy_from_slice(&distance.to_le_bytes());
    Some(())
}

/// Give the sensor whose name is loaded at `pointer` its numbers. Behind the
/// texts the code loads the range with the resolution, and then the power with
/// the delay, eight bytes each. Several sensors share such a pair.
fn count(
    library: &mut [u8],
    code: &Segment,
    pointer: usize,
    numbers: Numbers,
    room: &mut Room,
) -> Option<()> {
    const LOAD: [u8; 4] = [0xf2, 0x0f, 0x10, 0x05];
    let Numbers { range, resolution, delay } = numbers;
    let end = (pointer + SPAN).min(code.offset + code.size);
    let bytes = library.get(pointer..end)?;
    let loads = bytes.windows(4).enumerate().filter(|(_, bytes)| *bytes == LOAD);
    let loads: Vec<usize> = loads.map(|(at, _)| pointer + at + 4).take(2).collect();
    let pairs = [
        [range.map(f32::to_le_bytes), resolution.map(f32::to_le_bytes)],
        [None, delay.map(i32::to_le_bytes)],
    ];
    for (at, pair) in loads.into_iter().zip(pairs) {
        if pair == [None, None] {
            continue;
        }
        let old = target(library, code, at)?;
        let mut new: [u8; 8] = library.get(old..old + 8)?.try_into().ok()?;
        for (at, value) in [0, 4].into_iter().zip(pair) {
            if let Some(value) = value {
                new[at..at + 4].copy_from_slice(&value);
            }
        }
        let address = room.take(library, &new)?;
        point(library, code, at, address)?;
    }
    Some(())
}

/// Give the sensor whose name is loaded at `pointer` a maker of its own. The
/// code goes on like this, with an address in between:
///
/// ```text
/// call text            the name
/// mov  rsi, register   the maker
/// call text
/// ```
fn lead(
    library: &mut [u8],
    code: &Segment,
    pointer: usize,
    vendor: &str,
    room: &mut Room,
    detours: &mut Room,
) -> Option<()> {
    let is_step = |at: &usize| {
        let bytes = &library[*at..];
        matches!(bytes[..4], [0x48 | 0x4c, 0x89, register, 0xe8] if register & 0b1100_0111 == 0b1100_0110)
    };
    let step =
        (pointer + 9..pointer + 28).take_while(|at| at + 8 <= library.len()).find(is_step)?;
    let call = target(library, code, step + 4)?;
    if detours.left < DETOUR || room.left <= vendor.len() {
        return None;
    }
    let vendor = room.take(library, &ended(vendor))?;
    let start = detours.offset;
    let detour = detours.take(library, &[0x48, 0x8d, 0x35, 0, 0, 0, 0, 0xe9, 0, 0, 0, 0])?;
    point(library, code, start + 3, vendor)?;
    point(library, code, start + 8, call)?;
    library[step] = 0xe8;
    point(library, code, step + 1, detour)?;
    // Three bytes that do nothing.
    library[step + 5..step + 8].copy_from_slice(&[0x0f, 0x1f, 0x00]);
    Some(())
}
