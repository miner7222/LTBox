use ltbox_patch::region::{
    DetectedRegion, RegionTarget, detect_product_region, detect_vendor_boot_region,
    patch_vendor_boot,
};
use std::fs;

#[test]
#[ignore = "requires LTBOX_VENDOR_BOOT_CORPUS"]
fn stock_vendor_boot_regions() {
    let Some(dir) = std::env::var_os("LTBOX_VENDOR_BOOT_CORPUS") else {
        eprintln!("Skipping region corpus because LTBOX_VENDOR_BOOT_CORPUS is unset");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("patched.img");
    let mut checked = 0;
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "img") {
            continue;
        }
        let stem = path.file_stem().unwrap().to_str().unwrap();
        let expected = match stem {
            "tb320fc" | "tb321fu" => (DetectedRegion::Row, 4),
            "tb710fu" => (DetectedRegion::Prc, 6),
            "tb322fc" | "tb323fu" | "tb324zc" => (DetectedRegion::Unknown, 0),
            _ => panic!("unknown fixture {stem}"),
        };
        checked += 1;
        let actual = detect_vendor_boot_region(&path).unwrap_or_else(|e| panic!("{stem}: {e}"));
        assert_eq!(actual, expected, "{stem}");
        let product = detect_product_region(&path).unwrap_or_else(|e| panic!("{stem}: {e}"));
        let expected_product = (stem == "tb323fu").then_some(RegionTarget::Row);
        assert_eq!(product, expected_product, "{stem}");
        let (from, to, target) = match expected.0 {
            DetectedRegion::Row => (b"ROW\0", b"PRC\0", RegionTarget::Prc),
            DetectedRegion::Prc => (b"PRC\0", b"ROW\0", RegionTarget::Row),
            _ => {
                // No region_country: conversion must refuse, not re-footer a no-op.
                for target in [RegionTarget::Prc, RegionTarget::Row] {
                    assert!(patch_vendor_boot(&path, &out, target).is_err(), "{stem}");
                }
                continue;
            }
        };
        assert_eq!(
            patch_vendor_boot(&path, &out, target).unwrap(),
            expected.1,
            "{stem}"
        );
        // The measured stock images use only these two nameoff low bytes.
        // Use that independent observation as a byte-for-byte fixture oracle.
        let mut bytes = fs::read(&path).unwrap();
        let mut hits = 0;
        for i in 1..=bytes.len() - 4 {
            if matches!(bytes[i - 1], b'.' | b'I') && &bytes[i..i + 4] == from {
                bytes[i..i + 4].copy_from_slice(to);
                hits += 1;
            }
        }
        assert_eq!(hits, expected.1, "{stem}");
        assert!(
            bytes == fs::read(&out).unwrap(),
            "unexpected diff in {stem}"
        );
    }
    assert!(checked > 0, "no vendor_boot images");
}
