//! Unroot wizard state.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnrootType {
    MagiskLkm,
    APatchGki,
}
impl UnrootType {
    pub(crate) fn label_key(&self) -> &'static str {
        match self {
            Self::MagiskLkm => "unroottype_magisk_lkm",
            Self::APatchGki => "unroottype_apatch_gki",
        }
    }
    pub(crate) fn desc_key(&self) -> &'static str {
        match self {
            Self::MagiskLkm => "unroottype_magisk_lkm_desc",
            Self::APatchGki => "unroottype_apatch_gki_desc",
        }
    }
}

#[derive(Default)]
pub(crate) struct UnrootWizard {
    pub(crate) step: UnrootStep,
    pub(crate) unroot_type: Option<UnrootType>,
    pub(crate) folder_path: Option<String>,
    /// Loader file (`xbl_s_devprg_ns.melf`) for the EDL flash, on its own step.
    /// A loader remembered for the connected model is filled in and the step
    /// skipped on Next from the method step; otherwise the picker shows.
    pub(crate) loader_path: Option<String>,
    /// Loader-resolution failure, kept apart from any scan error so a
    /// refused pick does not overwrite why the last scan failed.
    pub(crate) loader_error: Option<String>,
    /// LTBox-owned root snapshots, refreshed whenever the folder step is entered.
    pub(crate) backup_folders: Vec<crate::backup::BackupFolderEntry>,
    pub(crate) backup_scan_error: Option<String>,
    pub(crate) backup_scan_request: Option<std::time::Instant>,
    pub(crate) backup_manifest_request: Option<std::time::Instant>,
    pub(crate) backup_manifest_dialog: Option<crate::backup::BackupManifestDialog>,
    /// Manifest of the selected backup folder, read once on entering the
    /// confirm step and dropped when the step is left or a folder is picked.
    /// `None` until read; `Err` for a folder with no readable manifest.
    pub(crate) selected_manifest: Option<Result<crate::backup::BackupManifestInfo, String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum UnrootStep {
    #[default]
    Method,
    Loader,
    Folder,
    Confirm,
    Restore,
}

impl WizardStep for UnrootStep {
    fn label_key(self) -> &'static str {
        match self {
            Self::Method => "unroot_step_method",
            Self::Loader => "edl_loader_label",
            Self::Folder => "unroot_step_folder",
            Self::Confirm => "unroot_step_confirm",
            Self::Restore => "unroot_step_restore",
        }
    }
}

impl Wizard for UnrootWizard {
    type Step = UnrootStep;

    fn steps(&self) -> &'static [UnrootStep] {
        &[
            UnrootStep::Method,
            UnrootStep::Loader,
            UnrootStep::Folder,
            UnrootStep::Confirm,
            UnrootStep::Restore,
        ]
    }
    fn step(&self) -> UnrootStep {
        self.step
    }
    fn set_step(&mut self, step: UnrootStep) {
        self.step = step;
    }
    fn can_next(&self) -> bool {
        // Loader and folder are separate steps.
        match self.step {
            UnrootStep::Method => self.unroot_type.is_some(),
            UnrootStep::Loader => self.loader_path.is_some() && self.loader_error.is_none(),
            UnrootStep::Folder => self.folder_path.is_some(),
            UnrootStep::Confirm => true,
            UnrootStep::Restore => false,
        }
    }
}
