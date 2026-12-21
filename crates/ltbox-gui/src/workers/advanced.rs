//! Advanced-menu single-file workers: region convert, devinfo/country
//! patch, ARB patch, vbmeta rebuild, xml convert. Each takes one input
//! image and writes patched output.

use crate::{AblAnalysisReport, AblAnalysisRow, AdvAction, DeviceRegion, PhaseReporter};
use ltbox_core::{live_tr, tr_args};

/// Section separator `ltbox_patch::avb::image_info_report` puts between images.
const IMAGE_INFO_SEPARATOR: &str = "
================================================================

";

/// A country partition image from the Advanced folder, with the code found in it.
struct DetectedCountryImage {
    base: &'static str,
    name: String,
    src: std::path::PathBuf,
    layout: ltbox_patch::country::CountryLayout,
    detection: ltbox_patch::country::Detection,
}

/// The image whose code the target is derived from: the first non-persist image, else persist.
/// Non-persist images that disagree are an error `(names, message)`; the firmware never ships
/// them and picking one would silently rewrite the other to a code it did not hold.
/// `undetected` names the non-persist images present without a code: persist alone does not
/// set the target while one of them could hold a code the detector missed.
fn country_source<'a>(
    found: &'a [DetectedCountryImage],
    undetected: &[String],
) -> Result<Option<&'a DetectedCountryImage>, (String, String)> {
    let mut primary = found.iter().filter(|image| image.base != "persist");
    let Some(first) = primary.next() else {
        if let (Some(missing), Some(persist)) = (undetected.first(), found.first()) {
            return Err((
                missing.clone(),
                format!(
                    "{missing} has no detectable country code; {} alone does not set the target",
                    persist.name
                ),
            ));
        }
        return Ok(found.first());
    };
    if let Some(other) = primary.find(|image| image.detection.code != first.detection.code) {
        return Err((
            format!("{}, {}", first.name, other.name),
            format!(
                "{} {} vs {} {}",
                first.name, first.detection.code, other.name, other.detection.code
            ),
        ));
    }
    Ok(Some(first))
}

/// Inspect local image files, read-only: the per-image `avbtool info_image`
/// report, headed with how many images were inspected and how many carried AVB
/// metadata. A 0-byte file is reported as an invalid image, not as "no
/// metadata". Never touches a device.
pub(crate) fn image_info_report(paths: &[std::path::PathBuf]) -> Result<String, String> {
    if paths.is_empty() {
        return ltbox_patch::avb::image_info_report(paths).map_err(|e| e.to_string());
    }
    let mut sections = Vec::with_capacity(paths.len());
    let mut with_avb = 0usize;
    for path in paths {
        let empty = std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == 0);
        if empty {
            // Same two header lines the multi-image report prints, then the verdict.
            sections.push(format!(
                "Image:                   {}
File size:               0 bytes
{}",
                path.display(),
                ltbox_core::i18n::tr("adv_image_info_empty_file")
            ));
            continue;
        }
        let section = ltbox_patch::avb::image_info_report(std::slice::from_ref(path))
            .map_err(|e| e.to_string())?;
        // Ok only when the image parses as AVB (footer or vbmeta); plain and
        // malformed images already say so in their section.
        if ltbox_patch::avb::extract_image_avb_info(path).is_ok() {
            with_avb += 1;
        }
        sections.push(section);
    }
    let heading = tr_args!(
        "adv_image_info_result",
        count = paths.len().to_string(),
        avb = with_avb.to_string()
    );
    Ok(format!(
        "{heading}

{}",
        sections.join(IMAGE_INFO_SEPARATOR)
    ))
}

/// Inspect local ABL files read-only. Per-file inspection failures become
/// error rows so one bad file does not hide the other selected images.
pub(crate) fn analyze_abl_paths(paths: &[std::path::PathBuf]) -> AblAnalysisReport {
    let rows = paths
        .iter()
        .map(|path| AblAnalysisRow {
            path: path.clone(),
            result: ltbox_patch::abl::analyze_abl_file(path).map_err(|error| error.to_string()),
        })
        .collect();
    AblAnalysisReport { rows }
}

/// Prepare both images before modifying firmware. Backups are never overwritten.
pub(crate) fn patch_firmware_rollback(
    folder: &std::path::Path,
    target: crate::ManualRollbackIndices,
    phases: &PhaseReporter,
) -> Result<(), String> {
    use crate::workers::flash::manual::{
        build_manual_rollback_overlays, prepare_manual_rollback_plan,
    };
    use ltbox_patch::rollback::RollbackIndices;
    let names = ["boot.img", "vbmeta_system.img"];
    ltbox_core::live!("[ARB] {}", phases.marker(1));
    for name in names {
        if folder.join(format!("{name}.bak")).exists() {
            return Err(format!("Backup already exists: {name}.bak"));
        }
    }
    let plan = prepare_manual_rollback_plan(
        folder,
        RollbackIndices {
            boot: 0,
            vbmeta_system: 0,
        },
        Some(RollbackIndices {
            boot: target.boot,
            vbmeta_system: target.vbmeta_system,
        }),
    )?;
    let temporary = tempfile::tempdir_in(folder).map_err(|e| e.to_string())?;
    ltbox_core::live!("[ARB] {}", phases.marker(2));
    let overlays = build_manual_rollback_overlays(folder, &temporary.path().join("patched"), plan)?;
    // Reserve/copy both backups before either original can be changed.
    ltbox_core::live!("[ARB] {}", phases.marker(3));
    for name in names {
        let mut source = std::fs::File::open(folder.join(name)).map_err(|e| e.to_string())?;
        let mut backup = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(folder.join(format!("{name}.bak")))
            .map_err(|e| e.to_string())?;
        std::io::copy(&mut source, &mut backup).map_err(|e| e.to_string())?;
        backup.sync_all().map_err(|e| e.to_string())?;
    }
    ltbox_core::live!("[ARB] {}", phases.marker(4));
    for (partition, _, patched) in overlays {
        let name = match partition.as_str() {
            "boot_a" => "boot.img",
            "vbmeta_system_a" => "vbmeta_system.img",
            _ => return Err(format!("Unexpected rollback overlay: {partition}")),
        };
        if let Err(error) = std::fs::copy(&patched, folder.join(name)) {
            let mut failures = Vec::new();
            for original in names {
                if let Err(restore) = std::fs::copy(
                    folder.join(format!("{original}.bak")),
                    folder.join(original),
                ) {
                    failures.push(format!("{original}: {restore}"));
                }
            }
            return Err(format!(
                "Replace {name}: {error}; restore errors: {failures:?}. Original backups remain in the firmware folder."
            ));
        }
    }
    live_tr!(
        "ARB",
        "live_advanced_output_folder",
        path = folder.display()
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn advanced_file_worker(
    input_path: String,
    action: AdvAction,
    adv_country: Option<String>,
    adv_region_target: Option<DeviceRegion>,
    adv_arb_index: Option<crate::ManualRollbackIndices>,
    output_dir: std::path::PathBuf,
    action_label: String,
    phases: PhaseReporter,
) -> Result<(), String> {
    let input = std::path::Path::new(&input_path);
    let parent = input.parent().unwrap_or(std::path::Path::new("."));
    // Created eagerly so a no-op exec still leaves a folder for the user to find.
    if action.produces_output() && action != AdvAction::PatchArb {
        let _ = std::fs::create_dir_all(&output_dir);
        live_tr!(
            "Advanced",
            "live_advanced_output_folder",
            path = output_dir.display().to_string()
        );
    }
    match action {
        AdvAction::ImageInfo => {
            return Err(ltbox_core::i18n::tr("err_advanced_image_info_dedicated"));
        }
        AdvAction::AblAnalysis => {
            return Err(ltbox_core::i18n::tr("err_advanced_abl_analysis_dedicated"));
        }
        AdvAction::ConvertXml => {
            ltbox_core::live!("[Crypto] {}", phases.marker(1));
            // `input` is the folder holding the encrypted `*.x` pack, so
            // the dialog need not repeat per file. Decrypt every `*.x` to
            // `*.xml` in `output_dir`.
            let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(input)
                .map_err(|e| {
                    tr_args!(
                        "err_read_dir_failed",
                        path = input.display().to_string(),
                        error = e.to_string()
                    )
                })?
                .filter_map(|r| r.ok().map(|e| e.path()))
                .filter(|p| {
                    p.is_file()
                        && p.extension()
                            .and_then(|s| s.to_str())
                            .map(|s| s.eq_ignore_ascii_case("x"))
                            .unwrap_or(false)
                })
                .collect();
            entries.sort();
            if entries.is_empty() {
                return Err(tr_args!(
                    "err_xml_no_x_files",
                    path = input.display().to_string()
                ));
            }
            ltbox_core::live!("[Crypto] {}", phases.marker(2));
            let outputs = super::flash::xml_outputs(&entries, &output_dir)?;
            for (src, output) in entries.into_iter().zip(outputs) {
                match ltbox_core::crypto::decrypt_file(&src, &output) {
                    Ok(size) => {
                        live_tr!("Crypto", "live_crypto_decrypted", bytes = size.to_string())
                    }
                    Err(e) => {
                        return Err(tr_args!(
                            "err_decrypt_file_failed",
                            path = src.display().to_string(),
                            error = e.to_string()
                        ));
                    }
                }
            }
            ltbox_core::live!("[Crypto] {}", phases.marker(3));
        }
        AdvAction::DetectArb => {
            // DetectArb has its own `AdvDetectArbExecStart` worker, not this generic file-selected
            // pipeline; reaching this arm is a stale code path, so fail loudly instead of a silent no-op.
            return Err(ltbox_core::i18n::tr("err_advanced_detect_arb_dedicated"));
        }
        AdvAction::FlashPartitions
        | AdvAction::DumpPartitions
        | AdvAction::FlashPhysical
        | AdvAction::DumpPhysical
        | AdvAction::SimpleFlash
        | AdvAction::RpmbRegion => {
            live_tr!("Advanced", "live_advanced_use_dedicated");
        }
        AdvAction::RegionConvert => {
            ltbox_core::live!("[Region] {}", phases.marker(1));
            let Some(target_region) = adv_region_target else {
                return Err(ltbox_core::i18n::tr("err_region_target_missing"));
            };
            if input
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| !s.eq_ignore_ascii_case("vendor_boot.img"))
                .unwrap_or(true)
            {
                return Err(ltbox_core::i18n::tr("err_region_vendor_boot_expected"));
            }
            let firmware_dir = parent;
            let sibling_vbmeta = firmware_dir.join("vbmeta.img");
            if !sibling_vbmeta.is_file() {
                return Err(tr_args!(
                    "err_region_vbmeta_missing",
                    path = sibling_vbmeta.display().to_string()
                ));
            }
            let target = target_region.to_region_target();
            match ltbox_patch::region::build_region_converted_avb_images_with_progress(
                firmware_dir,
                &output_dir,
                target,
                None,
                |stage| {
                    let phase = match stage {
                        ltbox_patch::region::RegionBuildStage::Inspect => 2,
                        ltbox_patch::region::RegionBuildStage::PatchVendorBoot => 3,
                        ltbox_patch::region::RegionBuildStage::RebuildVbmeta => 4,
                    };
                    ltbox_core::live!("[Region] {}", phases.marker(phase));
                },
            ) {
                Ok(ltbox_patch::region::RegionAvbBuild::Built(output)) => {
                    live_tr!(
                        "Region",
                        "live_region_source_target",
                        source = format!("{:?}", output.source_region),
                        target = format!("{:?}", output.target)
                    );
                    live_tr!(
                        "Region",
                        "live_region_patched",
                        count = output.replacement_count.to_string(),
                        path = output.vendor_boot.display().to_string()
                    );
                    live_tr!(
                        "Region",
                        "live_region_final_vbmeta_written",
                        path = output.vbmeta.display().to_string()
                    );
                }
                Ok(ltbox_patch::region::RegionAvbBuild::Skipped {
                    source_region,
                    target,
                }) => {
                    // Inspection can prove that no patch is needed. Skip the
                    // write phase but still finish on the stable final phase.
                    ltbox_core::live!("[Region] {}", phases.marker(4));
                    live_tr!(
                        "Region",
                        "live_region_source_target",
                        source = format!("{:?}", source_region),
                        target = format!("{:?}", target)
                    );
                    live_tr!("Region", "live_region_source_matches_target");
                }
                Err(e) => {
                    return Err(tr_args!(
                        "err_region_conversion_failed",
                        error = e.to_string()
                    ));
                }
            }
        }
        AdvAction::PatchDevinfo => {
            // The firmware flash's country step, offline: every country partition image present
            // in the folder (at least one must exist) is detected first, one target is derived
            // from the first non-persist code, and each image is patched to that same target.
            use crate::workers::flash::COUNTRY_PARTITION_BASES;
            use ltbox_patch::country::{CountryLayout, detect_file, patch_file, retarget};
            let Some(new_code) = adv_country.as_deref() else {
                return Err(ltbox_core::i18n::tr("err_country_target_missing"));
            };
            if !input.is_dir() {
                return Err(tr_args!(
                    "err_country_folder_expected",
                    path = input.display().to_string()
                ));
            }
            let mut any_found = false;
            let mut found = Vec::new();
            let mut undetected = Vec::new();
            for base in COUNTRY_PARTITION_BASES.iter().copied() {
                let name = format!("{base}.img");
                let name = name.as_str();
                let src = input.join(name);
                if !src.exists() {
                    live_tr!("Country", "live_country_name_missing", name = name);
                    continue;
                }
                any_found = true;
                live_tr!(
                    "Country",
                    "live_country_processing",
                    path = src.display().to_string()
                );
                let Some(layout) = CountryLayout::for_partition(base) else {
                    live_tr!("Country", "live_country_no_code_detected", name = name);
                    continue;
                };
                let detected = detect_file(&src, layout).map_err(|e| {
                    tr_args!(
                        "err_country_detect_failed",
                        name = name,
                        error = e.to_string()
                    )
                })?;
                let Some(detection) = detected else {
                    live_tr!("Country", "live_country_no_code_detected", name = name);
                    if base != "persist" {
                        undetected.push(name.to_string());
                    }
                    continue;
                };
                live_tr!(
                    "Country",
                    "live_country_detected",
                    name = name,
                    old_code = detection.code.to_string()
                );
                found.push(DetectedCountryImage {
                    base,
                    name: name.to_string(),
                    src,
                    layout,
                    detection,
                });
            }
            if !any_found {
                return Err(tr_args!(
                    "err_country_images_missing",
                    path = input.display().to_string()
                ));
            }
            // The output folder is reused between runs. An image that needs no change gets no
            // output this run, so an older `<base>_modified.img` (another target) must not stay
            // beside the new ones.
            for base in COUNTRY_PARTITION_BASES {
                let stale = output_dir.join(format!("{base}_modified.img"));
                match std::fs::remove_file(&stale) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(tr_args!(
                            "err_country_patch_failed",
                            name = stale.display().to_string(),
                            error = e.to_string()
                        ));
                    }
                }
            }
            let mut any_written = false;
            if let Some(source) = country_source(&found, &undetected).map_err(|(name, error)| {
                tr_args!("err_country_patch_failed", name = name, error = error)
            })? {
                let target = retarget(source.detection.code, new_code).map_err(|e| {
                    tr_args!(
                        "err_country_patch_failed",
                        name = source.name.as_str(),
                        error = e.to_string()
                    )
                })?;
                for image in &found {
                    if image.detection.code == target {
                        live_tr!(
                            "Country",
                            "live_country_no_replacements",
                            name = image.name.as_str()
                        );
                        continue;
                    }
                    let output = output_dir.join(format!("{}_modified.img", image.base));
                    match patch_file(&image.src, &output, &image.detection, target, image.layout) {
                        Ok(_) => {
                            live_tr!(
                                "Country",
                                "live_country_written",
                                name = image.name.as_str(),
                                old_code = image.detection.code.to_string(),
                                new_code = target.to_string(),
                                path = output.display().to_string()
                            );
                            any_written = true;
                        }
                        Err(e) => {
                            return Err(tr_args!(
                                "err_country_patch_failed",
                                name = image.name.as_str(),
                                error = e.to_string()
                            ));
                        }
                    }
                }
            }
            if !any_written {
                live_tr!("Country", "live_country_already_matches");
            }
        }
        AdvAction::PatchArb => {
            let target = adv_arb_index
                .ok_or_else(|| ltbox_core::i18n::tr("err_patch_arb_target_missing"))?;
            patch_firmware_rollback(input, target, &phases)?;
        }
        AdvAction::RebuildVbmeta => {
            ltbox_core::live!("[AVB] {}", phases.marker(1));
            // `resign_image` alone won't work — matching Hash/Hashtree
            // descriptors go stale when dtbo / init_boot / vendor_boot change.
            let info = ltbox_patch::avb::extract_image_avb_info(input)
                .map_err(|e| tr_args!("err_vbmeta_inspect_failed", error = e.to_string()))?;
            // Only the two stock test keys embedded in avbtool-rs are supported.
            let key_spec =
                ltbox_patch::key_map::key_spec_for_pubkey(info.public_key_sha1.as_deref())
                    .ok_or_else(|| {
                        ltbox_patch::key_map::unresolved_signing_key_error(
                            "vbmeta.img",
                            info.public_key_sha1.as_deref().unwrap_or_default(),
                        )
                    })?;
            let alg: Option<&str> = if info.algorithm == "NONE" {
                // NONE → infer from the resolved key spec.
                Some(if key_spec.contains("2048") {
                    "SHA256_RSA2048"
                } else {
                    "SHA256_RSA4096"
                })
            } else {
                Some(info.algorithm.as_str())
            };

            // Advanced is file-only — the user supplies the partition images
            // whose embedded descriptors should be imported.
            let partition_image_candidates: &[&str] = &[
                "dtbo.img",
                "dtbo_a.img",
                "dtbo_b.img",
                "init_boot.img",
                "init_boot_a.img",
                "init_boot_b.img",
                "vendor_boot.img",
                "vendor_boot_a.img",
                "vendor_boot_b.img",
                "boot.img",
                "boot_a.img",
                "boot_b.img",
            ];
            let mut partition_images: Vec<std::path::PathBuf> = Vec::new();
            for name in partition_image_candidates {
                let p = parent.join(name);
                if p.exists() {
                    partition_images.push(p);
                }
            }
            ltbox_core::live!("[AVB] {}", phases.marker(2));
            let stem = input.file_stem().ok_or_else(|| {
                tr_args!(
                    "err_vbmeta_rebuild_failed",
                    error = "input image has no filename"
                )
            })?;
            let mut filename = stem.to_os_string();
            filename.push(".rebuilt.img");
            let output = output_dir.join(filename);
            if partition_images.is_empty() {
                live_tr!("AVB", "live_avb_no_partition_images_fallback");
                // Re-sign a copy: the picked vbmeta is the user's only original.
                let resigned = std::fs::copy(input, &output)
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        ltbox_patch::avb::resign_image(
                            &output,
                            key_spec,
                            alg.unwrap_or("SHA256_RSA4096"),
                            Some(info.rollback_index),
                        )
                        .map_err(|e| e.to_string())
                    });
                if let Err(error) = resigned {
                    let _ = std::fs::remove_file(&output);
                    return Err(tr_args!(
                        "err_vbmeta_rebuild_fallback_failed",
                        error = error
                    ));
                }
                live_tr!(
                    "AVB",
                    "live_avb_rebuilt_written",
                    path = output.display().to_string()
                );
            } else {
                if partition_images.iter().any(|p| {
                    p.file_name()
                        .and_then(|s| s.to_str())
                        .map(|s| s.starts_with("vendor_boot"))
                        .unwrap_or(false)
                }) {
                    live_tr!("AVB", "live_avb_rebuild_warning");
                }
                let partition_image_refs: Vec<&std::path::Path> =
                    partition_images.iter().map(|p| p.as_path()).collect();
                let partition_image_names = partition_images
                    .iter()
                    .map(|p| p.file_name().and_then(|s| s.to_str()).unwrap_or(""))
                    .collect::<Vec<_>>()
                    .join(", ");
                live_tr!(
                    "AVB",
                    "live_avb_rebuild_partition_images",
                    count = partition_images.len().to_string(),
                    names = partition_image_names
                );
                live_tr!(
                    "AVB",
                    "live_avb_rebuild_key_alg",
                    key = key_spec,
                    alg = alg.unwrap_or("(from original vbmeta)")
                );
                if let Err(e) = ltbox_patch::avb::rebuild_vbmeta_with_partition_descriptors(
                    &output,
                    input,
                    &partition_image_refs,
                    key_spec,
                    alg,
                ) {
                    return Err(tr_args!("err_vbmeta_rebuild_failed", error = e.to_string()));
                }
                live_tr!(
                    "AVB",
                    "live_avb_rebuilt_written",
                    path = output.display().to_string()
                );
            }
            ltbox_core::live!("[AVB] {}", phases.marker(3));
        }
    }
    live_tr!("Advanced", "live_advanced_completed", action = action_label);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(base: &'static str, code: &str) -> DetectedCountryImage {
        DetectedCountryImage {
            base,
            name: format!("{base}.img"),
            src: std::path::PathBuf::new(),
            layout: ltbox_patch::country::CountryLayout::for_partition(base).unwrap(),
            detection: ltbox_patch::country::Detection {
                code: ltbox_patch::country::CountryCode::parse(code.as_bytes()).unwrap(),
                offsets: vec![0],
            },
        }
    }

    #[test]
    fn country_source_prefers_non_persist_and_rejects_disagreement() {
        assert!(country_source(&[], &[]).unwrap().is_none());
        let persist_only = [image("persist", "CNXX")];
        assert_eq!(
            country_source(&persist_only, &[]).unwrap().unwrap().base,
            "persist"
        );
        let both = [image("devinfo", "CNIX"), image("persist", "USXU")];
        assert_eq!(country_source(&both, &[]).unwrap().unwrap().base, "devinfo");
        let agree = [image("devinfo", "CNIX"), image("oemowninfo", "CNIX")];
        assert_eq!(
            country_source(&agree, &[]).unwrap().unwrap().base,
            "devinfo"
        );
        let clash = [image("devinfo", "CNXX"), image("oemowninfo", "CNIX")];
        let (names, message) = country_source(&clash, &[]).err().unwrap();
        assert_eq!(names, "devinfo.img, oemowninfo.img");
        assert_eq!(message, "devinfo.img CNXX vs oemowninfo.img CNIX");
        let hidden = ["oemowninfo.img".to_string()];
        let (names, message) = country_source(&persist_only, &hidden).err().unwrap();
        assert_eq!(names, "oemowninfo.img");
        assert!(message.contains("persist.img"), "{message}");
        assert_eq!(
            country_source(&both, &hidden).unwrap().unwrap().base,
            "devinfo"
        );
    }

    #[test]
    fn conversion_failure_keeps_the_failed_phase_and_creates_no_xml() {
        for corrupt_input in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join("input");
            let output = dir.path().join("output");
            std::fs::create_dir(&input).unwrap();
            if corrupt_input {
                std::fs::write(input.join("rawprogram.x"), b"truncated").unwrap();
            }
            let phases =
                PhaseReporter::from_labels(vec!["Inspect".into(), "Decrypt".into(), "Done".into()]);
            let result = advanced_file_worker(
                input.to_string_lossy().into_owned(),
                AdvAction::ConvertXml,
                None,
                None,
                None,
                output.clone(),
                "Convert XML".into(),
                phases.clone(),
            );
            assert!(result.is_err());
            assert_eq!(phases.current_step(), usize::from(corrupt_input));
            assert_eq!(std::fs::read_dir(output).unwrap().count(), 0);
        }
    }
}
