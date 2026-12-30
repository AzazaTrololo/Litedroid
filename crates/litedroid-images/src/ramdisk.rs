//! What is appended to a copy of a ramdisk.
//!
//! Android's own "debug ramdisk": if `force_debuggable` exists on an unlocked
//! device, init reads `adb_debug.prop` after the properties of all partitions,
//! so these values win. The kernel unpacks concatenated archives one by one, and
//! a later file takes the place of an earlier one with the same name.

/// The beginning of a legacy LZ4 frame, in which Android packs its ramdisks.
const LZ4: [u8; 4] = 0x184C_2102_u32.to_le_bytes();
/// Folders Android mounts first. The rest of this name is `ro.hardware`.
const MOUNTS: &str = "first_stage_ramdisk/fstab.ranchu";

/// A file for the ramdisk. The path has no slash at its beginning.
pub struct Entry<'a> {
    pub path: &'a str,
    pub data: &'a [u8],
    /// Data is the path of another file then.
    pub is_link: bool,
}

pub fn overlay(properties: &str, extra: &[Entry]) -> Vec<u8> {
    let file = |path, data| Entry { path, data, is_link: false };
    let own = [file("force_debuggable", b""), file("adb_debug.prop", properties.as_bytes())];
    let mut archive = Vec::new();
    let mut inode = 900_000;
    let mut folders: Vec<&str> = Vec::new();
    let mut add = |name: &str, mode: u32, data: &[u8]| {
        write_entry(&mut archive, inode, name, mode, data);
        inode += 1;
    };
    for Entry { path, data, is_link } in own.iter().chain(extra) {
        // The kernel makes no folders by itself.
        for folder in path.match_indices('/').map(|(at, _)| &path[..at]) {
            if !folders.contains(&folder) {
                add(folder, 0o040755, b"");
                folders.push(folder);
            }
        }
        let is_program = path.ends_with(".sh");
        let mode = match (is_link, is_program) {
            (true, _) => 0o120777,
            (_, true) => 0o100755,
            _ => 0o100644,
        };
        add(path, mode, data);
    }
    add("TRAILER!!!", 0, b"");
    lz4_legacy(&archive)
}

/// The table of mounts of a stock ramdisk with these overlays, each a folder
/// and the place it is laid over. `None` if this ramdisk is not like those known.
pub fn mounts(ramdisk: &[u8], laid: &[(&str, &str)]) -> Option<(&'static str, String)> {
    let archive = unpacked(ramdisk)?;
    let table = find(&archive, MOUNTS)?;
    let mut table = String::from_utf8(table.to_vec()).ok()?.trim_end().to_string() + "\n";
    for (folder, place) in laid {
        table += &format!(
            "overlay {place} overlay ro,lowerdir={folder}:{place} wait,first_stage_mount\n"
        );
    }
    Some((MOUNTS, table))
}

/// One "newc" cpio entry, padded to four bytes.
fn write_entry(out: &mut Vec<u8>, inode: u32, name: &str, mode: u32, data: &[u8]) {
    let (size, name_size) = (data.len() as u32, name.len() as u32 + 1);
    out.extend(b"070701");
    for field in [inode, mode, 0, 0, 1, 0, size, 0, 0, 0, 0, name_size, 0] {
        out.extend(format!("{field:08x}").bytes());
    }
    out.extend(name.bytes());
    out.push(0);
    pad(out);
    out.extend(data);
    pad(out);
}

fn pad(out: &mut Vec<u8>) {
    out.resize(out.len().next_multiple_of(4), 0);
}

/// The last file with this name in a cpio archive, or several of them in a row.
fn find<'a>(archive: &'a [u8], wanted: &str) -> Option<&'a [u8]> {
    let (mut at, mut found) = (0, None);
    while let Some(header) = archive.get(at..at + 110) {
        if header[0] == 0 {
            at += 4; // between two archives
            continue;
        }
        if !header.starts_with(b"07070") {
            break;
        }
        let field = |number: usize| {
            let digits = std::str::from_utf8(&header[6 + number * 8..][..8]).ok()?;
            usize::from_str_radix(digits, 16).ok()
        };
        let (size, name_size) = (field(6)?, field(11)?);
        let name = archive.get(at + 110..at + 110 + name_size)?;
        let start = (at + 110 + name_size).next_multiple_of(4);
        let data = archive.get(start..start + size)?;
        if name.strip_suffix(&[0]) == Some(wanted.as_bytes()) {
            found = Some(data);
        }
        at = (start + size).next_multiple_of(4);
    }
    found
}

/// The files of a ramdisk packed like Android's; `None` for any other.
fn unpacked(ramdisk: &[u8]) -> Option<Vec<u8>> {
    let mut rest = ramdisk.strip_prefix(&LZ4)?;
    let mut out = Vec::new();
    while let Some((size, after)) = rest.split_first_chunk() {
        if *size == LZ4 {
            rest = after;
            continue;
        }
        let size = u32::from_le_bytes(*size) as usize;
        if size == 0 {
            break;
        }
        unpack_block(after.get(..size)?, &mut out)?;
        rest = &after[size..];
    }
    Some(out)
}

fn unpack_block(block: &[u8], out: &mut Vec<u8>) -> Option<()> {
    let mut bytes = block.iter().copied();
    let mut token = bytes.next();
    while let Some(lengths) = token {
        let literals = length(lengths >> 4, &mut bytes)?;
        let before = out.len();
        out.extend(bytes.by_ref().take(literals));
        if out.len() - before != literals {
            return None;
        }
        // The last part has nothing to repeat.
        let Some(low) = bytes.next() else { break };
        let distance = usize::from(u16::from_le_bytes([low, bytes.next()?]));
        let from = out.len().checked_sub(distance).filter(|_| distance > 0)?;
        let count = length(lengths & 15, &mut bytes)? + 4;
        // It may repeat what it has just written.
        for at in from..from + count {
            out.push(out[at]);
        }
        token = bytes.next();
    }
    Some(())
}

fn length(short: u8, bytes: &mut impl Iterator<Item = u8>) -> Option<usize> {
    let mut length = usize::from(short);
    if short == 15 {
        loop {
            let more = bytes.next()?;
            length += usize::from(more);
            if more != 255 {
                break;
            }
        }
    }
    Some(length)
}

/// Legacy LZ4 frame holding the data as a single uncompressed run.
fn lz4_legacy(raw: &[u8]) -> Vec<u8> {
    let mut block = Vec::with_capacity(raw.len() + raw.len() / 255 + 16);
    if raw.len() < 15 {
        block.push((raw.len() as u8) << 4);
    } else {
        let rest = raw.len() - 15;
        block.push(0xf0);
        block.resize(block.len() + rest / 255, 0xff);
        block.push((rest % 255) as u8);
    }
    block.extend(raw);
    let mut frame = LZ4.to_vec();
    frame.extend((block.len() as u32).to_le_bytes());
    frame.extend(block);
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_bytes_are_unpacked() {
        // "ab", then six bytes from two back, then "c" alone.
        let mut frame = LZ4.to_vec();
        let block = [0x22, b'a', b'b', 2, 0, 0x10, b'c'];
        frame.extend((block.len() as u32).to_le_bytes());
        frame.extend(block);
        assert_eq!(unpacked(&frame).unwrap(), b"ababababc");
    }

    #[test]
    fn long_runs_come_back_whole() {
        for length in [0, 14, 15, 269, 270, 271, 5000] {
            let raw: Vec<u8> = (0..length).map(|byte| (byte * 7) as u8).collect();
            assert_eq!(unpacked(&lz4_legacy(&raw)).unwrap(), raw, "{length}");
        }
    }

    #[test]
    fn a_broken_frame_is_refused_and_does_no_harm() {
        let whole = lz4_legacy(b"something long enough to break");
        for length in 0..whole.len() - 1 {
            let _ = unpacked(&whole[..length]);
        }
        let nothing_to_repeat = [&LZ4[..], &3_u32.to_le_bytes(), &[0x00, 9, 0]].concat();
        assert_eq!(unpacked(&nothing_to_repeat), None);
        assert_eq!(unpacked(b"STOCK"), None);
    }
}
