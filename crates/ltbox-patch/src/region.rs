//! Region patching — DTB property edits for PRC↔ROW conversion.
//!
//! Patches vendor_boot.img and the proinfo channel field. Country codes live in
//! [`crate::country`].

use fs_err as fs;
use std::path::{Path, PathBuf};

use crate::avb::AvbImageInfo;
use crate::{avb, key_map};
use ltbox_core::{
    LtboxError, Result,
    model::{fingerprint_model_match, fingerprint_names_known_model, known_model},
};
use tracing::info;

/// Outcome of validating an image's fingerprint against a device model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelValidation {
    /// Fingerprint present and matches `device_model`. Safe to proceed.
    Match { fingerprint: String },
    /// Fingerprint present but does NOT match `device_model`. The
    /// firmware is for a different model — caller should abort.
    Mismatch {
        fingerprint: String,
        device_model: String,
    },
    /// Fingerprint present but names no known model (a custom ROM that uses
    /// an unrecognized codename), while `device_model` is a known model. The
    /// fingerprint cannot contradict the device; the caller may proceed as the
    /// detected model, and must say so.
    Unidentified {
        fingerprint: String,
        device_model: String,
    },
    /// No fingerprint property in the AVB image (older firmware). The caller decides.
    Missing,
}

/// Check an AVB-extracted image against the ADB-reported device model. Reads the
/// build fingerprint via [`avb::build_fingerprint`] (preferring
/// `com.android.build.system.fingerprint`, so a vbmeta_system image works
/// directly) and matches the device model as a bounded token.
///
/// A fingerprint that names no known model is [`ModelValidation::Unidentified`]
/// when `device_model` is a known model, and a mismatch otherwise. One that
/// names a different known model is always a mismatch.
///
/// Spaces in `device_model` are stripped to tolerate `"TB 320FC"`-style
/// `ro.product.model` reads. The shared matcher also treats the LAVIE Tab 9QHD1
/// token as TB320FC.
pub fn validate_device_model(info: &AvbImageInfo, device_model: &str) -> ModelValidation {
    classify_fingerprint(avb::build_fingerprint(info), device_model)
}

fn classify_fingerprint(fingerprint: Option<String>, device_model: &str) -> ModelValidation {
    let normalized = device_model.replace(' ', "");

    match fingerprint {
        None => ModelValidation::Missing,
        Some(fp) if normalized.is_empty() => ModelValidation::Match { fingerprint: fp },
        Some(fp) if fingerprint_model_match(&fp, &normalized) => {
            ModelValidation::Match { fingerprint: fp }
        }
        Some(fp) if !fingerprint_names_known_model(&fp) && known_model(&normalized).is_some() => {
            ModelValidation::Unidentified {
                fingerprint: fp,
                device_model: normalized,
            }
        }
        Some(fp) => ModelValidation::Mismatch {
            fingerprint: fp,
            device_model: normalized,
        },
    }
}

/// Direction of region conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionTarget {
    Prc,
    Row,
}

impl RegionTarget {
    fn parse(value: &[u8]) -> Option<Self> {
        match value {
            b"PRC\0" => Some(Self::Prc),
            b"ROW\0" => Some(Self::Row),
            _ => None,
        }
    }

    fn bytes(self) -> &'static [u8; 4] {
        match self {
            Self::Prc => b"PRC\0",
            Self::Row => b"ROW\0",
        }
    }
}

#[derive(Default)]
struct Regions {
    values: Vec<(usize, RegionTarget)>,
    product: Option<RegionTarget>,
}

impl Regions {
    fn detected(&self) -> DetectedRegion {
        match (
            self.values.iter().any(|v| v.1 == RegionTarget::Prc),
            self.values.iter().any(|v| v.1 == RegionTarget::Row),
        ) {
            (true, false) => DetectedRegion::Prc,
            (false, true) => DetectedRegion::Row,
            (true, true) => DetectedRegion::Mixed,
            (false, false) => DetectedRegion::Unknown,
        }
    }
}

fn invalid() -> LtboxError {
    LtboxError::Patch("Invalid vendor_boot layout or flattened device tree".into())
}

fn word(data: &[u8], offset: usize) -> Result<[u8; 4]> {
    data.get(offset..)
        .and_then(|tail| tail.first_chunk())
        .copied()
        .ok_or_else(invalid)
}

fn dtb_section(data: &[u8]) -> Result<std::ops::Range<usize>> {
    let field = |offset| word(data, offset).map(|bytes| u32::from_le_bytes(bytes) as usize);
    let version = field(8)?;
    let page = field(12)?;
    let header = field(2096)?;
    if !data.starts_with(b"VNDRBOOT")
        || version < 3
        || !page.is_power_of_two()
        || header < if version == 3 { 2112 } else { 2128 }
        || header > page
    {
        return Err(invalid());
    }
    let advance = |start: usize, size: usize| {
        start
            .checked_add(size)
            .and_then(|end| end.checked_next_multiple_of(page))
            .ok_or_else(invalid)
    };
    let start = advance(page, field(24)?)?;
    let size = field(2100)?;
    let mut end = advance(start, size)?;
    if version >= 4 {
        end = advance(advance(end, field(2112)?)?, field(2124)?)?;
    }
    if size == 0 || end > data.len() {
        return Err(invalid());
    }
    Ok(start..start + size)
}

fn c_string(bytes: &[u8]) -> Result<&[u8]> {
    let end = bytes.iter().position(|&b| b == 0).ok_or_else(invalid)?;
    Ok(&bytes[..end])
}

fn scan_tree(tree: &[u8], base: usize, result: &mut Regions) -> Result<()> {
    let field = |offset| word(tree, offset).map(|bytes| u32::from_be_bytes(bytes) as usize);
    // Version 17 is the only layout whose header carries size_dt_struct.
    if field(20)? < 17 || field(24)? > 17 {
        return Err(invalid());
    }
    let start = field(8)?;
    let names = field(12)?;
    let structure = tree
        .get(start..)
        .and_then(|tail| tail.get(..field(36).ok()?))
        .ok_or_else(invalid)?;
    let strings = tree
        .get(names..)
        .and_then(|tail| tail.get(..field(32).ok()?))
        .ok_or_else(invalid)?;
    if start < 40 || start + structure.len() > names {
        return Err(invalid());
    }
    let mut cursor = 0;
    let mut depth = 0usize;
    let mut product = false;
    let mut root = false;
    // All padding is relative to this structure, even when the preceding DTB has odd size.
    loop {
        let token = u32::from_be_bytes(word(structure, cursor)?);
        cursor += 4;
        match token {
            1 => {
                let name = c_string(&structure[cursor..])?;
                if depth == 0 {
                    if root || !name.is_empty() {
                        return Err(invalid());
                    }
                    root = true;
                } else if depth == 1 {
                    product = name == b"product_region";
                }
                depth += 1;
                cursor = (cursor + name.len() + 1).next_multiple_of(4);
            }
            2 => depth = depth.checked_sub(1).ok_or_else(invalid)?,
            3 if depth > 0 => {
                let len = u32::from_be_bytes(word(structure, cursor)?) as usize;
                let nameoff = u32::from_be_bytes(word(structure, cursor + 4)?) as usize;
                let name = c_string(strings.get(nameoff..).ok_or_else(invalid)?)?;
                cursor += 8;
                let value = structure[cursor..].get(..len).ok_or_else(invalid)?;
                if let Some(region) = RegionTarget::parse(value) {
                    if depth == 1 && name == b"region_country" {
                        result.values.push((base + start + cursor, region));
                    } else if depth == 2 && product && name == b"build_region" {
                        result.product.get_or_insert(region);
                    }
                }
                cursor = (cursor + len).next_multiple_of(4);
            }
            4 => {}
            9 if root && depth == 0 && structure[cursor..].iter().all(|&b| b == 0) => return Ok(()),
            _ => return Err(invalid()),
        }
    }
}

fn scan(data: &[u8]) -> Result<Regions> {
    let section = dtb_section(data)?;
    let mut result = Regions::default();
    let mut base = section.start;
    while base < section.end {
        let tail = &data[base..section.end];
        let size = u32::from_be_bytes(word(tail, 4)?) as usize;
        if !tail.starts_with(&0xd00dfeedu32.to_be_bytes()) || size < 40 {
            return Err(invalid());
        }
        scan_tree(tail.get(..size).ok_or_else(invalid)?, base, &mut result)?;
        base += size;
    }
    Ok(result)
}

/// Read the detection-only /product_region/build_region property.
/// `Ok(None)` means a valid vendor_boot without the property; an unreadable or
/// malformed image is an error, never "no marker".
pub fn detect_product_region(vendor_boot_path: &Path) -> Result<Option<RegionTarget>> {
    let data = fs::read(vendor_boot_path).map_err(|e| {
        LtboxError::Patch(format!("Cannot read {}: {e}", vendor_boot_path.display()))
    })?;
    Ok(scan(&data)?.product)
}

struct VendorBoot {
    data: Vec<u8>,
    info: AvbImageInfo,
    size: usize,
    regions: Regions,
}

impl VendorBoot {
    fn read(path: &Path) -> Result<Self> {
        let (info, size) = avb::vendor_boot_info(path)?;
        let data = fs::read(path)
            .map_err(|e| LtboxError::Patch(format!("Cannot read {}: {e}", path.display())))?;
        let size = usize::try_from(size).map_err(|_| invalid())?;
        let footer_start = data
            .len()
            .checked_sub(avbtool_rs::parser::AVB_FOOTER_SIZE as usize)
            .ok_or_else(invalid)?;
        let footer = avbtool_rs::parser::AvbFooter::from_reader(&data[footer_start..])
            .map_err(|e| LtboxError::Avb(format!("Invalid vendor_boot footer: {e}")))?;
        if data.len() as u64 != info.partition_size
            || footer.original_image_size != size as u64
            || footer.original_image_size > footer.vbmeta_offset
            || footer
                .vbmeta_offset
                .checked_add(footer.vbmeta_size)
                .is_none_or(|end| end > footer_start as u64)
        {
            return Err(invalid());
        }
        let regions = scan(&data[..size])?;
        Ok(Self {
            data,
            info,
            size,
            regions,
        })
    }

    fn patch(&self, output: &Path, target: RegionTarget) -> Result<usize> {
        if self.regions.values.is_empty() {
            return Err(LtboxError::Patch(
                "vendor_boot has no region_country property to convert".into(),
            ));
        }
        let mut patched = self.data.clone();
        let mut count = 0;
        for &(offset, old) in &self.regions.values {
            if old != target {
                patched[offset..offset + 4].copy_from_slice(target.bytes());
                count += 1;
            }
        }
        let mut cursor = 0;
        let mut expected = 0;
        for &(offset, old) in &self.regions.values {
            if old != target {
                if patched[cursor..offset] != self.data[cursor..offset]
                    || &patched[offset..offset + 4] != target.bytes()
                {
                    return Err(LtboxError::Patch(
                        "Unexpected vendor_boot region edit".into(),
                    ));
                }
                cursor = offset + 4;
                expected += 1;
            }
        }
        let after = scan(&patched[..self.size])?;
        if patched[cursor..] != self.data[cursor..]
            || count != expected
            || after.values.len() != self.regions.values.len()
            || !after.detected().matches_target(target)
        {
            return Err(LtboxError::Patch(
                "vendor_boot region verification failed".into(),
            ));
        }
        fs::write(output, patched)
            .map_err(|e| LtboxError::Patch(format!("Cannot write {}: {e}", output.display())))?;
        Ok(count)
    }
}

/// Re-read a converted, re-footered `output` and prove that its payload differs
/// from `source` only inside the source's region values and now reads `target`.
pub fn verify_converted_vendor_boot(
    source: &Path,
    output: &Path,
    target: RegionTarget,
) -> Result<()> {
    let before = VendorBoot::read(source)?;
    let after = VendorBoot::read(output)?;
    let failed = || LtboxError::Patch("converted vendor_boot verification failed".into());
    if after.size != before.size || after.regions.values.len() != before.regions.values.len() {
        return Err(failed());
    }
    let mut cursor = 0;
    for &(offset, _) in &before.regions.values {
        if after.data[cursor..offset] != before.data[cursor..offset] {
            return Err(failed());
        }
        cursor = offset + 4;
    }
    if after.data[cursor..after.size] != before.data[cursor..before.size]
        || !after.regions.detected().matches_target(target)
    {
        return Err(failed());
    }
    Ok(())
}

/// Inspect root region_country properties and return the number of recognized values.
pub fn detect_vendor_boot_region(path: &Path) -> Result<(DetectedRegion, usize)> {
    let image = VendorBoot::read(path)?;
    Ok((image.regions.detected(), image.regions.values.len()))
}

/// Region markers currently present in `vendor_boot.img`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedRegion {
    Prc,
    Row,
    Mixed,
    Unknown,
}

impl DetectedRegion {
    fn matches_target(self, target: RegionTarget) -> bool {
        matches!(
            (self, target),
            (Self::Prc, RegionTarget::Prc) | (Self::Row, RegionTarget::Row)
        )
    }
}

/// Final region-converted vendor_boot/vbmeta AVB images written by
/// [`build_region_converted_avb_images`].
#[derive(Debug, Clone)]
pub struct RegionAvbOutput {
    pub vendor_boot: PathBuf,
    pub vbmeta: PathBuf,
    pub source_region: DetectedRegion,
    pub target: RegionTarget,
    pub replacement_count: usize,
}

/// Builder result. `Skipped` means the output folder was cleared and no files
/// were emitted because the source already matched the requested target.
#[derive(Debug, Clone)]
pub enum RegionAvbBuild {
    Built(RegionAvbOutput),
    Skipped {
        source_region: DetectedRegion,
        target: RegionTarget,
    },
}

/// Coarse build boundaries exposed to callers that present progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionBuildStage {
    Inspect,
    PatchVendorBoot,
    RebuildVbmeta,
}

/// Build the AVB-valid `vendor_boot.img` + `vbmeta.img` pair for region
/// conversion: copy `vendor_boot`, patch region bytes, add a new hash footer
/// with the original AVB parameters, then rebuild `vbmeta` with descriptors
/// refreshed from the patched `vendor_boot`.
pub fn build_region_converted_avb_images(
    firmware_dir: &Path,
    output_dir: &Path,
    target: RegionTarget,
    key_override: Option<&str>,
) -> Result<RegionAvbBuild> {
    build_region_converted_avb_images_with_progress(
        firmware_dir,
        output_dir,
        target,
        key_override,
        |_| {},
    )
}

/// Build region-converted vendor_boot/vbmeta AVB images while reporting stable coarse stages.
pub fn build_region_converted_avb_images_with_progress(
    firmware_dir: &Path,
    output_dir: &Path,
    target: RegionTarget,
    key_override: Option<&str>,
    mut on_stage: impl FnMut(RegionBuildStage),
) -> Result<RegionAvbBuild> {
    if output_dir.exists() {
        fs::remove_dir_all(output_dir).map_err(|e| {
            LtboxError::Patch(format!(
                "Cannot clear region output {}: {e}",
                output_dir.display()
            ))
        })?;
    }
    fs::create_dir_all(output_dir).map_err(|e| {
        LtboxError::Patch(format!(
            "Cannot create region output {}: {e}",
            output_dir.display()
        ))
    })?;

    let vendor_boot_src = firmware_dir.join("vendor_boot.img");
    let vbmeta_src = firmware_dir.join("vbmeta.img");
    if !vendor_boot_src.is_file() {
        return Err(LtboxError::FileNotFound(format!(
            "{}",
            vendor_boot_src.display()
        )));
    }
    if !vbmeta_src.is_file() {
        return Err(LtboxError::FileNotFound(format!(
            "{}",
            vbmeta_src.display()
        )));
    }

    on_stage(RegionBuildStage::Inspect);
    let image = VendorBoot::read(&vendor_boot_src)?;
    let source_region = image.regions.detected();
    info!("Region source={source_region:?}, target={target:?}");
    if source_region.matches_target(target) {
        info!("Source already matches target; output folder left empty");
        return Ok(RegionAvbBuild::Skipped {
            source_region,
            target,
        });
    }

    on_stage(RegionBuildStage::PatchVendorBoot);
    let vendor_boot_out = output_dir.join("vendor_boot.img");
    if image.regions.values.is_empty() {
        return Err(LtboxError::Patch(format!(
            "No region patterns were replaced in {} (source={source_region:?}, target={target:?})",
            vendor_boot_src.display()
        )));
    }

    let replacement_count = image.patch(&vendor_boot_out, target)?;
    info!("Region replacements: {replacement_count}");
    avb::add_hash_footer(&vendor_boot_out, &image.info, None, None)?;
    verify_converted_vendor_boot(&vendor_boot_src, &vendor_boot_out, target)?;
    info!(
        "Added AVB hash footer to vendor_boot: {}",
        vendor_boot_out.display()
    );

    on_stage(RegionBuildStage::RebuildVbmeta);
    let vbmeta_info = avb::extract_image_avb_info(&vbmeta_src)?;
    let vbmeta_out = output_dir.join("vbmeta.img");
    // `key_override` (testkey) re-signs the rebuilt vbmeta instead of using the
    // firmware's KEY_MAP key; the cross-region flash passes the testkey so the
    // vbmeta matches the device's root of trust.
    let resolved = match key_override {
        Some(spec) => Some(spec),
        None => key_map::key_spec_for_signed_pubkey(vbmeta_info.public_key_sha1.as_deref())
            .map_err(|key| {
                LtboxError::Avb(key_map::unresolved_signing_key_error("vbmeta.img", &key))
            })?,
    };
    let signing = match resolved {
        Some(key) => {
            // The override may use a different key size from the stock key.
            let algorithm = match key_override {
                Some(spec) => avb::algorithm_for_key_spec(spec).ok_or_else(|| {
                    LtboxError::Avb(format!("unknown AVB algorithm for key override {spec}"))
                })?,
                None => vbmeta_info.algorithm,
            };
            Some((key, algorithm))
        }
        None => None,
    };
    rebuild_region_vbmeta(
        &vbmeta_out,
        &vbmeta_src,
        &vendor_boot_out,
        &image.info,
        signing
            .as_ref()
            .map(|(key, algorithm)| (*key, algorithm.as_str())),
    )?;
    info!("Refreshed vbmeta descriptors: {}", vbmeta_out.display());

    Ok(RegionAvbBuild::Built(RegionAvbOutput {
        vendor_boot: vendor_boot_out,
        vbmeta: vbmeta_out,
        source_region,
        target,
        replacement_count,
    }))
}

/// Rebuild the parent and check its descriptor against the actual payload, including slot dumps.
pub fn rebuild_region_vbmeta(
    output: &Path,
    source: &Path,
    vendor_boot: &Path,
    original: &AvbImageInfo,
    signing: Option<(&str, &str)>,
) -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::{BufRead, BufReader, Read};

    let (_, size) = avb::vendor_boot_info(vendor_boot)?;
    if Some(size) != original.original_image_size {
        return Err(LtboxError::Avb(
            "vendor_boot original image size changed".into(),
        ));
    }
    if let Some((key, algorithm)) = signing {
        avb::rebuild_vbmeta_with_partition_descriptors(
            output,
            source,
            &[vendor_boot],
            key,
            Some(algorithm),
        )?;
    } else if !avb::rebuild_unsigned_owner(output, source, vendor_boot, "vendor_boot")? {
        // An unsigned parent without a vendor_boot descriptor pins nothing to check.
        info!("Unsigned vbmeta has no vendor_boot descriptor; copied as is");
        return Ok(());
    }

    // The upstream verifier looks up vendor_boot.img by name, which could
    // verify a different file for a slot-specific rescue dump.
    let descriptor = avb::hash_descriptor(output, "vendor_boot")?;
    if descriptor == avb::hash_descriptor(vendor_boot, "vendor_boot")?
        && let avbtool_rs::info::DescriptorInfo::Hash {
            image_size,
            hash_algorithm,
            salt,
            digest,
            ..
        } = descriptor
        && image_size == size
        && hash_algorithm == "sha256"
    {
        let mut hash = Sha256::new();
        hash.update(salt);
        let mut payload = BufReader::new(fs::File::open(vendor_boot)?).take(size);
        loop {
            let chunk = payload.fill_buf()?;
            let len = chunk.len();
            if len == 0 {
                break;
            }
            hash.update(chunk);
            payload.consume(len);
        }
        if payload.limit() == 0 && hash.finalize()[..] == digest {
            return Ok(());
        }
    }
    Err(LtboxError::Avb(
        "Rebuilt vendor_boot hash descriptor mismatch".into(),
    ))
}

/// Patch root region_country values, retaining the old footer until the caller rebuilds it.
pub fn patch_vendor_boot(input: &Path, output: &Path, target: RegionTarget) -> Result<usize> {
    VendorBoot::read(input)?.patch(output, target)
}

/// Replace the Xiaoxin Pro 13 / Idea Tab Pro Gen 2 `proinfo` channel field
/// from `consumer` to `commercial`. The shorter token must be NUL-delimited and
/// have two more NUL bytes after its terminator, so a NUL still follows the
/// longer replacement. An already-`commercial` image is a successful no-op.
pub fn patch_proinfo_channel(input: &Path, output: &Path) -> Result<bool> {
    const FROM: &[u8] = b"consumer";
    const TO: &[u8] = b"commercial";

    let mut data = fs::read(input)
        .map_err(|e| LtboxError::Patch(format!("Cannot read {}: {e}", input.display())))?;

    let commercial_present = data.windows(TO.len()).enumerate().any(|(i, window)| {
        window == TO && i > 0 && data[i - 1] == 0 && data.get(i + TO.len()) == Some(&0)
    });

    let consumer = data
        .windows(FROM.len())
        .enumerate()
        .find_map(|(i, window)| {
            (window == FROM && i > 0 && data[i - 1] == 0 && data.get(i + FROM.len()) == Some(&0))
                .then_some(i)
        });

    let Some(offset) = consumer else {
        if commercial_present {
            if input != output {
                fs::copy(input, output)
                    .map_err(|e| LtboxError::Patch(format!("Copy failed: {e}")))?;
            }
            return Ok(false);
        }
        return Err(LtboxError::Patch(
            "proinfo channel field not found".to_string(),
        ));
    };

    let terminator = offset + FROM.len();
    if data.get(terminator + 1) != Some(&0) || data.get(terminator + 2) != Some(&0) {
        return Err(LtboxError::Patch(
            "proinfo consumer channel lacks two trailing NUL bytes".to_string(),
        ));
    }

    data[offset..offset + TO.len()].copy_from_slice(TO);
    if &data[offset..offset + TO.len()] != TO || data.get(offset + TO.len()) != Some(&0) {
        return Err(LtboxError::Patch(
            "proinfo channel post-patch verification failed".to_string(),
        ));
    }

    fs::write(output, &data)
        .map_err(|e| LtboxError::Patch(format!("Cannot write {}: {e}", output.display())))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_fingerprint_separates_match_unidentified_and_mismatch() {
        let stock = "Lenovo/TB323FU/TB323FU:16/BQ2A/x:user/release-keys";
        let baldur = "Lenovo/lineage_baldur/baldur:17/CP2A/eng:userdebug/test-keys";
        let unknown = "Lenovo/lineage_foo/foo:17/CP2A/eng:userdebug/test-keys";
        let classify = |fp: &str, model: &str| classify_fingerprint(Some(fp.to_string()), model);

        assert!(matches!(
            classify(stock, "TB323FU"),
            ModelValidation::Match { .. }
        ));
        assert!(matches!(
            classify(baldur, "TB323FU"),
            ModelValidation::Match { .. }
        ));
        // Spaces in the device model are tolerated.
        assert!(matches!(
            classify(unknown, "TB 323FU"),
            ModelValidation::Unidentified { ref device_model, .. } if device_model == "TB323FU"
        ));
        // A fingerprint naming a different known model never falls back.
        assert!(matches!(
            classify(stock, "TB320FC"),
            ModelValidation::Mismatch { .. }
        ));
        assert!(matches!(
            classify(baldur, "TB320FC"),
            ModelValidation::Mismatch { .. }
        ));
        // Unidentified needs a known device model.
        assert!(matches!(
            classify(unknown, "Legion Y700"),
            ModelValidation::Mismatch { .. }
        ));
        assert!(matches!(
            classify(unknown, ""),
            ModelValidation::Match { .. }
        ));
        assert_eq!(
            classify_fingerprint(None, "TB323FU"),
            ModelValidation::Missing
        );
    }

    fn tree(value: &[u8; 4], product: bool) -> Vec<u8> {
        let strings = b"region_country\0unrelated\0build_region\0";
        let mut structure = vec![];
        let words = |v: &mut Vec<u8>, fields: &[u32]| {
            v.extend(fields.iter().flat_map(|x| x.to_be_bytes()));
        };
        words(&mut structure, &[1, 0, 3, 4, 0]);
        structure.extend(value);
        words(&mut structure, &[3, 4, 15]);
        structure.extend(b"PRC\0");
        if product {
            words(&mut structure, &[1]);
            structure.extend(b"product_region\0\0");
            words(&mut structure, &[3, 4, 25]);
            structure.extend(value);
            words(&mut structure, &[3, 4, 0]);
            structure.extend(b"PRC\0");
            words(&mut structure, &[2]);
        }
        words(&mut structure, &[2, 9]);
        let mut tree = vec![];
        let names = 56 + structure.len() as u32;
        words(
            &mut tree,
            &[
                0xd00dfeed,
                names + strings.len() as u32,
                56,
                names,
                40,
                17,
                16,
                0,
                strings.len() as u32,
                structure.len() as u32,
            ],
        );
        tree.resize(56, 0);
        tree.extend(structure);
        tree.extend(strings);
        tree
    }

    fn raw(first: &[u8; 4], second: &[u8; 4]) -> Vec<u8> {
        let mut dtbs = tree(first, false);
        assert_ne!(dtbs.len() % 4, 0);
        dtbs.extend(tree(second, true));
        let ramdisk = b".PRC IPRC PRC\0";
        let mut data = vec![0; 12288];
        data[..8].copy_from_slice(b"VNDRBOOT");
        for (offset, value) in [
            (8, 4u32),
            (12, 4096),
            (24, ramdisk.len() as u32),
            (2096, 2128),
            (2100, dtbs.len() as u32),
        ] {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        data[4096..4096 + ramdisk.len()].copy_from_slice(ramdisk);
        data[8192..8192 + dtbs.len()].copy_from_slice(&dtbs);
        data
    }

    fn fixture(path: &Path, partition: &str, first: &[u8; 4], second: &[u8; 4]) {
        fs::write(path, raw(first, second)).unwrap();
        avbtool_rs::footer::add_hash_footer(
            path,
            &avbtool_rs::footer::HashFooterArgs {
                partition_size: Some(128 * 1024),
                dynamic_partition_size: false,
                partition_name: partition.into(),
                hash_algorithm: "sha256".into(),
                salt: Some(vec![0x11, 0x22]),
                chain_partitions: Vec::new(),
                algorithm_name: "NONE".to_string(),
                key_spec: None,
                public_key_metadata: None,
                rollback_index: 7,
                flags: 0,
                rollback_index_location: 3,
                properties: vec![avbtool_rs::builder::PropertySpec {
                    key: "com.android.build.vendor_boot.os_version".to_string(),
                    value: b".PRC IPRC PRC\0".to_vec(),
                }],
                kernel_cmdlines: Vec::new(),
                include_descriptors_from_images: Vec::new(),
                release_string: None,
                append_to_release_string: None,
                output_vbmeta_image: None,
                do_not_append_vbmeta_image: false,
                use_persistent_digest: false,
                do_not_use_ab: false,
            },
        )
        .unwrap();
    }

    #[test]
    fn only_root_properties_change_even_in_unaligned_trees() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("vendor_boot.img");
        let out = temp.path().join("patched.img");
        fixture(&path, "vendor_boot", b"PRC\0", b"PRC\0");
        assert_eq!(
            detect_product_region(&path).unwrap(),
            Some(RegionTarget::Prc)
        );
        let mut expected = fs::read(&path).unwrap();
        for start in [8192, 8192 + tree(b"PRC\0", false).len()] {
            expected[start + 76..start + 80].copy_from_slice(b"ROW\0");
        }
        assert_eq!(
            patch_vendor_boot(&path, &out, RegionTarget::Row).unwrap(),
            2
        );
        assert!(fs::read(&out).unwrap() == expected);
        assert_eq!(
            detect_vendor_boot_region(&out).unwrap(),
            (DetectedRegion::Row, 2)
        );
        assert_eq!(
            detect_product_region(&out).unwrap(),
            Some(RegionTarget::Prc)
        );
        fixture(&path, "vendor_boot", b"PRC\0", b"ROW\0");
        assert_eq!(
            detect_product_region(&path).unwrap(),
            Some(RegionTarget::Row)
        );
        assert_eq!(
            detect_vendor_boot_region(&path).unwrap(),
            (DetectedRegion::Mixed, 2)
        );
        assert_eq!(
            patch_vendor_boot(&path, &out, RegionTarget::Prc).unwrap(),
            1
        );
    }

    #[test]
    fn rejects_wrong_partition_missing_footer_and_absent_or_malformed_properties() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("vendor_boot.img");
        let out = temp.path().join("patched.img");
        let patch = || patch_vendor_boot(&path, &out, RegionTarget::Row);
        fs::write(&path, raw(b"PRC\0", b"PRC\0")).unwrap();
        assert!(patch().is_err());
        fixture(&path, "boot", b"PRC\0", b"PRC\0");
        assert!(patch().is_err());
        fixture(&path, "vendor_boot", b"PRCX", b"XXX\0");
        assert_eq!(
            detect_vendor_boot_region(&path).unwrap(),
            (DetectedRegion::Unknown, 0)
        );
        assert!(patch().is_err());
        assert_eq!(detect_product_region(&path).unwrap(), None);
        fixture(&path, "vendor_boot", b"PRC\0", b"PRC\0");
        let mut data = fs::read(&path).unwrap();
        let size = u32::from_le_bytes(data[2100..2104].try_into().unwrap());
        data[2100..2104].copy_from_slice(&(size + 1).to_le_bytes());
        fs::write(&path, data).unwrap();
        assert!(patch().is_err());
        assert!(!out.exists());
    }

    #[test]
    fn unsigned_parent_tracks_the_new_payload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vendor_boot.img");
        let parent = dir.path().join("vbmeta.img");
        fixture(&path, "vendor_boot", b"PRC\0", b"PRC\0");
        fs::write(&parent, avbtool_rs::image::load_vbmeta_blob(&path).unwrap()).unwrap();
        let result = build_region_converted_avb_images(
            dir.path(),
            &dir.path().join("out"),
            RegionTarget::Row,
            None,
        )
        .unwrap();
        let RegionAvbBuild::Built(output) = result else {
            panic!("expected converted image")
        };
        assert_eq!(output.replacement_count, 2);
        assert_eq!(
            avb::extract_image_avb_info(&output.vbmeta)
                .unwrap()
                .algorithm,
            "NONE"
        );
        assert_ne!(
            avb::hash_descriptor(&parent, "vendor_boot").unwrap(),
            avb::hash_descriptor(&output.vbmeta, "vendor_boot").unwrap()
        );
        avb::verify_root_backup(&output.vendor_boot, Some(&output.vbmeta), "vendor_boot").unwrap();
    }

    #[test]
    fn region_build_progress_stops_after_inspection_when_target_matches() {
        let firmware = tempfile::tempdir().unwrap();
        fixture(
            &firmware.path().join("vendor_boot.img"),
            "vendor_boot",
            b"ROW\0",
            b"ROW\0",
        );
        fs::write(firmware.path().join("vbmeta.img"), b"unused for no-op").unwrap();
        let output = tempfile::tempdir().unwrap();
        let mut stages = Vec::new();

        let result = build_region_converted_avb_images_with_progress(
            firmware.path(),
            output.path(),
            RegionTarget::Row,
            None,
            |stage| stages.push(stage),
        )
        .unwrap();

        assert!(matches!(result, RegionAvbBuild::Skipped { .. }));
        assert_eq!(stages, vec![RegionBuildStage::Inspect]);
    }

    #[test]
    fn patch_proinfo_channel_flips_consumer_to_commercial() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("proinfo.img");
        let out = dir.path().join("proinfo.patched.img");
        let mut data = vec![0u8; 0x2000];
        let build_marker = b"TB376FC_PRC/TB376FC_CN_OPEN_USER_release_build!";
        data[..build_marker.len()].copy_from_slice(build_marker);
        data[0x0e1a..0x0e22].copy_from_slice(b"consumer");
        fs::write(&src, &data).unwrap();

        assert!(patch_proinfo_channel(&src, &out).unwrap());
        let patched = fs::read(&out).unwrap();
        assert_eq!(&patched[0x0e1a..0x0e24], b"commercial");
        assert_eq!(patched[0x0e24], 0);
        assert_eq!(&patched[..build_marker.len()], &data[..build_marker.len()]);
    }

    #[test]
    fn patch_proinfo_channel_is_idempotent_for_commercial() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("proinfo.img");
        let out = dir.path().join("proinfo.patched.img");
        let mut data = vec![0u8; 256];
        data[32..42].copy_from_slice(b"commercial");
        fs::write(&src, &data).unwrap();

        assert!(!patch_proinfo_channel(&src, &out).unwrap());
        assert_eq!(fs::read(out).unwrap(), data);
    }

    #[test]
    fn patch_proinfo_channel_refuses_non_nul_trailing_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("proinfo.img");
        let out = dir.path().join("proinfo.patched.img");
        let mut data = vec![0u8; 256];
        data[32..40].copy_from_slice(b"consumer");
        data[41] = 1;
        fs::write(&src, data).unwrap();

        let error = patch_proinfo_channel(&src, &out).unwrap_err().to_string();
        assert!(error.contains("trailing NUL"), "got: {error}");
        assert!(!out.exists());
    }

    #[test]
    fn real_firmware_builds_region_avb_images_when_available() {
        let Some(dir) = std::env::var_os("LTBOX_REAL_FIRMWARE_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let vendor_boot_src = dir.join("vendor_boot.img");
        let vbmeta_src = dir.join("vbmeta.img");
        if !vendor_boot_src.is_file() || !vbmeta_src.is_file() {
            return;
        }

        if detect_vendor_boot_region(&vendor_boot_src).unwrap().0 != DetectedRegion::Row {
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        let output_dir = tmp.path().join("region");
        fs::create_dir_all(&output_dir).unwrap();
        fs::write(output_dir.join("vendor_boot.patched.img"), b"stale").unwrap();

        let built =
            build_region_converted_avb_images(&dir, &output_dir, RegionTarget::Prc, None).unwrap();

        let RegionAvbBuild::Built(output) = built else {
            panic!("ROW firmware should build a PRC output pair");
        };
        assert!(output.vendor_boot.is_file());
        assert!(output.vbmeta.is_file());
        assert!(output.replacement_count > 0);
        assert!(!output_dir.join("vendor_boot.patched.img").exists());

        let source_vendor_boot = fs::read(&vendor_boot_src).unwrap();
        let output_vendor_boot = fs::read(&output.vendor_boot).unwrap();
        assert_ne!(source_vendor_boot, output_vendor_boot);

        assert_eq!(
            fs::metadata(&output.vbmeta).unwrap().len(),
            fs::metadata(&vbmeta_src).unwrap().len()
        );
        let report = avb::image_info_report(&[output.vbmeta]).unwrap();
        assert!(report.contains("vendor_boot"));
    }
}
