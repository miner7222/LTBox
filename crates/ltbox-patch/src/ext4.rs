//! Minimal read-only ext4 reader: locates a regular file's bytes in an image.
//!
//! Used to edit the country file (`/ccf`) of a `persist` dump exactly instead of
//! scanning the whole filesystem for 4-letter strings.
//!
//! The reader looks at the main filesystem as is. It does **not** replay the
//! journal: a dump with `needs_recovery` set is read without the pending
//! transactions. The file's data block itself is not journaled in ordered mode,
//! but the inode, extent and directory blocks that locate it are. A pending
//! transaction that moved or rewrote the file would therefore leave this reader
//! pointing at the old block: an edit there is lost when the journal replays.
//! Callers check that the old block still holds what they expect, so the stale
//! block cannot be another file's data, but they cannot tell that the edit will
//! survive replay.
//!
//! Supported: 1 KiB..64 KiB blocks, 32-bit and 64-bit group descriptors, extent
//! mapped files and directories, and directories with up to 12 direct blocks.
//! Not supported (reported as errors): `meta_bg`, inline data, indirect blocks,
//! files split over several extents or stored in uninitialized extents.

use ltbox_core::{LtboxError, Result};

const SB_OFFSET: u64 = 1024;
const EXT4_MAGIC: u16 = 0xEF53;
const EXTENT_MAGIC: u16 = 0xF30A;
const INCOMPAT_META_BG: u32 = 0x10;
const INCOMPAT_64BIT: u32 = 0x80;
const FL_EXTENTS: u32 = 0x80000;
const FL_INLINE_DATA: u32 = 0x1000_0000;
const S_IFMT: u16 = 0xF000;
const S_IFDIR: u16 = 0x4000;
const S_IFREG: u16 = 0x8000;
const ROOT_INODE: u64 = 2;
const MAX_EXTENT_DEPTH: u16 = 5;
const MAX_TREE_NODES: usize = 4096;
const UNINIT_EXTENT_LEN: u32 = 32768;

/// Where a regular file's content lives in an ext4 image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ext4FileExtent {
    /// Byte offset of the file's first byte inside the image.
    ///
    /// `0` for an empty file (it owns no blocks, so there is no location).
    pub offset: usize,
    /// File size in bytes (i_size).
    pub len: usize,
}

fn err(msg: impl Into<String>) -> LtboxError {
    LtboxError::Patch(format!("ext4: {}", msg.into()))
}

fn slice(image: &[u8], off: u64, len: u64) -> Result<&[u8]> {
    let end = off.checked_add(len).ok_or_else(|| err("offset overflow"))?;
    let (Ok(start), Ok(end)) = (usize::try_from(off), usize::try_from(end)) else {
        return Err(err("offset does not fit in memory"));
    };
    image.get(start..end).ok_or_else(|| {
        err(format!(
            "structure at 0x{off:x}+{len} lies past the image end ({} bytes)",
            image.len()
        ))
    })
}

fn u16_at(b: &[u8], at: usize) -> Result<u16> {
    b.get(at..at + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or_else(|| err("truncated structure"))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| err("truncated structure"))
}

/// A run of blocks: `len` blocks starting at logical block `logical`.
#[derive(Debug, Clone, Copy)]
struct Extent {
    logical: u64,
    phys: u64,
    len: u64,
    uninit: bool,
}

struct Fs<'a> {
    image: &'a [u8],
    block_size: u64,
    first_data_block: u64,
    inodes_per_group: u64,
    inode_size: u64,
    desc_size: u64,
    is_64bit: bool,
}

struct Inode {
    mode: u16,
    size: u64,
    flags: u32,
    i_block: [u8; 60],
}

impl<'a> Fs<'a> {
    fn parse(image: &'a [u8]) -> Result<Self> {
        let sb = slice(image, SB_OFFSET, 1024).map_err(|_| err("not an ext4 image"))?;
        if u16_at(sb, 0x38)? != EXT4_MAGIC {
            return Err(err("not an ext4 image (bad superblock magic)"));
        }
        let log_bs = u32_at(sb, 0x18)?;
        if log_bs > 6 {
            return Err(err(format!("unsupported block size shift {log_bs}")));
        }
        let block_size = 1024u64 << log_bs;
        let first_data_block = u64::from(u32_at(sb, 0x14)?);
        let inodes_per_group = u64::from(u32_at(sb, 0x28)?);
        if inodes_per_group == 0 {
            return Err(err("inodes_per_group is zero"));
        }
        let inode_size = if u32_at(sb, 0x4C)? == 0 {
            128
        } else {
            u64::from(u16_at(sb, 0x58)?)
        };
        if inode_size < 128 || inode_size > block_size {
            return Err(err(format!("unsupported inode size {inode_size}")));
        }
        let incompat = u32_at(sb, 0x60)?;
        if incompat & INCOMPAT_META_BG != 0 {
            return Err(err("meta_bg layout is not supported"));
        }
        let is_64bit = incompat & INCOMPAT_64BIT != 0;
        let desc_size = if is_64bit {
            u64::from(u16_at(sb, 0xFE)?)
        } else {
            32
        };
        if desc_size < if is_64bit { 64 } else { 32 } {
            return Err(err(format!(
                "unsupported group descriptor size {desc_size}"
            )));
        }
        Ok(Self {
            image,
            block_size,
            first_data_block,
            inodes_per_group,
            inode_size,
            desc_size,
            is_64bit,
        })
    }

    fn inode_offset(&self, ino: u64) -> Result<u64> {
        if ino == 0 {
            return Err(err("inode number 0"));
        }
        let group = (ino - 1) / self.inodes_per_group;
        let index = (ino - 1) % self.inodes_per_group;
        let gdt = self
            .first_data_block
            .checked_add(1)
            .and_then(|b| b.checked_mul(self.block_size))
            .ok_or_else(|| err("group descriptor table offset overflow"))?;
        let desc_off = group
            .checked_mul(self.desc_size)
            .and_then(|o| o.checked_add(gdt))
            .ok_or_else(|| err("group descriptor offset overflow"))?;
        let desc = slice(self.image, desc_off, self.desc_size)?;
        let mut table = u64::from(u32_at(desc, 0x08)?);
        if self.is_64bit {
            table |= u64::from(u32_at(desc, 0x28)?) << 32;
        }
        table
            .checked_mul(self.block_size)
            .and_then(|o| o.checked_add(index * self.inode_size))
            .ok_or_else(|| err("inode table offset overflow"))
    }

    fn read_inode(&self, ino: u64) -> Result<Inode> {
        let off = self.inode_offset(ino)?;
        let raw = slice(self.image, off, self.inode_size)?;
        let mut i_block = [0u8; 60];
        i_block.copy_from_slice(
            raw.get(0x28..0x28 + 60)
                .ok_or_else(|| err("truncated inode"))?,
        );
        let size = u64::from(u32_at(raw, 0x04)?) | (u64::from(u32_at(raw, 0x6C)?) << 32);
        Ok(Inode {
            mode: u16_at(raw, 0x00)?,
            size,
            flags: u32_at(raw, 0x20)?,
            i_block,
        })
    }

    /// All block runs of `inode`, sorted by logical block.
    fn extents(&self, inode: &Inode) -> Result<Vec<Extent>> {
        if inode.flags & FL_INLINE_DATA != 0 {
            return Err(err("inline data is not supported"));
        }
        let mut out = Vec::new();
        if inode.flags & FL_EXTENTS != 0 {
            let mut budget = MAX_TREE_NODES;
            self.walk_extent_node(&inode.i_block, None, &mut budget, &mut out)?;
        } else {
            let nblocks = inode.size.div_ceil(self.block_size);
            if nblocks > 12 {
                return Err(err("indirect blocks are not supported"));
            }
            for n in 0..nblocks as usize {
                let phys = u64::from(u32_at(&inode.i_block, n * 4)?);
                if phys != 0 {
                    out.push(Extent {
                        logical: n as u64,
                        phys,
                        len: 1,
                        uninit: false,
                    });
                }
            }
        }
        out.sort_by_key(|e| e.logical);
        Ok(out)
    }

    fn walk_extent_node(
        &self,
        node: &[u8],
        expect_depth: Option<u16>,
        budget: &mut usize,
        out: &mut Vec<Extent>,
    ) -> Result<()> {
        *budget = budget
            .checked_sub(1)
            .ok_or_else(|| err("extent tree is too large or cyclic"))?;
        if u16_at(node, 0)? != EXTENT_MAGIC {
            return Err(err("bad extent header magic"));
        }
        let entries = usize::from(u16_at(node, 2)?);
        let depth = u16_at(node, 6)?;
        if depth > MAX_EXTENT_DEPTH || expect_depth.is_some_and(|d| d != depth) {
            return Err(err("inconsistent extent tree depth"));
        }
        if entries > (node.len().saturating_sub(12)) / 12 {
            return Err(err("extent entry count exceeds the node"));
        }
        for i in 0..entries {
            let e = node
                .get(12 + i * 12..24 + i * 12)
                .ok_or_else(|| err("truncated extent node"))?;
            if depth == 0 {
                let raw_len = u32::from(u16_at(e, 4)?);
                let (len, uninit) = if raw_len > UNINIT_EXTENT_LEN {
                    (raw_len - UNINIT_EXTENT_LEN, true)
                } else {
                    (raw_len, false)
                };
                out.push(Extent {
                    logical: u64::from(u32_at(e, 0)?),
                    phys: u64::from(u32_at(e, 8)?) | (u64::from(u16_at(e, 6)?) << 32),
                    len: u64::from(len),
                    uninit,
                });
            } else {
                let child = u64::from(u32_at(e, 4)?) | (u64::from(u16_at(e, 8)?) << 32);
                let off = child
                    .checked_mul(self.block_size)
                    .ok_or_else(|| err("extent child offset overflow"))?;
                let block = slice(self.image, off, self.block_size)?;
                self.walk_extent_node(block, Some(depth - 1), budget, out)?;
            }
        }
        Ok(())
    }

    /// Look `name` up in directory inode `dir`; `Ok(None)` when absent.
    fn lookup(&self, dir: &Inode, name: &[u8]) -> Result<Option<u64>> {
        let extents = self.extents(dir)?;
        // A directory must map every block of its size: a hole, an empty extent or an
        // uninitialized one would hide entries and turn "present" into "absent".
        let needed = dir.size.div_ceil(self.block_size);
        let mut next = 0u64;
        for ext in &extents {
            if ext.uninit || ext.len == 0 || ext.logical != next {
                return Err(err(format!(
                    "directory block {next} is unmapped, empty or uninitialized"
                )));
            }
            next = next
                .checked_add(ext.len)
                .ok_or_else(|| err("directory extent length overflow"))?;
        }
        if next < needed {
            return Err(err(format!("directory maps {next} of its {needed} blocks")));
        }
        for ext in extents {
            for k in 0..ext.len {
                let logical = ext.logical.saturating_add(k);
                if logical.saturating_mul(self.block_size) >= dir.size {
                    return Ok(None);
                }
                let phys = ext
                    .phys
                    .checked_add(k)
                    .and_then(|b| b.checked_mul(self.block_size))
                    .ok_or_else(|| err("directory block offset overflow"))?;
                let block = slice(self.image, phys, self.block_size)?;
                if let Some(ino) = Self::search_block(block, name)? {
                    return Ok(Some(ino));
                }
            }
        }
        Ok(None)
    }

    fn search_block(block: &[u8], name: &[u8]) -> Result<Option<u64>> {
        let mut pos = 0usize;
        while pos + 8 <= block.len() {
            let ino = u32_at(block, pos)?;
            let rec_len = usize::from(u16_at(block, pos + 4)?);
            let name_len = usize::from(block[pos + 6]);
            if rec_len < 8 || pos + rec_len > block.len() {
                return Err(err(format!("bad directory entry rec_len {rec_len}")));
            }
            if ino != 0 {
                if 8 + name_len > rec_len {
                    return Err(err("directory entry name overruns its record"));
                }
                if &block[pos + 8..pos + 8 + name_len] == name {
                    return Ok(Some(u64::from(ino)));
                }
            }
            pos += rec_len;
        }
        Ok(None)
    }
}

/// `Ok(None)`: valid ext4 image, but no entry at `path`.
/// `Err`: not ext4, unsupported layout, out-of-range structure, or the entry is
/// not a regular file / not stored in one contiguous initialized extent.
///
/// An empty file owns no blocks; it is returned with `offset == 0, len == 0`.
pub fn find_file(image: &[u8], path: &str) -> Result<Option<Ext4FileExtent>> {
    let fs = Fs::parse(image)?;
    let mut ino = ROOT_INODE;
    let mut cur = fs.read_inode(ino)?;
    for comp in path.split('/').filter(|c| !c.is_empty()) {
        if cur.mode & S_IFMT != S_IFDIR {
            return Err(err(format!(
                "path component before '{comp}' in {path} is not a directory"
            )));
        }
        match fs.lookup(&cur, comp.as_bytes())? {
            Some(next) => ino = next,
            None => return Ok(None),
        }
        cur = fs.read_inode(ino)?;
    }
    if cur.mode & S_IFMT != S_IFREG {
        return Err(err(format!("{path} is not a regular file")));
    }
    let runs = fs.extents(&cur)?;
    if cur.size == 0 {
        if runs.is_empty() {
            return Ok(Some(Ext4FileExtent { offset: 0, len: 0 }));
        }
        return Err(err(format!("{path} has size 0 but owns blocks")));
    }
    // Merge neighbouring runs that continue each other logically and physically.
    let mut merged: Vec<Extent> = Vec::new();
    for run in runs.into_iter().filter(|r| r.len > 0) {
        if let Some(last) = merged.last_mut().filter(|last| {
            !last.uninit
                && !run.uninit
                && last.logical.checked_add(last.len) == Some(run.logical)
                && last.phys.checked_add(last.len) == Some(run.phys)
        }) {
            last.len += run.len;
            continue;
        }
        merged.push(run);
    }
    let [run] = merged.as_slice() else {
        return Err(err(format!(
            "{path} is not stored in a single contiguous extent ({} runs)",
            merged.len()
        )));
    };
    if run.uninit {
        return Err(err(format!("{path} is stored in an uninitialized extent")));
    }
    if run.logical != 0 {
        return Err(err(format!("{path} does not start at logical block 0")));
    }
    if run.len.saturating_mul(fs.block_size) < cur.size {
        return Err(err(format!("{path} extent is shorter than its size")));
    }
    let offset = run
        .phys
        .checked_mul(fs.block_size)
        .ok_or_else(|| err("file offset overflow"))?;
    slice(image, offset, cur.size).map_err(|e| err(format!("{path} data is out of range: {e}")))?;
    let (Ok(offset), Ok(len)) = (usize::try_from(offset), usize::try_from(cur.size)) else {
        return Err(err("file location does not fit in memory"));
    };
    Ok(Some(Ext4FileExtent { offset, len }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn gunzip(gz: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(gz)
            .read_to_end(&mut out)
            .expect("fixture decompresses");
        out
    }

    fn img_32bit() -> Vec<u8> {
        gunzip(include_bytes!("../tests/data/ext4_ccf_cnix_32bit.img.gz"))
    }

    fn img_64bit() -> Vec<u8> {
        gunzip(include_bytes!(
            "../tests/data/ext4_ccf_cnix_64bit_csum.img.gz"
        ))
    }

    fn check_ccf_fixture(img: &[u8]) {
        assert_eq!(
            find_file(img, "/ccf").unwrap(),
            Some(Ext4FileExtent {
                offset: 0x8000,
                len: 4
            })
        );
        assert_eq!(&img[0x8000..0x8004], b"CNIX");
        let pass = find_file(img, "/pass").unwrap().expect("/pass exists");
        assert_eq!(&img[pass.offset..pass.offset + pass.len], b"PASS");
        // Entries past the first directory block prove the multi-block walk.
        assert!(
            find_file(img, "/file_with_a_long_name_120")
                .unwrap()
                .is_some()
        );
        assert!(find_file(img, "/log.txt").unwrap().is_some());
        assert_eq!(find_file(img, "/missing").unwrap(), None);
        assert_eq!(find_file(img, "/missing/deeper").unwrap(), None);
    }

    #[test]
    fn finds_ccf_in_32bit_image() {
        check_ccf_fixture(&img_32bit());
    }

    #[test]
    fn finds_ccf_in_64bit_csum_image() {
        check_ccf_fixture(&img_64bit());
    }

    #[test]
    fn image_without_ccf_returns_none() {
        let img = gunzip(include_bytes!("../tests/data/ext4_no_ccf.img.gz"));
        assert_eq!(find_file(&img, "/ccf").unwrap(), None);
        assert!(find_file(&img, "/other").unwrap().is_some());
    }

    #[test]
    fn non_regular_and_non_directory_paths_are_errors() {
        let img = img_32bit();
        assert!(find_file(&img, "/").is_err());
        assert!(find_file(&img, "/ccf/inner").is_err());
    }

    #[test]
    fn not_ext4_is_an_error() {
        assert!(find_file(&vec![0u8; 8192], "/ccf").is_err());
        assert!(find_file(&[], "/ccf").is_err());
        let img = img_32bit();
        assert!(find_file(&img[..2048], "/ccf").is_err());
    }

    #[test]
    fn truncated_image_is_an_error_not_a_panic() {
        let img = img_32bit();
        for cut in [4096, 8192, 0x8000, 0x8002] {
            let _ = find_file(&img[..cut], "/ccf");
            let _ = find_file(&img[..cut], "/file_with_a_long_name_120");
        }
        assert!(find_file(&img[..0x8002], "/ccf").is_err());
    }

    #[test]
    fn corrupt_root_extent_header_is_an_error() {
        let mut img = img_32bit();
        let fs = Fs::parse(&img).unwrap();
        let at = fs.inode_offset(ROOT_INODE).unwrap() as usize + 0x28;
        img[at] = 0;
        img[at + 1] = 0;
        assert!(find_file(&img, "/ccf").is_err());
    }

    #[test]
    fn uninitialized_or_empty_directory_extent_is_an_error() {
        // First leaf entry of the root's in-inode extent tree: header (12) + ee_block (4).
        for raw_len in [0x8001u16, 0] {
            let mut img = img_32bit();
            let fs = Fs::parse(&img).unwrap();
            let at = fs.inode_offset(ROOT_INODE).unwrap() as usize + 0x28 + 12 + 4;
            img[at..at + 2].copy_from_slice(&raw_len.to_le_bytes());
            assert!(find_file(&img, "/ccf").is_err(), "ee_len {raw_len:#x}");
        }
    }

    #[test]
    fn zero_rec_len_is_an_error() {
        let mut img = img_64bit();
        let fs = Fs::parse(&img).unwrap();
        let root = fs.read_inode(ROOT_INODE).unwrap();
        let first = fs.extents(&root).unwrap()[0];
        let at = (first.phys * fs.block_size) as usize + 4;
        img[at] = 0;
        img[at + 1] = 0;
        assert!(find_file(&img, "/ccf").is_err());
    }

    #[test]
    fn find_file_does_not_mutate_or_panic_on_flipped_bytes() {
        let img = img_32bit();
        let fs = Fs::parse(&img).unwrap();
        let root_inode = fs.inode_offset(ROOT_INODE).unwrap() as usize;
        for i in 0..128 {
            let mut copy = img.clone();
            copy[root_inode + i] ^= 0xFF;
            let _ = find_file(&copy, "/ccf");
        }
    }

    #[test]
    fn real_persist_dump_ccf() {
        let Ok(dir) = std::env::var("LTBOX_TEST_COUNTRY_DUMPS_DIR") else {
            return;
        };
        let img = std::fs::read(std::path::Path::new(&dir).join("persist.img"))
            .expect("persist.img readable");
        let ccf = find_file(&img, "/ccf").unwrap();
        assert_eq!(
            ccf,
            Some(Ext4FileExtent {
                offset: 0x67B000,
                len: 4
            })
        );
        let bytes = &img[0x67B000..0x67B004];
        assert!(bytes.iter().all(u8::is_ascii_uppercase), "{bytes:?}");
    }
}
