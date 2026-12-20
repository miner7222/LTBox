//! Bounded zip-entry extraction.
//!
//! A zip entry's declared size (`ZipFile::size()`) comes from the untrusted
//! local header, so a hostile archive could OOM a `Vec::with_capacity(size)` /
//! `read_to_end` before any byte is read. [`copy_capped`] streams the entry to
//! disk under a hard upper bound instead.

use fs_err as fs;
use std::io::Read;
use std::path::Path;

use ltbox_core::{LtboxError, Result};

/// Upper bound for any single staged zip entry (Magisk APK payload libs,
/// KernelSU `.ko` / `ksuinit`): well above any real boot payload, yet it stops a
/// runaway stream from a corrupt or hostile archive. Matches the kernel cap in
/// [`crate::gki`].
pub(crate) const MAX_ENTRY_BYTES: u64 = 200 * 1024 * 1024;

/// Stream `src` into `dst`, refusing once more than `max` bytes have been
/// read. `label` names the entry in error messages. Returns the byte count
/// written.
///
/// Use this instead of `Vec::with_capacity(entry.size())` + `read_to_end`;
/// `size()` is untrusted.
pub(crate) fn copy_capped(
    src: impl Read,
    dst: &Path,
    max: u64,
    label: impl std::fmt::Display,
) -> Result<u64> {
    let mut out = fs::File::create(dst)
        .map_err(|e| LtboxError::Patch(format!("create {}: {e}", dst.display())))?;
    // `take(max + 1)` so an exactly-`max`-byte entry passes and only a larger
    // stream trips the cap.
    let copied = std::io::copy(&mut src.take(max + 1), &mut out)
        .map_err(|e| LtboxError::Patch(format!("extract {label}: {e}")))?;
    if copied > max {
        return Err(LtboxError::Patch(format!(
            "{label} exceeds {max} byte cap; refusing to stage"
        )));
    }
    Ok(copied)
}

/// Bytes of the ELF header needed to read `e_machine`.
const ELF_HEADER_PROBE: usize = 20;

/// `e_machine` of AArch64.
const EM_AARCH64: u16 = 183;

/// Require the staged file at `path` to be a non-empty ELF64 little-endian
/// AArch64 object (`7f 45 4c 46`, `EI_CLASS`=2, `EI_DATA`=1, `e_machine`=183).
/// `label` names the archive entry in the error.
pub(crate) fn require_aarch64_elf(path: &Path, label: impl std::fmt::Display) -> Result<()> {
    let mut head = Vec::with_capacity(ELF_HEADER_PROBE);
    fs::File::open(path)
        .and_then(|f| f.take(ELF_HEADER_PROBE as u64).read_to_end(&mut head))
        .map_err(|e| LtboxError::Patch(format!("read staged {label}: {e}")))?;
    if head.is_empty() {
        return Err(LtboxError::Patch(format!("{label} is empty")));
    }
    let machine = head.get(18..20).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let is_aarch64_elf64_le = head.starts_with(b"\x7fELF")
        && head.get(4) == Some(&2)
        && head.get(5) == Some(&1)
        && machine == Some(EM_AARCH64);
    if !is_aarch64_elf64_le {
        return Err(LtboxError::Patch(format!(
            "{label} is not an ELF64 little-endian AArch64 binary"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elf_header(class: u8, data: u8, machine: u16) -> Vec<u8> {
        let mut h = vec![0u8; 64];
        h[..4].copy_from_slice(b"\x7fELF");
        h[4] = class;
        h[5] = data;
        h[18..20].copy_from_slice(&machine.to_le_bytes());
        h
    }

    fn check(bytes: &[u8]) -> Result<()> {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f");
        fs::write(&path, bytes).unwrap();
        require_aarch64_elf(&path, "entry")
    }

    #[test]
    fn aarch64_elf_header_passes() {
        check(&elf_header(2, 1, 183)).unwrap();
    }

    #[test]
    fn empty_or_foreign_binaries_are_rejected() {
        assert!(check(b"").unwrap_err().to_string().contains("empty"));
        assert!(check(&elf_header(2, 1, 62)).is_err(), "x86-64");
        assert!(check(&elf_header(1, 1, 183)).is_err(), "ELF32");
        assert!(check(&elf_header(2, 2, 183)).is_err(), "big-endian");
        assert!(check(b"\x7fELF\x02\x01").is_err(), "truncated");
        assert!(check(b"MZ not an elf at all, just text").is_err());
    }

    #[test]
    fn under_cap_streams_all_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("out.bin");
        let data = vec![0xABu8; 1000];
        let n = copy_capped(&data[..], &dst, 4096, "under").unwrap();
        assert_eq!(n, 1000);
        assert_eq!(fs::read(&dst).unwrap(), data);
    }

    #[test]
    fn exact_cap_is_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("out.bin");
        let data = vec![1u8; 1000];
        let n = copy_capped(&data[..], &dst, 1000, "exact").unwrap();
        assert_eq!(n, 1000);
    }

    #[test]
    fn over_cap_rejected_without_buffering() {
        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("out.bin");
        let data = vec![2u8; 5000];
        let err = copy_capped(&data[..], &dst, 1000, "over").unwrap_err();
        match err {
            LtboxError::Patch(msg) => assert!(msg.contains("exceeds"), "got: {msg}"),
            other => panic!("expected Patch, got {other:?}"),
        }
    }
}
