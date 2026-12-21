//! Static detection of AVB rollback protection in an ABL LinuxLoader PE.

use super::efisp::{code_xrefs_within, string_rvas};
use super::pe::{PeImage, read_u32_le};

const COMPARE_MESSAGE: &[u8] = b": Image rollback index is less than the stored rollback index.";
const READ_LOCATION: &[u8] = b"ReadRollbackIndex Location %d, RollbackIndex %d";
const WRITE_LOCATION: &[u8] = b"WriteRollbackIndex Location %d, RollbackIndex %d";
const READ_NOT_INITIALIZED: &[u8] = b"ReadRollbackIndex DeviceInfo not initalized";
const WRITE_NOT_INITIALIZED: &[u8] = b"WriteRollbackIndex DeviceInfo not initalized";
const NOT_UPDATING_SKIP: &[u8] = b"Not updating rollbackindex as current slot is unbootable";
const VBRW_DEVICE_STATE: &[u8] = b"VBRwDeviceState";
const UPDATING_INDEX: &[u8] = b"Updating rollback index %d, for location %d";
const VB2_UPDATE_FLAG: &[u8] = b"VB2: UpdateRollbackIndex flag set";
const VB2_UPDATE_DONE: &[u8] = b"VB2: UpdateRollbackIndex done.";

/// Static AVB rollback protection in the ABL file itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RollbackProtection {
    Yes,
    No,
    #[default]
    Undetermined,
}

#[derive(Debug, Clone, Copy)]
struct Evidence {
    compare_marker: bool,
    compare_branch: bool,
    callbacks: bool,
    write_path: bool,
    update_path: bool,
}

pub(super) fn inspect(pe: &PeImage) -> RollbackProtection {
    let compare_marker = contains(pe, COMPARE_MESSAGE);
    let compare_branch = compare_marker && has_compare_branch(pe, COMPARE_MESSAGE);
    let callbacks = has_code_xref(pe, READ_LOCATION)
        && has_code_xref(pe, WRITE_LOCATION)
        && has_code_xref(pe, READ_NOT_INITIALIZED)
        && has_code_xref(pe, WRITE_NOT_INITIALIZED);
    let write_path = has_code_xref(pe, WRITE_LOCATION)
        && has_code_xref(pe, WRITE_NOT_INITIALIZED)
        && has_code_xref(pe, VBRW_DEVICE_STATE)
        && has_code_xref(pe, NOT_UPDATING_SKIP);
    let update_path = has_code_xref(pe, UPDATING_INDEX)
        || (has_code_xref(pe, VB2_UPDATE_FLAG) && has_code_xref(pe, VB2_UPDATE_DONE));
    classify(Evidence {
        compare_marker,
        compare_branch,
        callbacks,
        write_path,
        update_path,
    })
}

fn classify(evidence: Evidence) -> RollbackProtection {
    if evidence.compare_branch && evidence.callbacks && evidence.write_path && evidence.update_path
    {
        RollbackProtection::Yes
    } else if !evidence.compare_marker
        && evidence.callbacks
        && evidence.write_path
        && evidence.update_path
    {
        RollbackProtection::No
    } else {
        RollbackProtection::Undetermined
    }
}

fn contains(pe: &PeImage, needle: &[u8]) -> bool {
    !needle.is_empty() && pe.data.windows(needle.len()).any(|window| window == needle)
}

/// TB320's rollback strings put the ADD further from its ADRP than the four
/// instructions the efisp detector allows; nine passes every ABL fixture.
const ADD_LOOKAHEAD: usize = 9;

/// RVAs of the code that addresses `marker`. A truncated scan counts as no
/// reference, which leaves the verdict undetermined.
fn marker_xrefs(pe: &PeImage, marker: &[u8]) -> Vec<i64> {
    string_rvas(pe, marker)
        .into_iter()
        .filter_map(|rva| code_xrefs_within(pe, rva, 1, ADD_LOOKAHEAD))
        .flatten()
        .collect()
}

fn has_code_xref(pe: &PeImage, marker: &[u8]) -> bool {
    !marker_xrefs(pe, marker).is_empty()
}

fn has_compare_branch(pe: &PeImage, marker: &[u8]) -> bool {
    marker_xrefs(pe, marker)
        .into_iter()
        .any(|xref| compare_branch_before(pe, xref))
}

/// Whether a 64-bit CMP followed by B.CS sits in the 0x60 bytes before the
/// instruction at `xref_rva`.
fn compare_branch_before(pe: &PeImage, xref_rva: i64) -> bool {
    let Some((raw_start, xref)) = pe.text_ranges().into_iter().find_map(|(start, end, rva)| {
        let raw = usize::try_from(xref_rva - rva).ok()?.checked_add(start)?;
        (start <= raw && raw < end).then_some((start, raw))
    }) else {
        return false;
    };
    let window_start = xref.saturating_sub(0x60).max(raw_start);
    let mut instruction = window_start + ((4 - (window_start & 3)) & 3);
    while instruction + 8 <= xref {
        if let (Some(first), Some(second)) = (
            read_u32_le(&pe.data, instruction),
            read_u32_le(&pe.data, instruction + 4),
        ) && is_cmp_64(first)
            && is_bcs(second)
        {
            return true;
        }
        instruction += 4;
    }
    false
}

fn is_cmp_64(word: u32) -> bool {
    word & 0xffe0_fc1f == 0xeb00_001f
}

fn is_bcs(word: u32) -> bool {
    word & 0xff00_0010 == 0x5400_0000 && word & 0xf == 2
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn evidence(
        compare_marker: bool,
        compare_branch: bool,
        callbacks: bool,
        write_path: bool,
        update_path: bool,
    ) -> Evidence {
        Evidence {
            compare_marker,
            compare_branch,
            callbacks,
            write_path,
            update_path,
        }
    }

    #[test]
    fn classification_requires_the_compare_branch_and_write_evidence() {
        assert_eq!(
            classify(evidence(true, true, true, true, true)),
            RollbackProtection::Yes
        );
        assert_eq!(
            classify(evidence(false, false, true, true, true)),
            RollbackProtection::No
        );
        assert_eq!(
            classify(evidence(true, false, true, true, true)),
            RollbackProtection::Undetermined
        );
        assert_eq!(
            classify(evidence(false, false, false, true, true)),
            RollbackProtection::Undetermined
        );
        assert_eq!(
            classify(evidence(true, true, true, false, true)),
            RollbackProtection::Undetermined
        );
    }

    #[test]
    fn recognizes_cmp_followed_by_carry_set_branch() {
        assert!(is_cmp_64(0xeb0c_011f));
        assert!(is_bcs(0x5400_01c2));
        assert!(!is_bcs(0x5400_01c1));
        assert!(!is_cmp_64(0xeb0c_011e));
    }

    #[test]
    #[ignore = "needs LTBOX_TEST_ABL_DIR=/path/to/abl/fixtures"]
    fn classifies_local_abl_fixtures() {
        let directory = PathBuf::from(
            std::env::var_os("LTBOX_TEST_ABL_DIR")
                .expect("LTBOX_TEST_ABL_DIR must point to the ABL fixture directory"),
        );
        let expected = [
            ("abl_tb320.elf", RollbackProtection::Yes),
            ("abl_tb321.elf", RollbackProtection::Yes),
            ("abl_tb322_new.elf", RollbackProtection::No),
            ("abl_tb322_old.elf", RollbackProtection::No),
            ("abl_tb323_187.elf", RollbackProtection::Yes),
            ("abl_tb323_new.elf", RollbackProtection::Yes),
            ("abl_tb323_old.elf", RollbackProtection::Yes),
            ("abl_tb324_165.elf", RollbackProtection::Yes),
            ("abl_tb324_187.elf", RollbackProtection::Yes),
            ("abl_tb324_223.elf", RollbackProtection::Yes),
            ("abl_tb520.elf", RollbackProtection::Yes),
            ("abl_tb710.elf", RollbackProtection::Yes),
            ("abl_tb710_new.elf", RollbackProtection::Yes),
        ];
        for (name, protection) in expected {
            let path = directory.join(name);
            assert!(path.is_file(), "missing fixture {}", path.display());
            let analysis = crate::abl::analyze_abl_file(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            assert_eq!(analysis.rollback_protection, protection, "{name}");
        }
    }
}
