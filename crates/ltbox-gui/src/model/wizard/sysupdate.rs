//! System Update wizard state.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SysUpdateAction {
    Disable,
    Enable,
    Rescue,
}
impl SysUpdateAction {
    pub(crate) fn label_key(&self) -> &'static str {
        match self {
            Self::Disable => "sysupdate_disable",
            Self::Enable => "sysupdate_enable",
            Self::Rescue => "sysupdate_rescue",
        }
    }
    pub(crate) fn desc_key(&self) -> &'static str {
        match self {
            Self::Disable => "sysupdate_disable_desc",
            Self::Enable => "sysupdate_enable_desc",
            Self::Rescue => "sysupdate_rescue_desc",
        }
    }
}

/// Region target for Boot Recovery (Rescue). PRC/ROW hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RescueRegion {
    Prc,
    Row,
}

impl RescueRegion {
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::Prc => "rescue_region_prc",
            Self::Row => "rescue_region_row",
        }
    }
    pub(crate) fn to_target(self) -> ltbox_patch::region::RegionTarget {
        match self {
            Self::Prc => ltbox_patch::region::RegionTarget::Prc,
            Self::Row => ltbox_patch::region::RegionTarget::Row,
        }
    }
}

#[derive(Default)]
pub(crate) struct SysUpdateWizard {
    /// Position in [`Wizard::steps`]. The route follows `action`, which a
    /// message can change on any step, so the index is stored, not the step.
    pub(crate) step_index: usize,
    pub(crate) action: Option<SysUpdateAction>,
    /// Rescue: selected EDL loader file (`xbl_s_devprg_ns.melf`) or Sahara manifest.
    pub(crate) rescue_folder: Option<String>,
    /// Rescue: target region, set only when the user confirms the popup between
    /// the loader and Confirm steps. This is the value the worker receives.
    pub(crate) rescue_region: Option<RescueRegion>,
    /// Rescue: row selected in the popup but not yet confirmed. Starts empty on
    /// every open; the detected hardware region is only shown as a hint.
    pub(crate) rescue_region_pending: Option<RescueRegion>,
    /// Rescue: region popup. Opens on Next from the loader step until a region
    /// is confirmed.
    pub(crate) rescue_region_popup_open: bool,
    /// Rescue: true once the user confirms a region in the popup.
    pub(crate) rescue_region_confirmed: bool,
}

/// Every screen of both routes: Disable/Enable skip `Loader`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SysUpdateStep {
    #[default]
    Action,
    Loader,
    Confirm,
    Exec,
}

impl WizardStep for SysUpdateStep {
    fn label_key(self) -> &'static str {
        match self {
            Self::Action => "sysupdate_step_action",
            Self::Loader => "edl_loader_label",
            Self::Confirm => "sysupdate_step_confirm",
            Self::Exec => "sysupdate_step_execute",
        }
    }
}

const SYSUPDATE_STEPS_COMPACT: &[SysUpdateStep] = &[
    SysUpdateStep::Action,
    SysUpdateStep::Confirm,
    SysUpdateStep::Exec,
];

const SYSUPDATE_STEPS_RESCUE: &[SysUpdateStep] = &[
    SysUpdateStep::Action,
    SysUpdateStep::Loader,
    SysUpdateStep::Confirm,
    SysUpdateStep::Exec,
];

impl SysUpdateWizard {
    pub(crate) fn is_rescue(&self) -> bool {
        matches!(self.action, Some(SysUpdateAction::Rescue))
    }
}

impl Wizard for SysUpdateWizard {
    type Step = SysUpdateStep;

    /// Rescue has an extra loader step; Disable/Enable keep the short 3-step flow.
    fn steps(&self) -> &'static [SysUpdateStep] {
        if self.is_rescue() {
            SYSUPDATE_STEPS_RESCUE
        } else {
            SYSUPDATE_STEPS_COMPACT
        }
    }
    fn step(&self) -> SysUpdateStep {
        self.steps()
            .get(self.step_index)
            .copied()
            .unwrap_or(SysUpdateStep::Exec)
    }
    fn set_step(&mut self, step: SysUpdateStep) {
        self.step_index = self
            .steps()
            .iter()
            .position(|candidate| *candidate == step)
            .unwrap_or(0);
    }
    fn step_index(&self) -> usize {
        self.step_index
    }
    fn can_next(&self) -> bool {
        if self.is_rescue() {
            // Rescue flow: Action → Loader → Confirm → Exec.
            match self.step() {
                SysUpdateStep::Action => self.action.is_some(),
                SysUpdateStep::Loader => self
                    .rescue_folder
                    .as_deref()
                    .map(std::path::Path::new)
                    .is_some_and(|p| {
                        is_loader_file(p)
                            || ltbox_core::sahara_xml::is_encrypted_manifest_filename(p)
                    }),
                SysUpdateStep::Confirm => self.rescue_region.is_some(),
                SysUpdateStep::Exec => false,
            }
        } else {
            match self.step() {
                SysUpdateStep::Action => self.action.is_some(),
                SysUpdateStep::Confirm => true,
                SysUpdateStep::Loader | SysUpdateStep::Exec => false,
            }
        }
    }
}
