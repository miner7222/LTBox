//! Static checks for recent Qualcomm ABL attack paths.

use super::PatchState;
use super::pe::PeImage;

const CMDLINE_GATE_SIG: &[u8] = b"\x77\x0c\x00\x94\xe1\x05\x00\x54";

const GPU_ANCHOR: &[u8] = b"Set GPU HW Preemption";
const GPU_PATCH: &[u8] = b"HW Preemption: Invalid Argument";
const FENCE_ANCHOR: &[u8] = b"Set HW fence value";
const FENCE_PATCH: &[u8] = b"invalid input (must be 0 or 1)";

const NO_AVB_STRINGS: &[&[u8]] = &[
    b"NoAVBLoadReqImage",
    b"LoadImageNoAuthWrapper",
    b"LoadImageNoAuth",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AblVulnerabilities {
    /// CVE-2026-24090: runtime vbmeta partition check with an unsigned
    /// NO_AVB fallback path.
    pub no_avb: PatchState,
    /// CVE-2026-24087: ABL fastboot OEM `set-gpu-preemption` kernel
    /// command-line injection.
    pub cmdline_gpu_preemption: PatchState,
    /// CVE-2026-24089: ABL fastboot OEM `set-hw-fence-value` kernel
    /// command-line injection.
    pub cmdline_hw_fence: PatchState,
}

impl AblVulnerabilities {
    #[must_use]
    pub fn cmdline_injection(&self) -> bool {
        self.cmdline_gpu_preemption == PatchState::Vulnerable
            || self.cmdline_hw_fence == PatchState::Vulnerable
    }
}

pub(super) fn inspect(pe: &PeImage) -> AblVulnerabilities {
    inspect_data(&pe.data)
}

fn inspect_data(data: &[u8]) -> AblVulnerabilities {
    let no_avb_path = NO_AVB_STRINGS.iter().any(|needle| contains(data, needle))
        && contains_wide_utf16(data, "vbmeta_a")
        && contains(data, b"LoadImageAndAuthVB2");
    AblVulnerabilities {
        no_avb: if no_avb_path {
            PatchState::Vulnerable
        } else if contains(data, b"LoadImageAndAuthVB2") {
            PatchState::Patched
        } else {
            PatchState::NotPresent
        },
        cmdline_gpu_preemption: cmdline_state(data, GPU_ANCHOR, GPU_PATCH),
        cmdline_hw_fence: cmdline_state(data, FENCE_ANCHOR, FENCE_PATCH),
    }
}

fn cmdline_state(data: &[u8], anchor: &[u8], patch: &[u8]) -> PatchState {
    if !contains(data, anchor) {
        return PatchState::NotPresent;
    }
    if contains(data, patch) || contains(data, CMDLINE_GATE_SIG) {
        PatchState::Patched
    } else {
        PatchState::Vulnerable
    }
}

fn contains(data: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && data.windows(needle.len()).any(|window| window == needle)
}

fn contains_wide_utf16(data: &[u8], text: &str) -> bool {
    let mut needle = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        needle.extend_from_slice(&unit.to_le_bytes());
    }
    contains(data, &needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    }

    #[test]
    fn cmdline_state_requires_anchor_and_marking() {
        assert_eq!(
            cmdline_state(b"unrelated", GPU_ANCHOR, GPU_PATCH),
            PatchState::NotPresent
        );
        assert_eq!(
            cmdline_state(
                b"prefix Set GPU HW Preemption suffix",
                GPU_ANCHOR,
                GPU_PATCH
            ),
            PatchState::Vulnerable
        );
        let mut patched = GPU_ANCHOR.to_vec();
        patched.extend_from_slice(GPU_PATCH);
        assert_eq!(
            cmdline_state(&patched, GPU_ANCHOR, GPU_PATCH),
            PatchState::Patched
        );
        let mut gated = GPU_ANCHOR.to_vec();
        gated.extend_from_slice(CMDLINE_GATE_SIG);
        assert_eq!(
            cmdline_state(&gated, GPU_ANCHOR, GPU_PATCH),
            PatchState::Patched
        );
    }

    #[test]
    fn no_avb_requires_path_markers_and_runtime_partition_names() {
        let mut data = Vec::new();
        data.extend_from_slice(b"NoAVBLoadReqImage");
        data.extend_from_slice(b"LoadImageAndAuthVB2");
        data.extend_from_slice(&wide("vbmeta_a"));
        assert_eq!(inspect_data(&data).no_avb, PatchState::Vulnerable);
        assert_eq!(
            inspect_data(b"LoadImageAndAuthVB2").no_avb,
            PatchState::Patched
        );
        assert_eq!(inspect_data(b"").no_avb, PatchState::NotPresent);
    }
}
