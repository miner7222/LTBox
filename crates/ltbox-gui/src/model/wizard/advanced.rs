//! Advanced single-action wizard state.

use super::*;

/// Wizard for every non-FlashPartitions Advanced action. Steps are
/// [source, confirm, exec], plus country step between for `PatchDevinfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AdvStep {
    #[default]
    Source,
    /// Change Country's first screen: the EDL loader.
    Loader,
    Info,
    RegionTarget,
    Confirm,
    Flash,
    Execute,
}

impl WizardStep for AdvStep {
    fn label_key(self) -> &'static str {
        match self {
            Self::Source => "adv_step_source",
            Self::Loader => "edl_loader_label",
            Self::Info => "adv_step_info",
            Self::RegionTarget => "adv_step_region_target",
            Self::Confirm => "flash_step_confirm",
            Self::Flash => "flash_step_flash",
            Self::Execute => "sysupdate_step_execute",
        }
    }
}

#[derive(Default, Debug, Clone)]
pub(crate) struct AdvWizard {
    pub(crate) action: Option<AdvAction>,
    pub(crate) step: AdvStep,
    pub(crate) file_path: Option<String>,
    pub(crate) file_paths: Vec<String>,
    pub(crate) country: Option<String>,
    /// User-picked target region for `RegionConvert`. Explicit target so
    /// confirm can echo it and exec can short-circuit on no-op.
    pub(crate) region_target: Option<DeviceRegion>,
    /// Row selected in the Target Region popup but not yet confirmed. Only
    /// `ConfirmRegionTarget` copies it to `region_target`.
    pub(crate) region_target_pending: Option<DeviceRegion>,
    /// Output folder; set on Confirm → Exec.
    pub(crate) output_dir: Option<std::path::PathBuf>,
    pub(crate) arb_targets: Option<crate::ManualRollbackIndices>,
    /// PatchArb: `(boot, vbmeta_system)` rollback indices from the picked firmware.
    pub(crate) arb_inspect: Option<(u64, u64)>,
    /// AblAnalysis: per-file results, filled by the local analysis worker.
    pub(crate) abl_report: Option<crate::AblAnalysisReport>,
    /// AblAnalysis: fatal worker error before any row was produced.
    pub(crate) abl_error: Option<String>,
}

impl AdvWizard {
    pub(crate) fn open(&mut self, a: AdvAction) {
        *self = Self::default();
        self.action = Some(a);
        self.step = self.steps()[0];
    }
    pub(crate) fn needs_country(&self) -> bool {
        matches!(self.action, Some(AdvAction::PatchDevinfo))
    }
    pub(crate) fn needs_region_target(&self) -> bool {
        matches!(
            self.action,
            Some(AdvAction::RegionConvert | AdvAction::RpmbRegion)
        )
    }
    /// Change RPMB Region: no source file; the first step is the PRC/ROW target.
    pub(crate) fn is_rpmb_region(&self) -> bool {
        matches!(self.action, Some(AdvAction::RpmbRegion))
    }
    pub(crate) fn is_image_info(&self) -> bool {
        matches!(self.action, Some(AdvAction::ImageInfo))
    }
    pub(crate) fn is_abl_analysis(&self) -> bool {
        matches!(self.action, Some(AdvAction::AblAnalysis))
    }
    pub(crate) fn is_first_step(&self) -> bool {
        self.step_index() == 0
    }
    pub(crate) fn is_confirm_step(&self) -> bool {
        !self.is_image_info() && !self.is_abl_analysis() && self.is_on_confirm_step()
    }
}

impl Wizard for AdvWizard {
    type Step = AdvStep;

    fn steps(&self) -> &'static [AdvStep] {
        if self.is_image_info() || self.is_abl_analysis() {
            return &[AdvStep::Source, AdvStep::Info];
        }
        if self.is_rpmb_region() {
            // Writes the RPMB region over ADB/Fastboot; no source file.
            return &[AdvStep::RegionTarget, AdvStep::Confirm, AdvStep::Flash];
        }
        if self.needs_country() {
            // The country is chosen in a popup before this wizard opens.
            &[AdvStep::Loader, AdvStep::Confirm, AdvStep::Flash]
        } else if self.needs_region_target() {
            // Converts local files; nothing is flashed.
            &[
                AdvStep::Source,
                AdvStep::RegionTarget,
                AdvStep::Confirm,
                AdvStep::Execute,
            ]
        } else if matches!(self.action, Some(AdvAction::DetectArb)) {
            // The model and transport decide whether a loader is needed; Start
            // on the source step runs directly. It only reads.
            &[AdvStep::Source, AdvStep::Execute]
        } else if self.action.is_some_and(|action| action.writes_to_device()) {
            &[AdvStep::Source, AdvStep::Confirm, AdvStep::Flash]
        } else {
            // Local file tools: calling the last step "Flash" would promise a
            // device write that never happens.
            &[AdvStep::Source, AdvStep::Confirm, AdvStep::Execute]
        }
    }
    fn step(&self) -> AdvStep {
        self.step
    }
    fn set_step(&mut self, step: AdvStep) {
        self.step = step;
    }
    fn can_next(&self) -> bool {
        if self.needs_country() {
            return self.country.is_some() && self.file_path.is_some();
        }
        if self.needs_region_target() && self.step == AdvStep::RegionTarget {
            return self.region_target.is_some();
        }
        if self.is_rpmb_region() && self.step == AdvStep::Confirm {
            return self.region_target.is_some();
        }
        if self.is_first_step() {
            if self.is_image_info() || self.is_abl_analysis() {
                return !self.file_paths.is_empty();
            }
            return self.file_path.is_some();
        }
        // Offline editing requires inspected sources and both confirmed targets.
        if matches!(self.action, Some(AdvAction::PatchArb)) && self.step == AdvStep::Confirm {
            return self.arb_inspect.is_some() && self.arb_targets.is_some();
        }
        true
    }
}

impl AdvWizard {
    /// Folder-vs-file dispatch for Browse on step 0.
    pub(crate) fn is_folder_op(&self) -> bool {
        matches!(
            self.action,
            // ConvertXml: folder holds the encrypted `*.x` pack.
            // PatchArb: folder holds boot.img + vbmeta_system.img.
            // Change Country Code picks an EDL loader file, not a folder.
            Some(AdvAction::ConvertXml) | Some(AdvAction::PatchArb)
        )
    }
    /// Extension whitelist for `rfd::AsyncFileDialog::add_filter`.
    /// Empty slice = no constraint.
    pub(crate) fn accepted_exts(&self) -> (&'static str, &'static [&'static str]) {
        match self.action {
            Some(AdvAction::RegionConvert)
            | Some(AdvAction::ImageInfo)
            | Some(AdvAction::RebuildVbmeta) => ("Android partition image (*.img)", &["img"]),
            Some(AdvAction::AblAnalysis) => ("ABL image (*.elf, *.img)", &["elf", "img"]),
            Some(AdvAction::DetectArb) | Some(AdvAction::PatchDevinfo) => {
                ("EDL loader (.melf / .xml / .x)", LOADER_PICKER_EXTS)
            }
            _ => ("", &[]),
        }
    }

    /// Recents bucket for the current action: a source-folder category for
    /// folder actions, the shared `File` bucket for file actions. Must agree
    /// with [`Self::is_folder_op`], or recents are orphaned or corrupted.
    pub(crate) fn picker_kind(&self) -> pickers::PickerKind {
        use pickers::PickerKind;
        match self.action {
            // Source folders (existing payloads).
            Some(AdvAction::ConvertXml) => PickerKind::EncryptedRawprogramFolder,
            Some(AdvAction::PatchArb) => PickerKind::QfilFirmwareFolder,
            // File-picking actions - all share the unified File bucket.
            Some(AdvAction::RegionConvert)
            | Some(AdvAction::ImageInfo)
            | Some(AdvAction::AblAnalysis)
            | Some(AdvAction::DetectArb)
            | Some(AdvAction::PatchDevinfo)
            | Some(AdvAction::RebuildVbmeta) => PickerKind::File,
            // Remaining actions have dedicated wizards and no Browse dialog on
            // step 0; `File` keeps `storage_key()` valid.
            _ => PickerKind::File,
        }
    }
}
