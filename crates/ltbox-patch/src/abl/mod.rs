//! ABL (Android Bootloader) image inspection.
//!
//! One module owns the LZMA-wrapped LinuxLoader PE scan, AVB public-key
//! extraction, efisp loader detection, recent vulnerability checks, and the
//! shared summary fields the Advanced-menu analyzer and the flash wizard both
//! read.

mod device;
mod efisp;
mod key;
mod pe;
mod rollback;
mod vulns;

use std::path::Path;

use ltbox_core::{LtboxError, tr_args};
use sha2::{Digest, Sha256};

use crate::key_map::{self, KeyClass};
use pe::{Decoder, MAX_INPUT_SIZE, TieBreak};
pub use rollback::RollbackProtection;
pub use vulns::AblVulnerabilities;

/// Whether the reference detector finds an ungated efisp execution chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EfispLoad {
    Yes,
    No,
    #[default]
    Undetermined,
}

/// Result of one static vulnerability check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PatchState {
    Vulnerable,
    Patched,
    #[default]
    NotPresent,
}

/// One structurally valid AVB RSA public key blob embedded in the ABL PE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AblAvbKey {
    pub sha1: String,
    pub bits: u32,
    pub references: usize,
    pub raw_offset: usize,
}

/// Read-only summary of a local Qualcomm ABL image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AblAnalysis {
    pub file_size: u64,
    pub sha256: String,
    /// Primary model token found in the LinuxLoader, canonicalized when known.
    pub device_model: Option<&'static str>,
    /// Primary device codename found in the LinuxLoader.
    pub device_codename: Option<&'static str>,
    pub efisp_load: EfispLoad,
    /// Static AVB rollback protection found in the ABL file itself.
    pub rollback_protection: RollbackProtection,
    pub avb_key_sha1: Option<String>,
    pub avb_key_bits: Option<u32>,
    pub avb_key_references: Option<usize>,
    pub avb_key_class: KeyClass,
    pub avb_keys: Vec<AblAvbKey>,
    pub vulnerabilities: AblVulnerabilities,
}

/// Inspect a local ABL image (read-only, aborts before reading files larger
/// than the LZMA scan budget).
pub fn analyze_abl_file(path: &Path) -> Result<AblAnalysis, LtboxError> {
    let size = fs_err::metadata(path)?.len();
    if size > MAX_INPUT_SIZE as u64 {
        return Err(LtboxError::Avb(format!(
            "ABL image is too large to inspect ({size} bytes)"
        )));
    }
    let raw = fs_err::read(path)?;
    analyze_abl_bytes(&raw)
}

/// Inspect an ABL image already in memory.
pub fn analyze_abl_bytes(raw: &[u8]) -> Result<AblAnalysis, LtboxError> {
    if raw.len() > MAX_INPUT_SIZE {
        return Err(LtboxError::Avb(format!(
            "ABL image is too large to inspect ({} bytes)",
            raw.len()
        )));
    }
    let pe = pe::load_linuxloader(raw, Decoder::LzmaRust, TieBreak::Last)
        .map_err(|error| {
            LtboxError::Avb(tr_args!(
                "err_root_image_inspect_failed",
                image = "ABL",
                error = error
            ))
        })?
        .ok_or_else(|| LtboxError::Avb("ABL LinuxLoader EFI not found".to_string()))?;

    let keys = key::find_key_blobs(&pe);
    let (device_model, device_codename) = device::detect(&pe);
    let rollback_protection = rollback::inspect(&pe);
    let mut avb_keys: Vec<AblAvbKey> = keys
        .iter()
        .map(|found| AblAvbKey {
            sha1: key::fingerprint(&found.blob),
            bits: found.bits,
            references: found.references,
            raw_offset: found.raw_offset,
        })
        .collect();
    avb_keys.sort_unstable_by_key(|found| found.raw_offset);
    let selected = key::select_key(&keys);
    let avb_key_sha1 = selected.map(|found| key::fingerprint(&found.blob));
    let avb_key_bits = selected.map(|found| found.bits);
    let avb_key_references = selected.map(|found| found.references);
    let avb_key_class = key_map::classify_pubkey(avb_key_sha1.as_deref());

    // Keep the original detector's liblzma/first tie-break so efisp gating
    // verdicts do not change when the analyzer shares this module.
    let efisp_load = efisp::detect(raw);

    Ok(AblAnalysis {
        file_size: raw.len() as u64,
        sha256: lowercase_hex(&Sha256::digest(raw)),
        device_model,
        device_codename,
        efisp_load,
        rollback_protection,
        avb_key_sha1,
        avb_key_bits,
        avb_key_references,
        avb_key_class,
        avb_keys,
        vulnerabilities: vulns::inspect(&pe),
    })
}

/// Detect whether an ABL image loads efisp (reference detector parity).
#[must_use]
pub fn detect_efisp(data: &[u8]) -> EfispLoad {
    efisp::detect(data)
}

/// Extract the selected AVB public-key SHA-1 (lowercase hex) embedded in an ABL.
pub fn extract_avb_pubkey_sha1(path: &Path) -> Result<String, LtboxError> {
    analyze_abl_file(path)?
        .avb_key_sha1
        .ok_or_else(|| LtboxError::Avb("ABL AVB public-key blob not found".to_string()))
}

fn lowercase_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowercase_hex_pads_bytes() {
        assert_eq!(lowercase_hex(&[0, 1, 0xab, 0xff]), "0001abff");
    }

    #[test]
    #[ignore = "needs LTBOX_TEST_ABL_DIR=/path/to/abl/fixtures"]
    fn analyzes_local_abl_fixtures() {
        let raw_directory = std::env::var_os("LTBOX_TEST_ABL_DIR")
            .expect("LTBOX_TEST_ABL_DIR must point to the ABL fixture directory");
        let directory = Path::new(&raw_directory);
        let mut paths: Vec<_> = std::fs::read_dir(directory)
            .expect("read LTBOX_TEST_ABL_DIR")
            .map(|entry| entry.expect("read fixture directory entry").path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "elf"))
            .collect();
        paths.sort();
        assert!(
            !paths.is_empty(),
            "LTBOX_TEST_ABL_DIR contains no *.elf files"
        );
        for path in paths {
            let info = analyze_abl_file(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            println!(
                "{} size={} sha256={} model={:?} codename={:?} efisp={:?} rollback={:?} vulnerabilities={:?} key={:?} bits={:?} class={:?} keys={}",
                path.file_name().unwrap().to_string_lossy(),
                info.file_size,
                info.sha256,
                info.device_model,
                info.device_codename,
                info.efisp_load,
                info.rollback_protection,
                info.vulnerabilities,
                info.avb_key_sha1,
                info.avb_key_bits,
                info.avb_key_class,
                info.avb_keys.len(),
            );
            assert!(info.file_size > 0);
            assert_eq!(info.sha256.len(), 64);
            assert!(info.avb_key_sha1.is_some());
            assert!(!info.avb_keys.is_empty());
        }
    }
}
