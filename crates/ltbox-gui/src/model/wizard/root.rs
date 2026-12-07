//! Root wizard state and its non-linear step navigation.

use super::*;

/// Root wizard screens. Each route in [`Wizard::steps`] visits a subset:
/// `Mode` only for families with modes (SKRoot shows its flavor there), GKI
/// picks its kernel zip on `Provider`, local providers pick their files on
/// `Version`, nightly adds `NightlySource`, APatch adds `Kpm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RootStep {
    #[default]
    Family,
    Mode,
    Provider,
    Version,
    NightlySource,
    Kpm,
    Folder,
    Confirm,
    Flash,
}

impl WizardStep for RootStep {
    /// Label on the default route; [`RootWizard::step_label_keys`] has the
    /// per-route ones.
    fn label_key(self) -> &'static str {
        match self {
            Self::Family => "root_step_type",
            Self::Mode => "root_step_mode",
            Self::Provider => "root_step_provider",
            Self::Version => "root_step_version",
            Self::NightlySource => "root_step_source",
            Self::Kpm => "root_step_kpm",
            Self::Folder => "edl_loader_label",
            Self::Confirm => "root_step_confirm",
            Self::Flash => "root_step_flash",
        }
    }
}

#[derive(Default)]
pub(crate) struct RootWizard {
    pub(crate) step: RootStep,
    pub(crate) family: Option<Family>,
    pub(crate) mode: Option<RootMode>,
    pub(crate) skroot_flavor: Option<SkrootFlavor>,
    pub(crate) provider: Option<Provider>,
    pub(crate) version: Option<VerChoice>,
    pub(crate) release_tag: Option<String>,
    pub(crate) release_popup_open: bool,
    pub(crate) release_request: Option<std::time::Instant>,
    pub(crate) releases: Vec<ltbox_core::github::PublishedRelease>,
    pub(crate) release_selection: Option<usize>,
    pub(crate) release_error: Option<String>,
    pub(crate) nightly_source: Option<NightlySource>,
    pub(crate) ksuinit_path: Option<String>,
    pub(crate) module_path: Option<String>,
    pub(crate) file_path: Option<String>, // GKI image/ZIP or local manager APK
    pub(crate) folder_path: Option<String>, // Firmware folder (loader + optional testkey)
    /// APatch: `.kpm` modules to embed. Multi-select + per-entry remove.
    pub(crate) kpm_paths: Vec<String>,
    /// Committed nightly run ID from the build picker or manual entry.
    pub(crate) run_id: Option<String>,
    pub(crate) run_id_popup_open: bool,
    pub(crate) run_id_buffer: String,
    /// KernelSU LKM: normalized `major.minor` kernel version from ADB or manual popup.
    pub(crate) kernel_version: Option<String>,
    pub(crate) kernel_version_popup_open: bool,
    pub(crate) kernel_version_buffer: String,
    /// True when `kernel_version` came from the manual popup, not the ADB probe.
    /// Display only; the worker receives `kernel_version` either way.
    pub(crate) kernel_version_manual: bool,
    /// SKRoot key shown only after a successful run; never added to logs.
    pub(crate) skroot_root_key: Option<String>,
}

impl RootWizard {
    pub(crate) fn is_gki(&self) -> bool {
        self.mode == Some(RootMode::Gki)
    }
    pub(crate) fn is_local(&self) -> bool {
        matches!(
            self.provider,
            Some(Provider::MagiskForks | Provider::KernelSULocal)
        )
    }
    pub(crate) fn is_nightly(&self) -> bool {
        self.version == Some(VerChoice::Nightly)
    }
    pub(crate) fn is_apatch(&self) -> bool {
        self.family == Some(Family::APatch)
    }
    pub(crate) fn is_skroot(&self) -> bool {
        self.family == Some(Family::Skroot)
    }

    pub(crate) fn is_ksu_lkm(&self) -> bool {
        self.family == Some(Family::KernelSU) && self.mode == Some(RootMode::Lkm)
    }

    pub(crate) fn needs_ksu_lkm_kernel_version(&self) -> bool {
        self.is_ksu_lkm() && !self.is_local() && self.kernel_version.is_none()
    }

    /// Step-bar labels of the current route.
    pub(crate) fn step_label_keys(&self) -> Vec<&'static str> {
        self.steps()
            .iter()
            .map(|step| match step {
                RootStep::Mode if self.is_skroot() => "root_step_skroot_flavor",
                RootStep::Provider if self.is_gki() => "root_step_kernel",
                RootStep::Version if self.provider == Some(Provider::KernelSULocal) => {
                    "root_step_files"
                }
                RootStep::Version if self.is_local() => "root_step_apk",
                step => step.label_key(),
            })
            .collect()
    }

    /// True once no choice still ahead of the current step can change the
    /// route. Family, Mode, Provider and Version pick it; a Back to an earlier
    /// step re-opens that choice, so the current position counts, not only
    /// which fields are set.
    pub(crate) fn step_total_known(&self) -> bool {
        if self.is_skroot() {
            return true;
        }
        if self.family.is_none() {
            return false;
        }
        let past =
            |step| self.step_index() >= self.steps().iter().position(|s| *s == step).unwrap_or(0);
        if self.is_gki() {
            return past(RootStep::Mode);
        }
        if self.is_local() {
            return past(RootStep::Provider);
        }
        past(RootStep::Version) && self.version.is_some()
    }
}

impl Wizard for RootWizard {
    type Step = RootStep;

    fn steps(&self) -> &'static [RootStep] {
        use RootStep::*;
        if self.is_skroot() {
            return &[Family, Mode, Folder, Confirm, Flash];
        }
        if self.is_gki() {
            return &[Family, Mode, Provider, Folder, Confirm, Flash];
        }
        if self.provider == Some(crate::Provider::KernelSULocal) {
            return &[Family, Mode, Provider, Version, Folder, Confirm, Flash];
        }
        if self.is_local() {
            return &[Family, Provider, Version, Folder, Confirm, Flash];
        }
        let has_modes = self.family.is_some_and(|f| f.has_modes());
        match (self.is_apatch(), has_modes, self.is_nightly()) {
            (true, _, true) => &[
                Family,
                Provider,
                Version,
                NightlySource,
                Kpm,
                Folder,
                Confirm,
                Flash,
            ],
            (true, _, false) => &[Family, Provider, Version, Kpm, Folder, Confirm, Flash],
            (false, true, true) => &[
                Family,
                Mode,
                Provider,
                Version,
                NightlySource,
                Folder,
                Confirm,
                Flash,
            ],
            (false, true, false) => &[Family, Mode, Provider, Version, Folder, Confirm, Flash],
            (false, false, true) => &[
                Family,
                Provider,
                Version,
                NightlySource,
                Folder,
                Confirm,
                Flash,
            ],
            (false, false, false) => &[Family, Provider, Version, Folder, Confirm, Flash],
        }
    }
    fn step(&self) -> RootStep {
        self.step
    }
    fn set_step(&mut self, step: RootStep) {
        self.step = step;
    }

    fn can_next(&self) -> bool {
        match self.step {
            RootStep::Family => self.family.is_some(),
            RootStep::Mode => {
                if self.is_skroot() {
                    return self.skroot_flavor == Some(SkrootFlavor::Lite);
                }
                self.mode.is_some()
            }
            RootStep::Provider => {
                if self.is_gki() {
                    self.file_path.is_some()
                } else {
                    self.provider.is_some()
                }
            }
            RootStep::Version => {
                if self.is_local() {
                    self.file_path.is_some()
                        && (self.provider != Some(Provider::KernelSULocal)
                            || self.ksuinit_path.is_some() && self.module_path.is_some())
                } else {
                    self.version.is_some()
                }
            }
            RootStep::NightlySource => match self.nightly_source {
                // ManualInput also needs the popup's run ID committed.
                Some(NightlySource::AutoDetect) => true,
                Some(NightlySource::ManualInput) => {
                    self.run_id.as_deref().is_some_and(|s| !s.is_empty())
                }
                None => false,
            },
            RootStep::Folder => self.folder_path.is_some(),
            // KPM embedding is optional.
            RootStep::Kpm | RootStep::Confirm => true,
            RootStep::Flash => false,
        }
    }
}
