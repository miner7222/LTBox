//! Lenovo country code: `<country 2><sku 1><flag 1>` (e.g. `CNIX`).
//!
//! The code is stored in `proinfo`, `devinfo`, `oemowninfo` and, as the file
//! `/ccf`, in the ext4 `persist` image. This module parses the full code,
//! decides which suffix letters survive a country change, finds the field per
//! partition layout and writes only at the detected offsets.
//!
//! Stock firmware (baldur `lgsi_prop_init`, framework) reads the letters as:
//!
//! - SKU: `X` none; `A` CN store demo (DemoMode, no effect elsewhere); `B`,`C`
//!   cradle; `D`,`F` dock (alexa); `E`,`K` carrier `auex` (Telstra, Australia);
//!   `G`,`Z` carrier `ee` (UK); `H`,`S` dual SIM (ddsim); `J`,`T` carrier
//!   `mxtx` (Telcel, Mexico); `I` FIFA edition; `L`,`N` Netflix debug (loads
//!   the US Netflix config on any ROW build); `O`,`P`,`Q` marketing names; `R`
//!   "Malbec 10K" (TB390FU).
//! - Flag: `X` none; `E` EEA (`is_eea`); `C` EECA; `U` UMADA (US build); `M`
//!   commercial channel.
//!
//! The country list and the default 3rd/4th letters follow Lenovo's own hidden
//! country menu: dial `####6030#` to open `com.lenovo.EngineeringCode`, which
//! reads `/system/etc/EngineeringCode/country_code_list.xml`. [`retarget`]
//! applies that policy: the flag defaults to `E`/`C`/`X` by country, SKU letters
//! that only make sense in one market are reset elsewhere.
//!
//! [`retarget`] does not normalize a code when the country stays the same: a
//! device that reports `GBXX` keeps `GBXX` rather than becoming the menu's
//! `GBXE`.

use std::fmt;
use std::path::Path;

use fs_err as fs;
use ltbox_core::{LtboxError, Result};

use crate::ext4;

/// Countries a code can be moved to: the 93 countries of Lenovo's
/// `country_code_list.xml` (the `####6030#` menu).
pub const TARGET_COUNTRY_CODES: &[&str] = &[
    "AE", "AM", "AR", "AT", "AU", "AZ", "BD", "BE", "BG", "BH", "BR", "CA", "CH", "CL", "CN", "CO",
    "CR", "CY", "CZ", "DE", "DK", "EC", "EE", "EG", "ES", "FI", "FR", "GB", "GE", "GH", "GR", "GT",
    "HK", "HR", "HU", "ID", "IL", "IN", "IS", "IT", "JO", "JP", "KE", "KG", "KR", "KW", "KZ", "LB",
    "LK", "LT", "LV", "MA", "MD", "MU", "MX", "MY", "MZ", "NG", "NL", "NO", "NP", "NZ", "OM", "PA",
    "PE", "PH", "PK", "PL", "PT", "QA", "RO", "RS", "RU", "SA", "SE", "SG", "SI", "SK", "SV", "TH",
    "TJ", "TN", "TR", "TW", "TZ", "UA", "UG", "US", "UY", "UZ", "VE", "VN", "ZA",
];

/// Every country [`CountryCode::parse`] and detection accept: the
/// [`TARGET_COUNTRY_CODES`] plus `IE`, `LU`, `MT`, `LI` and `WW`, which older
/// builds wrote but Lenovo's menu no longer lists. Detection-only codes can be
/// read from an image but not chosen as a target.
pub const COUNTRY_CODES: &[&str] = &[
    "AE", "AM", "AR", "AT", "AU", "AZ", "BD", "BE", "BG", "BH", "BR", "CA", "CH", "CL", "CN", "CO",
    "CR", "CY", "CZ", "DE", "DK", "EC", "EE", "EG", "ES", "FI", "FR", "GB", "GE", "GH", "GR", "GT",
    "HK", "HR", "HU", "ID", "IL", "IN", "IS", "IT", "JO", "JP", "KE", "KG", "KR", "KW", "KZ", "LB",
    "LK", "LT", "LV", "MA", "MD", "MU", "MX", "MY", "MZ", "NG", "NL", "NO", "NP", "NZ", "OM", "PA",
    "PE", "PH", "PK", "PL", "PT", "QA", "RO", "RS", "RU", "SA", "SE", "SG", "SI", "SK", "SV", "TH",
    "TJ", "TN", "TR", "TW", "TZ", "UA", "UG", "US", "UY", "UZ", "VE", "VN", "ZA", "IE", "LU", "MT",
    "LI", "WW",
];

/// Countries whose default flag is `E` (the flag drives `is_eea`), as in
/// Lenovo's `country_code_list.xml`: the 28 listed countries plus `IE`, `LU`,
/// `MT` and `LI`, which are EEA members that only detection knows.
pub const E_FLAG_COUNTRY_CODES: &[&str] = &[
    "AT", "BE", "BG", "CH", "CY", "CZ", "DE", "DK", "EE", "ES", "FI", "FR", "GB", "GR", "HR", "HU",
    "IS", "IT", "LT", "LV", "NL", "NO", "PL", "PT", "RO", "SE", "SI", "SK", "IE", "LU", "MT", "LI",
];

/// Countries whose default flag is `C` (EECA), as in Lenovo's
/// `country_code_list.xml`.
pub const C_FLAG_COUNTRY_CODES: &[&str] = &["AM", "AZ", "GE", "KG", "KZ", "MD", "TJ", "UZ"];

/// SKU letters accepted by [`CountryCode::parse`] (see the module header).
const SKU_LETTERS: &[u8] = b"XABCDFEKGZSHTJNLOPQIR";
/// Flag letters Lenovo firmware uses.
const FLAG_LETTERS: &[u8] = b"XECUM";

/// ext4 data-block size; a raw field may start on a block without a NUL before.
const BLOCK: usize = 4096;
/// Path of the country file inside the persist ext4 image.
const PERSIST_CCF: &str = "/ccf";

fn is_sku_letter(b: u8) -> bool {
    SKU_LETTERS.contains(&b)
}

/// A validated 4-letter country code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountryCode([u8; 4]);

impl CountryCode {
    /// Some only when: 4 bytes, country in [`COUNTRY_CODES`], SKU letter known,
    /// flag letter known.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let arr: [u8; 4] = bytes.try_into().ok()?;
        let country = std::str::from_utf8(&arr[..2]).ok()?;
        if !COUNTRY_CODES.contains(&country) {
            return None;
        }
        if !is_sku_letter(arr[2]) || !FLAG_LETTERS.contains(&arr[3]) {
            return None;
        }
        Some(Self(arr))
    }

    /// The two-letter country (`"CN"`).
    pub fn country(&self) -> &str {
        // Validated ASCII in `parse`.
        std::str::from_utf8(&self.0[..2]).expect("country code is ASCII")
    }

    /// The whole code (`"CNIX"`).
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("country code is ASCII")
    }

    pub fn as_bytes(&self) -> &[u8; 4] {
        &self.0
    }
}

impl fmt::Display for CountryCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How a partition stores the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountryLayout {
    /// NUL-delimited field in a raw NV partition (proinfo).
    Field,
    /// Field; if none is found, fall back to the legacy unbounded
    /// `<CC>X<flag>` match (devinfo, oemowninfo).
    FieldOrLegacy,
    /// The content of a file in an ext4 image (persist: `/ccf`).
    Ext4File(&'static str),
}

impl CountryLayout {
    /// devinfo/oemowninfo → `FieldOrLegacy`, proinfo → `Field`, persist →
    /// `Ext4File("/ccf")`, anything else → `None`.
    pub fn for_partition(label: &str) -> Option<Self> {
        match label {
            "devinfo" | "oemowninfo" => Some(Self::FieldOrLegacy),
            "proinfo" => Some(Self::Field),
            "persist" => Some(Self::Ext4File(PERSIST_CCF)),
            _ => None,
        }
    }
}

/// A code found in an image and every offset it is stored at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    pub code: CountryCode,
    pub offsets: Vec<usize>,
}

fn patch_err(msg: String) -> LtboxError {
    LtboxError::Patch(msg)
}

fn hex_list(offsets: &[usize]) -> String {
    offsets
        .iter()
        .map(|o| format!("{o:#X}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Fold `(offset, code)` hits into one detection; differing codes are an error.
fn unify(hits: Vec<(usize, CountryCode)>, what: &str) -> Result<Option<Detection>> {
    let Some(&(_, first)) = hits.first() else {
        return Ok(None);
    };
    if hits.iter().all(|(_, c)| *c == first) {
        return Ok(Some(Detection {
            code: first,
            offsets: hits.iter().map(|(o, _)| *o).collect(),
        }));
    }
    let mut distinct: Vec<(CountryCode, Vec<usize>)> = Vec::new();
    for (off, code) in hits {
        match distinct.iter_mut().find(|(c, _)| *c == code) {
            Some((_, offs)) => offs.push(off),
            None => distinct.push((code, vec![off])),
        }
    }
    let list = distinct
        .iter()
        .map(|(c, offs)| format!("{c} at {}", hex_list(offs)))
        .collect::<Vec<_>>()
        .join("; ");
    Err(patch_err(format!(
        "Ambiguous country code in {what}: {list}"
    )))
}

/// NUL bytes an any-suffix field needs on each side (or a block start / the image end).
const ISOLATION: usize = 4;

/// True when `image[from..to]` (clamped to the image) is all NUL.
fn all_nul(image: &[u8], from: usize, to: usize) -> bool {
    image[from.min(image.len())..to.min(image.len())]
        .iter()
        .all(|b| *b == 0)
}

/// Every NUL-delimited (or block-aligned) valid code in `image`.
///
/// A legacy `<CC>X<flag>` code (`CNXX`, `KZXC`, `USXU`, `CNXM`) needs one NUL (or a block start) before and
/// one NUL (or the image end) after. Any other suffix admits ordinary words
/// (`CODE`, `NOTE`, `SAFE`), so it must stand alone: [`ISOLATION`] NUL bytes on
/// each side, as the TB323FU oemowninfo field does.
fn field_hits(image: &[u8]) -> Vec<(usize, CountryCode)> {
    let mut hits = Vec::new();
    if image.len() < 4 {
        return hits;
    }
    for i in 0..=image.len() - 4 {
        if !image[i].is_ascii_uppercase() {
            continue;
        }
        let legacy = image[i + 2] == b'X' && FLAG_LETTERS.contains(&image[i + 3]);
        let need = if legacy { 1 } else { ISOLATION };
        let leading = i % BLOCK == 0 || (i >= need && all_nul(image, i - need, i));
        let trailing = all_nul(image, i + 4, i + 4 + need);
        if !(leading && trailing) {
            continue;
        }
        if let Some(code) = CountryCode::parse(&image[i..i + 4]) {
            hits.push((i, code));
        }
    }
    hits
}

/// Add every copy of the detected code that has only one NUL (or a block start / the
/// image end) on each side. Such a copy is not trusted to find a code (a word could
/// match), but an exact copy of a code already found is the same field stored again
/// and must not be left behind with the old value.
fn with_weak_copies(image: &[u8], mut found: Detection) -> Detection {
    let code = found.code.as_bytes();
    if image.len() >= 4 {
        for i in 0..=image.len() - 4 {
            if &image[i..i + 4] != code || found.offsets.contains(&i) {
                continue;
            }
            let leading = i % BLOCK == 0 || image[i - 1] == 0;
            let trailing = i + 4 == image.len() || image[i + 4] == 0;
            if leading && trailing {
                found.offsets.push(i);
            }
        }
    }
    found.offsets.sort_unstable();
    found
}

/// True for a code an unbounded match may take: `<CC>XX`, `<CC>XE` (the old devinfo
/// shapes) and `<CC>XC` for an EECA country, the only new value [`retarget`] writes
/// there. Unbounded `XU`/`XM`, or `XC` after any country, would match words
/// (`LUXURY` = `LU` `X` `U`) and the tail of a neighbouring code after a rewrite
/// (`INXGBXX` -> `INXUSXX`).
fn unbounded_shape(bytes: &[u8]) -> bool {
    bytes[2] == b'X'
        && match bytes[3] {
            b'X' | b'E' => true,
            b'C' => {
                std::str::from_utf8(&bytes[..2]).is_ok_and(|cc| C_FLAG_COUNTRY_CODES.contains(&cc))
            }
            _ => false,
        }
}

/// Every unbounded legacy occurrence (the old devinfo behavior), see [`unbounded_shape`].
fn legacy_hits(image: &[u8]) -> Vec<(usize, CountryCode)> {
    let mut hits = Vec::new();
    if image.len() < 4 {
        return hits;
    }
    for i in 0..=image.len() - 4 {
        if !unbounded_shape(&image[i..i + 4]) {
            continue;
        }
        if let Some(code) = CountryCode::parse(&image[i..i + 4]) {
            hits.push((i, code));
        }
    }
    hits
}

/// Find the country code in `image` according to `layout`.
pub fn detect(image: &[u8], layout: CountryLayout) -> Result<Option<Detection>> {
    match layout {
        CountryLayout::Field => Ok(unify(field_hits(image), "NUL-delimited fields")?
            .map(|found| with_weak_copies(image, found))),
        CountryLayout::FieldOrLegacy => {
            let legacy = legacy_hits(image);
            let Some(mut found) = unify(field_hits(image), "NUL-delimited fields")? else {
                return unify(legacy, "legacy unbounded matches");
            };
            // The old patcher rewrote every unbounded `<CC>XX`/`<CC>XE` (now also EECA `XC`). A field that
            // disagrees with one of them is not proof of the real code: refuse. Copies
            // of the same code are rewritten with it, as before.
            if let Some((off, code)) = legacy.iter().find(|(_, c)| *c != found.code) {
                return Err(patch_err(format!(
                    "Ambiguous country code: field {} at {} but unbounded {code} at {off:#X}",
                    found.code,
                    hex_list(&found.offsets)
                )));
            }
            for (off, _) in legacy {
                if !found.offsets.contains(&off) {
                    found.offsets.push(off);
                }
            }
            Ok(Some(with_weak_copies(image, found)))
        }
        CountryLayout::Ext4File(path) => {
            let Some(extent) = ext4::find_file(image, path)? else {
                return Ok(None);
            };
            if extent.len != 4 {
                return Err(patch_err(format!(
                    "{path} is {} bytes (offset {:#X}), expected a 4-byte country code",
                    extent.len, extent.offset
                )));
            }
            let end = extent
                .offset
                .checked_add(4)
                .filter(|e| *e <= image.len())
                .ok_or_else(|| {
                    patch_err(format!(
                        "{path} extent at {:#X} lies outside the image",
                        extent.offset
                    ))
                })?;
            let bytes = &image[extent.offset..end];
            let code = CountryCode::parse(bytes).ok_or_else(|| {
                patch_err(format!(
                    "{path} at {:#X} holds {bytes:02X?}, not a valid country code",
                    extent.offset
                ))
            })?;
            Ok(Some(Detection {
                code,
                offsets: vec![extent.offset],
            }))
        }
    }
}

fn read_image(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| patch_err(format!("Cannot read {}: {e}", path.display())))
}

/// [`detect`] on a file.
pub fn detect_file(path: &Path, layout: CountryLayout) -> Result<Option<Detection>> {
    detect(&read_image(path)?, layout)
}

/// The code to write when moving `current` to `new_country`, following
/// Lenovo's `####6030#` menu.
///
/// `new_country` must be in [`TARGET_COUNTRY_CODES`]. Same country: `current`
/// unchanged, even if it is not the menu's default (`GBXX` stays `GBXX`, it is
/// not normalized to `GBXE`). Otherwise:
///
/// - SKU: `X C D S I R B F H` are kept; `A` becomes `X`; the carrier letters
///   (`E`,`K` Telstra: AU; `Z`,`G` EE: GB; `T`,`J` Telcel: MX or PE) are kept
///   only in their market; `N L O P Q` become `X`.
/// - Flag: the country's default (`E` for [`E_FLAG_COUNTRY_CODES`], `C` for
///   [`C_FLAG_COUNTRY_CODES`], else `X`). A commercial `M` is kept, but cannot
///   move to an `E`-flag country because both share one position. `U` and every
///   other flag are replaced by the default.
pub fn retarget(current: CountryCode, new_country: &str) -> Result<CountryCode> {
    if !TARGET_COUNTRY_CODES.contains(&new_country) {
        return Err(patch_err(format!(
            "Unknown target country `{new_country}` (current code {current})"
        )));
    }
    if new_country == current.country() {
        return Ok(current);
    }
    let [_, _, sku, flag] = *current.as_bytes();
    let sku = match sku {
        b'X' | b'C' | b'D' | b'S' | b'I' | b'R' | b'B' | b'F' | b'H' => sku,
        b'E' | b'K' if new_country == "AU" => sku,
        b'Z' | b'G' if new_country == "GB" => sku,
        b'T' | b'J' if matches!(new_country, "MX" | "PE") => sku,
        _ => b'X',
    };
    let default_flag = if E_FLAG_COUNTRY_CODES.contains(&new_country) {
        b'E'
    } else if C_FLAG_COUNTRY_CODES.contains(&new_country) {
        b'C'
    } else {
        b'X'
    };
    let flag = if flag == b'M' {
        if default_flag == b'E' {
            return Err(patch_err(format!(
                "Cannot move {current} to {new_country}: the commercial flag `M` and the \
                 EEA flag `E` share one position"
            )));
        }
        b'M'
    } else {
        default_flag
    };
    let c = new_country.as_bytes();
    let target = [c[0], c[1], sku, flag];
    CountryCode::parse(&target).ok_or_else(|| {
        patch_err(format!(
            "Computed code {:?} for {current} -> {new_country} is not valid",
            String::from_utf8_lossy(&target)
        ))
    })
}

/// Write `target` at every offset of `detection`, then re-detect and check that
/// the result is exactly `target` at the same offsets. Returns true if any byte
/// changed.
pub fn apply(
    image: &mut [u8],
    detection: &Detection,
    target: CountryCode,
    layout: CountryLayout,
) -> Result<bool> {
    if detection.offsets.is_empty() {
        return Err(patch_err("Detection has no offsets".to_string()));
    }
    // The detection must still describe this image; refuse a stale one.
    for &off in &detection.offsets {
        let end = off
            .checked_add(4)
            .filter(|e| *e <= image.len())
            .ok_or_else(|| {
                patch_err(format!(
                    "Country offset {off:#X} lies outside the image ({:#X} bytes)",
                    image.len()
                ))
            })?;
        if image[off..end] != *detection.code.as_bytes() {
            return Err(patch_err(format!(
                "Expected {} at {off:#X} but found {:02X?}",
                detection.code,
                &image[off..end]
            )));
        }
    }

    let mut changed = false;
    for &off in &detection.offsets {
        let slot = &mut image[off..off + 4];
        if slot != target.as_bytes() {
            slot.copy_from_slice(target.as_bytes());
            changed = true;
        }
    }

    let expected = Detection {
        code: target,
        offsets: detection.offsets.clone(),
    };
    match detect(image, layout)? {
        Some(after) if after == expected => Ok(changed),
        Some(after) => Err(patch_err(format!(
            "Post-patch verification failed: wrote {target} at {}, found {} at {}",
            hex_list(&expected.offsets),
            after.code,
            hex_list(&after.offsets)
        ))),
        None => Err(patch_err(format!(
            "Post-patch verification failed: {target} at {} is no longer detected",
            hex_list(&expected.offsets)
        ))),
    }
}

/// File wrapper for [`apply`]: read `input`, apply, write `output`. Always
/// writes `output` (an unchanged copy when nothing changed), because a later
/// proinfo channel patch reads it. Returns true if any byte changed.
pub fn patch_file(
    input: &Path,
    output: &Path,
    detection: &Detection,
    target: CountryCode,
    layout: CountryLayout,
) -> Result<bool> {
    let mut image = read_image(input)?;
    let changed = apply(&mut image, detection, target, layout)?;
    fs::write(output, &image)
        .map_err(|e| patch_err(format!("Cannot write {}: {e}", output.display())))?;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    const GUI_ONLY: &[&str] = &[
        "AM", "AR", "AZ", "BH", "CH", "CL", "CO", "CR", "EC", "EG", "GE", "GH", "GT", "HK", "ID",
        "IL", "IS", "JO", "KE", "KG", "KW", "KZ", "LB", "MA", "MD", "MY", "MZ", "NG", "NO", "NZ",
        "OM", "PA", "PE", "PH", "PK", "QA", "RS", "SG", "SV", "TH", "TJ", "TN", "TR", "TW", "TZ",
        "UA", "UG", "UY", "UZ", "VE", "VN", "ZA",
    ];
    const OLD_KNOWN: &[&str] = &[
        "CN", "KR", "JP", "US", "GB", "DE", "FR", "IT", "ES", "NL", "AT", "BE", "BG", "HR", "CY",
        "CZ", "DK", "EE", "FI", "GR", "HU", "IE", "LV", "LT", "LU", "MT", "PL", "PT", "RO", "SK",
        "SI", "SE", "AU", "CA", "IN", "RU", "BR", "MX", "SA", "AE", "WW",
    ];

    fn gunzip(gz: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(gz)
            .read_to_end(&mut out)
            .unwrap();
        out
    }
    fn fixture_32() -> Vec<u8> {
        gunzip(include_bytes!("../tests/data/ext4_ccf_cnix_32bit.img.gz"))
    }
    fn fixture_64() -> Vec<u8> {
        gunzip(include_bytes!(
            "../tests/data/ext4_ccf_cnix_64bit_csum.img.gz"
        ))
    }
    fn fixture_no_ccf() -> Vec<u8> {
        gunzip(include_bytes!("../tests/data/ext4_no_ccf.img.gz"))
    }
    fn code(s: &str) -> CountryCode {
        CountryCode::parse(s.as_bytes()).unwrap()
    }
    fn det(s: &str, offsets: &[usize]) -> Detection {
        Detection {
            code: code(s),
            offsets: offsets.to_vec(),
        }
    }

    #[test]
    fn parse_accepts_valid_and_rejects_lookalikes() {
        for ok in ["CNIX", "CNXX", "GBZE", "USXU", "CNXM"] {
            let c = CountryCode::parse(ok.as_bytes()).unwrap_or_else(|| panic!("{ok}"));
            assert_eq!(c.as_str(), ok);
            assert_eq!(c.to_string(), ok);
            assert_eq!(c.country(), &ok[..2]);
            assert_eq!(c.as_bytes(), ok.as_bytes());
        }
        for bad in [
            "INFO", "USER", "PASS", "CNX1", "cnxx", "ZZXX", "CNX", "CNXXX",
        ] {
            assert!(CountryCode::parse(bad.as_bytes()).is_none(), "{bad}");
        }
    }

    #[test]
    fn country_lists_are_consistent() {
        fn assert_unique(list: &[&str], what: &str) {
            let mut sorted = list.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), list.len(), "duplicate {what}");
        }
        assert_unique(COUNTRY_CODES, "country");
        assert_unique(TARGET_COUNTRY_CODES, "target country");
        assert_unique(E_FLAG_COUNTRY_CODES, "E-flag entry");
        assert_unique(C_FLAG_COUNTRY_CODES, "C-flag entry");
        assert_eq!(TARGET_COUNTRY_CODES.len(), 93);
        assert_eq!(COUNTRY_CODES.len(), 98);
        for c in GUI_ONLY.iter().chain(OLD_KNOWN) {
            assert!(COUNTRY_CODES.contains(c), "{c} missing");
        }
        assert_eq!(GUI_ONLY.len(), 52);
        assert_eq!(OLD_KNOWN.len(), 41);

        for c in TARGET_COUNTRY_CODES {
            assert!(COUNTRY_CODES.contains(c), "{c} not detected");
        }
        let detect_only: Vec<&&str> = COUNTRY_CODES
            .iter()
            .filter(|c| !TARGET_COUNTRY_CODES.contains(c))
            .collect();
        assert_eq!(detect_only, [&"IE", &"LU", &"MT", &"LI", &"WW"]);

        assert_eq!(E_FLAG_COUNTRY_CODES.len(), 32);
        assert_eq!(C_FLAG_COUNTRY_CODES.len(), 8);
        for c in E_FLAG_COUNTRY_CODES.iter().chain(C_FLAG_COUNTRY_CODES) {
            assert!(COUNTRY_CODES.contains(c), "{c} not accepted");
        }
        for c in C_FLAG_COUNTRY_CODES {
            assert!(!E_FLAG_COUNTRY_CODES.contains(c), "{c} in both lists");
        }
        for c in ["IE", "LU", "MT", "LI"] {
            assert!(E_FLAG_COUNTRY_CODES.contains(&c), "{c}");
            assert!(!TARGET_COUNTRY_CODES.contains(&c), "{c}");
        }
        // Only the four EEA members Lenovo's menu does not list are detection-only.
        for c in E_FLAG_COUNTRY_CODES {
            assert_eq!(
                TARGET_COUNTRY_CODES.contains(c),
                !["IE", "LU", "MT", "LI"].contains(c),
                "{c}"
            );
        }
        for c in C_FLAG_COUNTRY_CODES {
            assert!(TARGET_COUNTRY_CODES.contains(c), "{c}");
        }
    }

    #[test]
    fn retarget_policy() {
        let cases = [
            ("CNIX", "AU", "AUIX"),
            ("CNHX", "AU", "AUHX"),
            ("CNXX", "DE", "DEXE"),
            ("CNIX", "NO", "NOIE"),
            ("GBZE", "AU", "AUXX"),
            ("CNOX", "AU", "AUXX"),
            ("CNAX", "AU", "AUXX"),
            ("USNX", "DE", "DEXE"),
            ("RUXC", "AU", "AUXX"),
            ("USXU", "CA", "CAXX"),
            ("CNXM", "AU", "AUXM"),
            ("CNIX", "CN", "CNIX"),
            // Default flag by country.
            ("CNXX", "GB", "GBXE"),
            ("CNXX", "CH", "CHXE"),
            ("CNXX", "KZ", "KZXC"),
            ("KZXC", "RU", "RUXX"),
            ("CNXX", "US", "USXX"),
            ("CNXM", "KZ", "KZXM"),
            // Kept SKU letters.
            ("CNBX", "AU", "AUBX"),
            ("CNFX", "AU", "AUFX"),
            ("CNRX", "AU", "AURX"),
            ("CNIX", "AU", "AUIX"),
            // Carrier letters only in their market.
            ("USEX", "AU", "AUEX"),
            ("USKX", "AU", "AUKX"),
            ("CNZX", "GB", "GBZE"),
            ("CNGX", "GB", "GBGE"),
            ("PETX", "MX", "MXTX"),
            ("MXJX", "PE", "PEJX"),
            ("MXTX", "US", "USXX"),
            ("CNEX", "GB", "GBXE"),
            ("CNZX", "AU", "AUXX"),
            // Netflix debug and marketing letters are always reset.
            ("CNNX", "AU", "AUXX"),
            ("CNLX", "AU", "AUXX"),
            ("CNOX", "AU", "AUXX"),
            ("CNPX", "AU", "AUXX"),
            ("CNQX", "AU", "AUXX"),
            // Same country is returned unchanged, not normalized.
            ("GBXX", "GB", "GBXX"),
            ("CNAX", "CN", "CNAX"),
            ("USXU", "US", "USXU"),
            // New targets.
            ("CNXX", "BD", "BDXX"),
            ("CNXX", "NP", "NPXX"),
        ];
        for (cur, new, want) in cases {
            assert_eq!(
                retarget(code(cur), new).unwrap(),
                code(want),
                "{cur}->{new}"
            );
        }
        assert!(retarget(code("CNXM"), "DE").is_err());
        assert!(retarget(code("CNXM"), "GB").is_err());
        assert!(retarget(code("CNIX"), "QQ").is_err());
    }

    #[test]
    fn retarget_only_to_firmware_countries() {
        for new in ["BD", "LK", "MU", "NP"] {
            assert!(retarget(code("CNXX"), new).is_ok(), "{new}");
        }
        for new in ["IE", "LU", "MT", "LI", "WW"] {
            assert!(retarget(code("CNXX"), new).is_err(), "{new}");
        }
        // Detection-only codes are still read.
        for ok in ["IEXE", "LIXE", "WWXX"] {
            assert!(CountryCode::parse(ok.as_bytes()).is_some(), "{ok}");
        }
    }

    #[test]
    fn parse_sku_and_flag_letters() {
        assert!(CountryCode::parse(b"CNRX").is_some());
        for bad in ["CNXR", "CNYX"] {
            assert!(CountryCode::parse(bad.as_bytes()).is_none(), "{bad}");
        }
    }

    #[test]
    fn detect_legacy_shape_covers_every_flag() {
        let layout = CountryLayout::FieldOrLegacy;
        let mut img = vec![0u8; 0x100];
        img[100..108].copy_from_slice(b"xxKZXCyy");
        assert_eq!(detect(&img, layout).unwrap(), Some(det("KZXC", &[102])));

        // Unbounded matches stay narrow: `XU`, `XM` and `XC` after a non-EECA
        // country are words or neighbours, not codes.
        for text in [&b"DELUXURY"[..], b"xxCNXMyy", b"xxRUXCyy", b"xxUSXUyy"] {
            let mut img = vec![0xABu8; 0x100];
            img[0x40..0x48].copy_from_slice(text);
            assert_eq!(detect(&img, layout).unwrap(), None, "{text:?}");
        }
        // A real field next to such a word is not made ambiguous by it.
        let mut img = vec![0xABu8; 0x100];
        img[0x10..0x1C].copy_from_slice(b"\0\0\0\0CNXX\0\0\0\0");
        img[0x40..0x46].copy_from_slice(b"LUXURY");
        assert_eq!(detect(&img, layout).unwrap(), Some(det("CNXX", &[0x14])));

        // One NUL on each side is enough for `<CC>X<flag>`.
        let mut img = vec![0xABu8; 0x100];
        img[0x40..0x46].copy_from_slice(b"\0USXU\0");
        assert_eq!(
            detect(&img, CountryLayout::Field).unwrap(),
            Some(det("USXU", &[0x41]))
        );
    }

    #[test]
    fn apply_new_flag_shapes_redetects() {
        // Legacy-only image: CNXX -> KZXC must still be found after the write.
        let layout = CountryLayout::FieldOrLegacy;
        let mut img = vec![0xABu8; 0x100];
        img[0x40..0x46].copy_from_slice(b"xxCNXX");
        let d = detect(&img, layout).unwrap().unwrap();
        assert_eq!(d, det("CNXX", &[0x42]));
        let target = retarget(d.code, "KZ").unwrap();
        assert_eq!(target, code("KZXC"));
        assert!(apply(&mut img, &d, target, layout).unwrap());
        assert_eq!(&img[0x42..0x46], b"KZXC");

        // One-NUL field: CNXM -> AUXM.
        let mut img = vec![0xABu8; 0x100];
        img[0x40..0x46].copy_from_slice(b"\0CNXM\0");
        let d = detect(&img, layout).unwrap().unwrap();
        assert_eq!(d, det("CNXM", &[0x41]));
        let target = retarget(d.code, "AU").unwrap();
        assert_eq!(target, code("AUXM"));
        assert!(apply(&mut img, &d, target, layout).unwrap());
        assert_eq!(&img[0x41..0x45], b"AUXM");

        // Rewriting next to `INX` must not create an unbounded `INXU`.
        let mut img = vec![0xABu8; 0x100];
        img[0x40..0x47].copy_from_slice(b"INXGBXX");
        let d = detect(&img, layout).unwrap().unwrap();
        assert_eq!(d, det("GBXX", &[0x43]));
        let target = retarget(d.code, "US").unwrap();
        assert!(apply(&mut img, &d, target, layout).unwrap());
        assert_eq!(&img[0x40..0x47], b"INXUSXX");
    }

    #[test]
    fn layout_for_partition() {
        assert_eq!(
            CountryLayout::for_partition("devinfo"),
            Some(CountryLayout::FieldOrLegacy)
        );
        assert_eq!(
            CountryLayout::for_partition("oemowninfo"),
            Some(CountryLayout::FieldOrLegacy)
        );
        assert_eq!(
            CountryLayout::for_partition("proinfo"),
            Some(CountryLayout::Field)
        );
        assert_eq!(
            CountryLayout::for_partition("persist"),
            Some(CountryLayout::Ext4File("/ccf"))
        );
        assert_eq!(CountryLayout::for_partition("boot"), None);
    }

    fn oemowninfo_like() -> Vec<u8> {
        let mut img = vec![0u8; 1 << 20];
        let gsn = b"GSN0123456789ABCDEF TB323FU 20250101";
        img[..gsn.len()].copy_from_slice(gsn);
        img[0xE4..0xE8].copy_from_slice(b"CNIX");
        img
    }

    #[test]
    fn detect_field_in_oemowninfo_like_image() {
        let img = oemowninfo_like();
        assert_eq!(
            detect(&img, CountryLayout::Field).unwrap(),
            Some(det("CNIX", &[0xE4]))
        );
    }

    #[test]
    fn detect_field_ignores_text_and_non_codes() {
        let mut img = vec![0u8; 0x1000 + 0x100];
        let text = b"Update country code CNXX\n";
        img[0x40..0x40 + text.len()].copy_from_slice(text);
        img[0x200..0x206].copy_from_slice(b"\0INFO\0");
        img[0x300..0x306].copy_from_slice(b"\0USER\0");
        img[0x400..0x406].copy_from_slice(b"\0PASS\0");
        img[0x1000..0x1004].copy_from_slice(b"PASS");
        assert_eq!(detect(&img, CountryLayout::Field).unwrap(), None);
        assert_eq!(
            detect(&img, CountryLayout::FieldOrLegacy)
                .unwrap()
                .map(|d| d.offsets),
            Some(vec![0x54])
        );
    }

    #[test]
    fn detect_field_conflicts_and_repeats() {
        let mut img = vec![0u8; 0x1000];
        img[0x10..0x14].copy_from_slice(b"CNXX");
        img[0x20..0x24].copy_from_slice(b"KRXX");
        let err = detect(&img, CountryLayout::Field).unwrap_err().to_string();
        assert!(err.contains("CNXX") && err.contains("0x10"), "{err}");
        assert!(err.contains("KRXX") && err.contains("0x20"), "{err}");

        img[0x20..0x24].copy_from_slice(b"CNXX");
        assert_eq!(
            detect(&img, CountryLayout::Field).unwrap(),
            Some(det("CNXX", &[0x10, 0x20]))
        );
    }

    #[test]
    fn detect_field_xiaoxin_proinfo_layout() {
        let mut img = vec![0u8; 0x2000];
        img[0x0E10..0x0E14].copy_from_slice(b"CNXX");
        assert_eq!(
            detect(&img, CountryLayout::Field).unwrap(),
            Some(det("CNXX", &[0x0E10]))
        );
    }

    #[test]
    fn detect_field_block_aligned_without_nul_before() {
        let mut img = vec![0xABu8; BLOCK];
        img.extend_from_slice(b"CNXX");
        img.extend_from_slice(&[0u8; 4]);
        assert_eq!(
            detect(&img, CountryLayout::Field).unwrap(),
            Some(det("CNXX", &[BLOCK]))
        );
    }

    #[test]
    fn detect_legacy_only_for_field_or_legacy() {
        let mut img = vec![0u8; 0x100];
        img[100..108].copy_from_slice(b"xxCNXXyy");
        assert_eq!(detect(&img, CountryLayout::Field).unwrap(), None);
        assert_eq!(
            detect(&img, CountryLayout::FieldOrLegacy).unwrap(),
            Some(det("CNXX", &[102]))
        );
        // A field that disagrees with an unbounded legacy hit is ambiguous.
        img[0x10..0x14].copy_from_slice(b"KRXE");
        let err = detect(&img, CountryLayout::FieldOrLegacy)
            .unwrap_err()
            .to_string();
        assert!(err.contains("KRXE") && err.contains("CNXX"), "{err}");
        // Unbounded copies of the field's own code are rewritten with it.
        img[0x10..0x14].copy_from_slice(b"CNXX");
        assert_eq!(
            detect(&img, CountryLayout::FieldOrLegacy).unwrap(),
            Some(det("CNXX", &[0x10, 102]))
        );
    }

    #[test]
    fn any_suffix_field_must_stand_alone() {
        // Words that parse as codes (CO+D+E, NO+T+E) behind a single NUL are not fields.
        let mut img = vec![0xABu8; 0x200];
        img[0x40..0x46].copy_from_slice(b"\0CODE\0");
        img[0x80..0x86].copy_from_slice(b"\0NOTE\0");
        assert_eq!(detect(&img, CountryLayout::Field).unwrap(), None);
        assert_eq!(detect(&img, CountryLayout::FieldOrLegacy).unwrap(), None);
        // Four NULs on each side make it a field.
        img[0x100..0x10C].copy_from_slice(b"\0\0\0\0CNIX\0\0\0\0");
        assert_eq!(
            detect(&img, CountryLayout::Field).unwrap(),
            Some(det("CNIX", &[0x104]))
        );
        // A one-NUL copy of the code already found is rewritten with it.
        img[0x140..0x148].copy_from_slice(b"z\0CNIX\0z");
        assert_eq!(
            detect(&img, CountryLayout::Field).unwrap(),
            Some(det("CNIX", &[0x104, 0x142]))
        );
        // Three NULs are not enough to find a code on their own.
        img[0x100] = 0xAB;
        assert_eq!(&img[0x101..0x104], b"\0\0\0");
        assert_eq!(detect(&img, CountryLayout::Field).unwrap(), None);
    }

    #[test]
    fn detect_ext4_fixtures() {
        let layout = CountryLayout::Ext4File("/ccf");
        assert_eq!(
            detect(&fixture_32(), layout).unwrap(),
            Some(det("CNIX", &[0x8000]))
        );
        assert_eq!(
            detect(&fixture_64(), layout).unwrap(),
            Some(det("CNIX", &[0x8000]))
        );
        assert_eq!(detect(&fixture_no_ccf(), layout).unwrap(), None);
        assert!(detect(&vec![0u8; 8192], layout).is_err());

        let mut bad = fixture_32();
        bad[0x8000..0x8004].copy_from_slice(b"C1XX");
        assert!(detect(&bad, layout).is_err());
    }

    #[test]
    fn apply_field_changes_only_the_code() {
        let layout = CountryLayout::FieldOrLegacy;
        let orig = oemowninfo_like();
        let mut img = orig.clone();
        let d = detect(&img, layout).unwrap().unwrap();
        let target = retarget(d.code, "AU").unwrap();
        assert_eq!(target, code("AUIX"));
        assert!(apply(&mut img, &d, target, layout).unwrap());
        let mut want = orig;
        want[0xE4..0xE8].copy_from_slice(b"AUIX");
        assert_eq!(img, want);
    }

    #[test]
    fn apply_ext4_changes_only_the_code() {
        let layout = CountryLayout::Ext4File("/ccf");
        let orig = fixture_32();
        let mut img = orig.clone();
        let d = detect(&img, layout).unwrap().unwrap();
        let target = retarget(d.code, "AU").unwrap();
        assert!(apply(&mut img, &d, target, layout).unwrap());
        assert_eq!(&img[0x8000..0x8004], b"AUIX");
        let mut want = orig;
        want[0x8000..0x8004].copy_from_slice(b"AUIX");
        assert_eq!(img, want);
    }

    #[test]
    fn apply_rejects_stale_detection() {
        let layout = CountryLayout::Field;
        let mut img = oemowninfo_like();
        let stale = det("CNIX", &[0xE8]);
        assert!(apply(&mut img, &stale, code("AUIX"), layout).is_err());
        let out_of_range = det("CNIX", &[img.len()]);
        assert!(apply(&mut img, &out_of_range, code("AUIX"), layout).is_err());
    }

    #[test]
    fn patch_file_writes_output_even_when_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("in.img");
        let output = dir.path().join("out.img");
        let orig = oemowninfo_like();
        fs::write(&input, &orig).unwrap();
        let layout = CountryLayout::FieldOrLegacy;

        let d = detect_file(&input, layout).unwrap().unwrap();
        assert_eq!(d, det("CNIX", &[0xE4]));
        let same = retarget(d.code, "CN").unwrap();
        assert!(!patch_file(&input, &output, &d, same, layout).unwrap());
        assert_eq!(fs::read(&output).unwrap(), orig);

        let target = retarget(d.code, "AU").unwrap();
        assert!(patch_file(&input, &output, &d, target, layout).unwrap());
        let patched = fs::read(&output).unwrap();
        assert_eq!(&patched[0xE4..0xE8], b"AUIX");
        assert_eq!(patched.len(), orig.len());
        assert_eq!(fs::read(&input).unwrap(), orig);
    }

    /// Real TB323FU dumps; skipped unless `LTBOX_TEST_COUNTRY_DUMPS_DIR` is set.
    #[test]
    fn real_tb323fu_dumps() {
        let Some(dir) = std::env::var_os("LTBOX_TEST_COUNTRY_DUMPS_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let cases = [
            ("oemowninfo.img", CountryLayout::FieldOrLegacy, 0xE4usize),
            ("persist.img", CountryLayout::Ext4File("/ccf"), 0x67B000),
        ];
        for (name, layout, offset) in cases {
            let orig = fs::read(dir.join(name)).unwrap();
            let d = detect(&orig, layout).unwrap().unwrap();
            assert_eq!(d, det("CNXX", &[offset]), "{name}");

            let mut img = orig.clone();
            let target = retarget(d.code, "AU").unwrap();
            assert_eq!(target, code("AUXX"));
            assert!(apply(&mut img, &d, target, layout).unwrap());
            assert_eq!(&img[offset..offset + 4], b"AUXX");
            let mut want = orig;
            want[offset..offset + 4].copy_from_slice(b"AUXX");
            assert!(img == want, "{name}: other bytes changed");
        }
    }
}
