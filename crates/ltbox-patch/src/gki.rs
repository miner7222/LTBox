//! GKI custom-kernel root — replaces the kernel blob inside `boot.img`
//! with one supplied by the user. Two input shapes accepted:
//!
//! * **AnyKernel3 zip**: `Image` / `kernel` / etc. pulled out via
//!   `extract_kernel_from_zip`.
//! * **Raw `boot.img`**: unpacked with magiskboot in a scratch subdir under
//!   `work_dir`, and its `kernel` is copied over the stock kernel
//!   (`extract_kernel_from_boot_img`), so any donor boot image works without
//!   repackaging as AnyKernel3.
//!
//! The patcher entry selects by extension (`.zip` or `.img`); anything else
//! errors before the stock unpack runs.
//!
//! Writes `work_dir/new-boot.img` for the subsequent AVB re-sign step.

use fs_err as fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use ltbox_core::{LtboxError, Result, live_tr};

use crate::boot;

/// Candidate kernel entry names inside AnyKernel3 zips; shortest path wins.
const CANDIDATES: &[&str] = &[
    "Image",
    "kernel",
    "Image.gz-dtb",
    "Image-dtb",
    "Image.gz",
    "zImage",
    "zImage-dtb",
];

/// Subdirectory under `work_dir` for unpacking a donor `boot.img`, kept apart
/// from the stock unpack so the two `kernel` files don't collide and the stock
/// dtb / ramdisk stay intact for the repack.
const CUSTOM_BOOT_SUBDIR: &str = "custom_kernel_extract";

/// Patch `boot.img` inside `work_dir` with a kernel sourced from
/// `kernel_src`. Branches on the source extension:
///
/// * `.zip` → AnyKernel3 layout, kernel pulled from the zip entry.
/// * `.img` → boot.img donor, unpacked in a scratch subdir to extract
///   its `kernel` blob.
///
/// Any other extension errors up front, before the stock unpack.
///
/// On success, writes `work_dir/new-boot.img`.
pub fn patch_boot(work_dir: &Path, kernel_src: &Path) -> Result<PathBuf> {
    // Validate the extension before the stock unpack: the GUI picker filters to
    // `.zip` / `.img`, but a typed path or stale recent-paths entry may not.
    let ext = kernel_src
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("zip") | Some("img") => {}
        other => {
            return Err(LtboxError::Patch(format!(
                "unsupported kernel source extension {:?} for {}; expected .zip or .img",
                other,
                kernel_src.display()
            )));
        }
    }

    let img_name = "boot.img";
    let img_path = work_dir.join(img_name);
    if !img_path.exists() {
        return Err(LtboxError::Patch(format!(
            "boot.img not found in {}",
            work_dir.display()
        )));
    }

    live_tr!("GKI", "log_gki_unpack_boot");
    boot::unpack(&img_path, work_dir)?;
    let kernel_dst = work_dir.join("kernel");
    if !kernel_dst.exists() {
        return Err(LtboxError::Patch(
            "magiskboot unpack did not produce a `kernel` file — boot image has no kernel".into(),
        ));
    }

    // Kernel-version sanity check — diagnostic only, catches wrong-kernel-family zips.
    if let Some(ver) = extract_linux_version(&kernel_dst) {
        live_tr!("GKI", "log_gki_stock_kver", version = ver);
    } else {
        live_tr!("GKI", "log_gki_stock_kver_missing");
    }

    live_tr!(
        "GKI",
        "log_gki_extracting_kernel",
        path = kernel_src.display()
    );
    match ext.as_deref() {
        Some("zip") => extract_kernel_from_zip(kernel_src, &kernel_dst)?,
        // Whitelist-validated above; the remaining variant is `.img`.
        _ => extract_kernel_from_boot_img(kernel_src, &kernel_dst, work_dir)?,
    }

    if let Some(ver) = extract_linux_version(&kernel_dst) {
        live_tr!("GKI", "log_gki_replacement_kver", version = ver);
    } else {
        live_tr!("GKI", "log_gki_replacement_kver_missing");
    }

    live_tr!("GKI", "log_gki_repack_boot");
    boot::repack(img_name, work_dir)?;
    let new_boot = work_dir.join("new-boot.img");
    if !new_boot.exists() {
        return Err(LtboxError::Patch(
            "magiskboot repack produced no new-boot.img".into(),
        ));
    }
    live_tr!("GKI", "log_patch_complete");
    Ok(new_boot)
}

/// Scan kernel binary for `"Linux version X.Y.Z …"` banner; returns `X.Y.Z`
/// or `None` if absent. Caller treats `None` as inconclusive.
fn extract_linux_version(kernel_path: &Path) -> Option<String> {
    let data = fs::read(kernel_path).ok()?;
    const MARKER: &[u8] = b"Linux version ";
    let idx = data.windows(MARKER.len()).position(|w| w == MARKER)?;
    let rest = &data[idx + MARKER.len()..];
    // Stop at first non-digit/dot to avoid trailing `(builder@host) #...` cruft.
    let mut out = String::new();
    for b in rest.iter().take(64) {
        if b.is_ascii_digit() || *b == b'.' {
            out.push(*b as char);
        } else {
            break;
        }
    }
    // Require two dots so partial matches don't slip through.
    if out.chars().filter(|c| *c == '.').count() >= 2 {
        Some(out)
    } else {
        None
    }
}

/// Pull the kernel out of a user-supplied donor `boot.img` and copy
/// it over `dst`. The donor is unpacked in an isolated subdir so the stock
/// unpack in `work_dir` (`kernel`, `ramdisk.cpio`, dtb, ...) isn't clobbered;
/// only `kernel` is transplanted.
///
/// The subdir is wiped on entry, and removed on success; a failure leaves it
/// for post-mortem.
fn extract_kernel_from_boot_img(boot_img: &Path, dst: &Path, work_dir: &Path) -> Result<()> {
    let scratch = work_dir.join(CUSTOM_BOOT_SUBDIR);
    if scratch.exists() {
        fs::remove_dir_all(&scratch)
            .map_err(|e| LtboxError::Patch(format!("clear scratch {}: {e}", scratch.display())))?;
    }
    fs::create_dir_all(&scratch)
        .map_err(|e| LtboxError::Patch(format!("create scratch {}: {e}", scratch.display())))?;
    boot::unpack(boot_img, &scratch)?;
    let donor_kernel = scratch.join("kernel");
    if !donor_kernel.exists() {
        return Err(LtboxError::Patch(format!(
            "donor boot image {} produced no `kernel` after magiskboot unpack — \
             not a recognised boot image format",
            boot_img.display()
        )));
    }
    validate_kernel_image(&donor_kernel, &boot_img.display())?;
    let copied = fs::copy(&donor_kernel, dst)
        .map_err(|e| LtboxError::Patch(format!("copy donor kernel: {e}")))?;
    // Best-effort: a leftover subdir is wiped by the next run.
    let _ = fs::remove_dir_all(&scratch);
    live_tr!(
        "GKI",
        "log_gki_staged",
        source = boot_img.display(),
        size = ltbox_core::log_format::bytes(copied)
    );
    Ok(())
}

fn extract_kernel_from_zip(zip_path: &Path, dst: &Path) -> Result<()> {
    let file =
        fs::File::open(zip_path).map_err(|e| LtboxError::Patch(format!("open kernel zip: {e}")))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| LtboxError::Patch(format!("kernel zip read: {e}")))?;

    // Per candidate: try exact archive-root match first, then basename match
    // preferring the shortest path so root `Image` beats `subdir/Image`.
    let names: Vec<String> = archive
        .file_names()
        .collect::<zip::result::ZipResult<Vec<_>>>()
        .map_err(|e| LtboxError::Patch(format!("kernel zip read: {e}")))?
        .into_iter()
        .filter(|n| !n.ends_with('/'))
        .map(|s| s.into_owned())
        .collect();

    let mut picked: Option<String> = None;
    'outer: for candidate in CANDIDATES {
        if let Some(n) = names.iter().find(|n| n.as_str() == *candidate) {
            picked = Some(n.clone());
            break;
        }
        let mut matches: Vec<&String> =
            names.iter().filter(|n| basename(n) == *candidate).collect();
        if !matches.is_empty() {
            matches.sort_by_key(|n| (n.matches('/').count(), n.to_lowercase()));
            let min_depth = matches[0].matches('/').count();
            let shallowest: Vec<&String> = matches
                .iter()
                .copied()
                .filter(|n| n.matches('/').count() == min_depth)
                .collect();
            if shallowest.len() > 1 {
                return Err(LtboxError::Patch(format!(
                    "kernel zip {} has {} ambiguous `{candidate}` entries ({}); \
                     supply a zip with a single kernel",
                    zip_path.display(),
                    shallowest.len(),
                    shallowest
                        .iter()
                        .map(|n| n.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            picked = Some(matches[0].clone());
            break 'outer;
        }
    }

    let name = picked.ok_or_else(|| {
        LtboxError::Patch(format!(
            "No kernel entry in {} (looked for {:?})",
            zip_path.display(),
            CANDIDATES
        ))
    })?;

    let mut entry = archive
        .by_name(&name)
        .map_err(|e| LtboxError::Patch(format!("kernel zip {name}: {e}")))?;
    // Stream to disk rather than pre-size a `Vec` from `size()`, which comes
    // from the untrusted zip header (OOM on a hostile zip). The 200 MiB cap,
    // well above any real boot kernel, also bounds a malformed stream.
    const MAX_KERNEL_BYTES: u64 = 200 * 1024 * 1024;
    let mut out = fs::File::create(dst)?;
    let copied = {
        // `take(MAX + 1)` so an exactly-MAX-byte kernel passes and only a
        // longer stream trips the cap.
        let mut limited = (&mut entry).take(MAX_KERNEL_BYTES + 1);
        std::io::copy(&mut limited, &mut out)?
    };
    if copied > MAX_KERNEL_BYTES {
        return Err(LtboxError::Patch(format!(
            "kernel zip entry {name} exceeds {MAX_KERNEL_BYTES} byte cap; \
             refusing to stage"
        )));
    }
    drop(entry);
    drop(out);
    validate_kernel_image(dst, &format!("kernel zip entry {name}"))?;
    live_tr!(
        "GKI",
        "log_gki_staged",
        source = name,
        size = ltbox_core::log_format::bytes(copied)
    );
    Ok(())
}

/// Refuse a staged kernel that is empty or does not start with a known kernel
/// format, before it is repacked into the boot image. Accepts an ARM64 `Image`
/// (magic at 0x38) and the gzip / LZ4 (legacy, frame) / xz / bzip2 containers.
/// `label` names the source in the error.
fn validate_kernel_image(path: &Path, label: &dyn std::fmt::Display) -> Result<()> {
    let mut head = Vec::with_capacity(KERNEL_HEAD_LEN);
    fs::File::open(path)
        .and_then(|f| f.take(KERNEL_HEAD_LEN as u64).read_to_end(&mut head))
        .map_err(|e| LtboxError::Patch(format!("read staged kernel from {label}: {e}")))?;
    if head.is_empty() {
        return Err(LtboxError::Patch(format!(
            "kernel from {label} is empty; refusing to repack"
        )));
    }
    let known = head.get(0x38..0x3c) == Some(b"ARM\x64".as_slice())
        || KERNEL_CONTAINER_MAGICS.iter().any(|m| head.starts_with(m));
    if !known {
        return Err(LtboxError::Patch(format!(
            "kernel from {label} is not a recognised kernel format (expected ARM64 Image, \
             gzip, LZ4, xz or bzip2); refusing to repack"
        )));
    }
    Ok(())
}

/// Bytes read to classify a kernel: covers the ARM64 magic at 0x38.
const KERNEL_HEAD_LEN: usize = 0x40;

/// Leading magics of compressed kernel payloads: gzip, LZ4 legacy, LZ4 frame,
/// xz, bzip2.
const KERNEL_CONTAINER_MAGICS: &[&[u8]] = &[
    &[0x1f, 0x8b],
    &[0x02, 0x21, 0x4c, 0x18],
    &[0x04, 0x22, 0x4d, 0x18],
    &[0xfd, b'7', b'z', b'X', b'Z', 0x00],
    b"BZh",
];

fn basename(path: &str) -> &str {
    match path.rfind('/') {
        Some(idx) => &path[idx + 1..],
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_standard_banner() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        fs::write(
            tmp.path(),
            b"\x00\x00padding\x00Linux version 6.6.118-android15-8-gabc (builder@host) ...",
        )
        .unwrap();
        assert_eq!(
            extract_linux_version(tmp.path()).as_deref(),
            Some("6.6.118")
        );
    }

    #[test]
    fn rejects_two_segment_version() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        fs::write(tmp.path(), b"junk Linux version 6.6 trailing").unwrap();
        assert_eq!(extract_linux_version(tmp.path()), None);
    }

    #[test]
    fn returns_none_without_banner() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        fs::write(tmp.path(), b"ELF\x7f random bytes no banner").unwrap();
        assert_eq!(extract_linux_version(tmp.path()), None);
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write;
        let mut archive = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, data) in entries {
            archive
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(data).unwrap();
        }
        archive.finish().unwrap();
    }

    fn arm64_image() -> Vec<u8> {
        let mut data = vec![0u8; 0x80];
        data[0x38..0x3c].copy_from_slice(b"ARM\x64");
        data
    }

    fn extract(entries: &[(&str, &[u8])]) -> (tempfile::TempDir, Result<()>) {
        let temp = tempfile::tempdir().unwrap();
        let zip = temp.path().join("k.zip");
        write_zip(&zip, entries);
        let result = extract_kernel_from_zip(&zip, &temp.path().join("kernel"));
        (temp, result)
    }

    #[test]
    fn zip_with_two_same_depth_kernels_is_ambiguous() {
        let image = arm64_image();
        let (_t, result) = extract(&[("a/Image", &image), ("b/Image", &image)]);
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("a/Image") && msg.contains("b/Image"), "{msg}");
    }

    #[test]
    fn zip_root_kernel_beats_subdir_kernel() {
        let image = arm64_image();
        let mut other = arm64_image();
        other[0] = 0x55;
        let (t, result) = extract(&[("sub/Image", &other), ("Image", &image)]);
        result.unwrap();
        assert_eq!(fs::read(t.path().join("kernel")).unwrap(), image);
    }

    #[test]
    fn zip_shallowest_unique_kernel_is_picked() {
        let image = arm64_image();
        let (t, result) = extract(&[("x/y/Image", &[0u8; 8]), ("x/Image", &image)]);
        result.unwrap();
        assert_eq!(fs::read(t.path().join("kernel")).unwrap(), image);
    }

    #[test]
    fn zip_empty_kernel_is_rejected() {
        let (_t, result) = extract(&[("Image", b"")]);
        assert!(result.unwrap_err().to_string().contains("empty"));
    }

    #[test]
    fn zip_non_kernel_bytes_are_rejected() {
        let (_t, result) = extract(&[("Image", b"\x13\x37random bytes that are no kernel at all")]);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("not a recognised kernel format")
        );
    }

    #[test]
    fn every_accepted_kernel_magic_passes() {
        // Literal signatures, not the production table, so a typo there fails.
        let magics: [&[u8]; 5] = [
            b"\x1f\x8b",                 // gzip
            b"\x02\x21\x4c\x18",         // LZ4 legacy
            b"\x04\x22\x4d\x18",         // LZ4 frame
            b"\xfd\x37\x7a\x58\x5a\x00", // xz
            b"\x42\x5a\x68",             // bzip2
        ];
        let mut samples: Vec<Vec<u8>> = vec![arm64_image()];
        for magic in magics {
            let mut data = magic.to_vec();
            data.extend_from_slice(b"payload");
            samples.push(data);
        }
        assert_eq!(samples.len(), 6);
        for data in &samples {
            let (_t, result) = extract(&[("Image", data)]);
            result.unwrap_or_else(|e| panic!("{:02x?} rejected: {e}", &data[..4]));
        }
    }

    #[test]
    fn validate_rejects_arm64_magic_at_wrong_offset() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let mut data = vec![0u8; 0x80];
        data[0x40..0x44].copy_from_slice(b"ARM\x64");
        fs::write(tmp.path(), data).unwrap();
        assert!(validate_kernel_image(tmp.path(), &"donor").is_err());
    }
}
