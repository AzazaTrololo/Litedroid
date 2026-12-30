//! The disk with the data of a phone, before the phone is started first.
//!
//! The engine makes it from a file system that is 6 GB large, and Android
//! encrypts it in place, so the size cannot come from the image. Linux is able
//! to enlarge such a file system while it is in use, but the engine leaves a
//! mistake in what is set aside for that: the last of the reserved blocks is
//! missing in their list. This puts it right.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

const BLOCK: u64 = 4096;
const SUPERBLOCK: u64 = 1024;
/// The inode that lists the blocks reserved for growing.
const RESERVED: u64 = 7;
/// Checksums over everything, which this code does not renew.
const CHECKSUMS: u32 = 0x400;
/// Otherwise Linux would fill the lists of files of a large disk with zeros
/// soon after, and these take 4 GB on the disk of the computer.
const OPTIONS: &[u8] = b"noinit_itable\0";

/// Bytes left for data on a phone sold with so much storage. The rest is taken
/// by the system on a real one.
pub fn data_bytes(storage_gb: u32) -> u64 {
    let bytes = u64::from(storage_gb) * 1_000_000_000 / 16 * 15;
    bytes >> 20 << 20
}

/// Make the file system in this image ready to grow.
pub fn prepare(image: &Path) -> io::Result<()> {
    let file = File::options().read(true).write(true).open(image)?;
    let mut disk = Disk::new(file)?;
    let word = |at| SUPERBLOCK + at;
    let known = disk.number::<2>(word(0x38))? == 0xEF53
        && disk.number::<4>(word(0x18))? == 2 // blocks of 4 KB
        && disk.number::<4>(word(0x64))? & CHECKSUMS == 0
        && disk.number::<1>(word(0x200))? == 0;
    if !known {
        return Err(unknown("it has another file system"));
    }
    let groups = {
        let (blocks, each) = (disk.number::<4>(word(4))?, disk.number::<4>(word(0x20))?);
        u64::from(blocks.div_ceil(each.max(1)))
    };
    let spare = u64::from(disk.number::<2>(word(0xCE))?);
    // 32 bytes describe a group. The reserved blocks come after these.
    let first = (groups * 32).div_ceil(BLOCK);
    let last = first + spare - 1;
    if spare < 2 || last >= BLOCK / 4 {
        return Err(unknown("nothing is reserved for growing"));
    }

    let inodes = u64::from(disk.number::<4>(BLOCK + 8)?);
    let size = u64::from(disk.number::<2>(word(0x58))?);
    // Where an inode of a large file names its list of lists.
    let list = disk.number::<4>(inodes * BLOCK + (RESERVED - 1) * size + 40 + 13 * 4)?;
    let list = u64::from(list) * BLOCK;
    for entry in first..last {
        if u64::from(disk.number::<4>(list + entry * 4)?) != entry + 1 {
            return Err(unknown("the reserved blocks are not where they should be"));
        }
    }
    // Every reserved block lists its own copies, which stand side by side.
    let copies = disk.read::<{ BLOCK as usize }>(last * BLOCK)?;
    let (copies, _) = copies.as_chunks();
    let copies = copies.iter().flat_map(|copy| {
        let copy = u32::from_le_bytes(*copy);
        if copy == 0 { copy } else { copy + 1 }.to_le_bytes()
    });
    disk.write((last + 1) * BLOCK, &copies.collect::<Vec<_>>())?;
    disk.write(list, &0_u32.to_le_bytes())?;
    disk.write(list + last * 4, &(last as u32 + 1).to_le_bytes())?;
    disk.write(word(0x200), OPTIONS)?;
    disk.file.sync_all()
}

fn unknown(problem: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("an unknown kind of disk: {problem}"))
}

/// An image in the format "qcow2", as far as clusters exist in it.
struct Disk {
    file: File,
    cluster: u64,
    /// Where the tables with the places of clusters are.
    tables: Vec<u64>,
}

impl Disk {
    fn new(mut file: File) -> io::Result<Self> {
        let mut header = [0; 48];
        file.read_exact(&mut header)?;
        let number = |at: usize| u32::from_be_bytes([0, 1, 2, 3].map(|byte| header[at + byte]));
        let bits = number(20);
        if &header[..4] != b"QFI\xfb" || !(12..=21).contains(&bits) || number(36) > 1 << 16 {
            return Err(unknown("it is not qcow2"));
        }
        let start = u64::from(number(40)) << 32 | u64::from(number(44));
        let mut tables = vec![0; number(36) as usize * 8];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut tables)?;
        let tables = tables.as_chunks().0.iter().map(|entry| place(*entry)).collect();
        Ok(Self { file, cluster: 1 << bits, tables })
    }

    /// Where this byte of the disk stands in the file.
    fn seek(&mut self, at: u64) -> io::Result<()> {
        let missing = || unknown("a part that should be there is empty");
        let (number, inside) = (at / self.cluster, at % self.cluster);
        let each = self.cluster / 8;
        let table = self.tables.get((number / each) as usize).filter(|table| **table != 0);
        self.file.seek(SeekFrom::Start(table.ok_or_else(missing)? + number % each * 8))?;
        let mut entry = [0; 8];
        self.file.read_exact(&mut entry)?;
        let packed = entry[0] & 0x40 != 0;
        let cluster = Some(place(entry)).filter(|cluster| *cluster != 0 && !packed);
        self.file.seek(SeekFrom::Start(cluster.ok_or_else(missing)? + inside)).map(drop)
    }

    /// All reads and writes here stay inside one block, so inside a cluster.
    fn read<const SIZE: usize>(&mut self, at: u64) -> io::Result<[u8; SIZE]> {
        let mut bytes = [0; SIZE];
        self.seek(at)?;
        self.file.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn number<const SIZE: usize>(&mut self, at: u64) -> io::Result<u32> {
        let bytes = self.read::<SIZE>(at)?;
        Ok(bytes.iter().rev().fold(0, |sum, byte| sum << 8 | u32::from(*byte)))
    }

    fn write(&mut self, at: u64, bytes: &[u8]) -> io::Result<()> {
        self.seek(at)?;
        self.file.write_all(bytes)
    }
}

/// The address in an entry of a table, without the marks around it.
fn place(entry: [u8; 8]) -> u64 {
    u64::from_be_bytes(entry) & 0x00ff_ffff_ffff_fe00
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    const CLUSTER: usize = 1 << 16;
    /// Where the made-up list of reserved blocks and the table of inodes are.
    const LIST: usize = 500;
    const INODES: usize = 400;

    /// The beginning of a disk like the engine makes it, with its mistake.
    fn disk() -> Vec<u8> {
        let mut disk = vec![0; CLUSTER * 32];
        let mut put = |at: usize, bytes: &[u8]| disk[at..at + bytes.len()].copy_from_slice(bytes);
        let block = |number: usize| number * BLOCK as usize;
        for (at, value) in [(4, 48 * 32768_u32), (0x18, 2), (0x20, 32768), (0x38, 0xEF53)] {
            put(1024 + at, &value.to_le_bytes());
        }
        put(1024 + 0x58, &256_u16.to_le_bytes());
        put(1024 + 0xCE, &383_u16.to_le_bytes());
        put(block(1) + 8, &(INODES as u32).to_le_bytes());
        put(block(INODES) + 6 * 256 + 40 + 52, &(LIST as u32).to_le_bytes());
        put(block(LIST), &318_u32.to_le_bytes());
        for entry in 1..383_usize {
            put(block(LIST) + entry * 4, &(entry as u32 + 1).to_le_bytes());
        }
        for (at, group) in [1_u32, 3, 5].into_iter().enumerate() {
            put(block(383) + at * 4, &(group * 32768 + 383).to_le_bytes());
        }
        disk
    }

    /// The same as a file of the engine, its clusters in reverse order.
    fn image(name: &str, disk: &[u8]) -> PathBuf {
        let count = disk.len() / CLUSTER;
        let mut file = vec![0; CLUSTER * 3];
        file[..4].copy_from_slice(b"QFI\xfb");
        file[20..24].copy_from_slice(&16_u32.to_be_bytes());
        file[36..40].copy_from_slice(&1_u32.to_be_bytes());
        file[40..48].copy_from_slice(&(CLUSTER as u64).to_be_bytes());
        let mark = 1_u64 << 63;
        file[CLUSTER..CLUSTER + 8].copy_from_slice(&((CLUSTER as u64 * 2) | mark).to_be_bytes());
        for number in 0..count {
            let place = (3 + count - 1 - number) * CLUSTER;
            let entry = CLUSTER * 2 + number * 8;
            file[entry..entry + 8].copy_from_slice(&(place as u64 | mark).to_be_bytes());
        }
        for cluster in disk.chunks(CLUSTER).rev() {
            file.extend(cluster);
        }
        let path = std::env::temp_dir().join(format!("litedroid-{name}-{}", std::process::id()));
        fs::write(&path, file).unwrap();
        path
    }

    fn number(path: &Path, at: usize) -> u32 {
        Disk::new(File::open(path).unwrap()).unwrap().number::<4>(at as u64).unwrap()
    }

    #[test]
    fn the_last_reserved_block_gets_into_the_list() {
        let path = image("disk", &disk());
        prepare(&path).unwrap();
        let block = BLOCK as usize;
        assert_eq!(
            [0, 1, 382, 383, 384].map(|entry| number(&path, LIST * block + entry * 4)),
            [0, 2, 383, 384, 0]
        );
        let copies = [0, 1, 2, 3].map(|copy| number(&path, 384 * block + copy * 4));
        assert_eq!(copies, [32768 + 384, 3 * 32768 + 384, 5 * 32768 + 384, 0]);
        assert_eq!(number(&path, 1024 + 0x200).to_le_bytes(), *b"noin");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn another_disk_is_left_alone() {
        let mut other = disk();
        other[LIST * BLOCK as usize + 40] = 77;
        for (name, disk) in [("empty", vec![0; CLUSTER]), ("other", other)] {
            let path = image(name, &disk);
            let before = fs::read(&path).unwrap();
            assert!(prepare(&path).is_err(), "{name}");
            assert_eq!(fs::read(&path).unwrap(), before, "{name}");
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn the_system_takes_its_part() {
        assert_eq!(data_bytes(256) / 1_000_000_000, 239);
        assert_eq!(data_bytes(256) % (1 << 20), 0);
    }
}
