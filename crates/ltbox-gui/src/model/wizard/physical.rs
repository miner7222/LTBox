//! Physical Storage wizards (Advanced → Dump/Flash Physical).
//!
//! LUN-level counterparts to the partition wizards: no GPT scan; the user picks
//! a LUN (0..=5) and the exec pass reads or writes the whole LUN. Mirrors qdlrs
//! `Dump` (whole-disk variant) and `OverwriteStorage`.

use super::*;

pub(crate) const PHYS_LUN_COUNT: usize = 6;

#[derive(Default)]
pub(crate) struct DumpPhysWizard {
    pub(crate) step: DumpPhysStep,
    pub(crate) loader_path: Option<String>,
    pub(crate) selected: [bool; PHYS_LUN_COUNT],
    pub(crate) output_dir: Option<String>,
    pub(crate) loader_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DumpPhysStep {
    #[default]
    Loader,
    Select,
    Exec,
}

impl WizardStep for DumpPhysStep {
    fn label_key(self) -> &'static str {
        match self {
            Self::Loader => "edl_loader_label",
            Self::Select => "phys_step_select",
            Self::Exec => "dump_parts_step_dump",
        }
    }
}

impl Wizard for DumpPhysWizard {
    type Step = DumpPhysStep;

    fn steps(&self) -> &'static [DumpPhysStep] {
        &[
            DumpPhysStep::Loader,
            DumpPhysStep::Select,
            DumpPhysStep::Exec,
        ]
    }
    fn step(&self) -> DumpPhysStep {
        self.step
    }
    fn set_step(&mut self, step: DumpPhysStep) {
        self.step = step;
    }
    fn can_next(&self) -> bool {
        match self.step {
            DumpPhysStep::Loader => self.loader_path.is_some() && self.loader_error.is_none(),
            DumpPhysStep::Select => self.selected.iter().any(|&s| s),
            DumpPhysStep::Exec => false,
        }
    }
}

impl DumpPhysWizard {
    pub(crate) fn selected_luns(&self) -> Vec<u8> {
        self.selected
            .iter()
            .enumerate()
            .filter_map(|(i, &s)| if s { Some(i as u8) } else { None })
            .collect()
    }
}

#[derive(Default)]
pub(crate) struct FlashPhysWizard {
    pub(crate) step: FlashPhysStep,
    pub(crate) loader_path: Option<String>,
    pub(crate) selected: [bool; PHYS_LUN_COUNT],
    pub(crate) file_paths: [Option<String>; PHYS_LUN_COUNT],
    pub(crate) loader_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FlashPhysStep {
    #[default]
    Loader,
    Select,
    Confirm,
    Exec,
}

impl WizardStep for FlashPhysStep {
    fn label_key(self) -> &'static str {
        match self {
            Self::Loader => "edl_loader_label",
            Self::Select => "phys_step_select",
            Self::Confirm => "flash_step_confirm",
            Self::Exec => "flash_step_flash",
        }
    }
}

impl FlashPhysWizard {
    /// (LUN, file_path) pairs for every selected, file-bound row.
    pub(crate) fn active_pairs(&self) -> Vec<(u8, String)> {
        (0..PHYS_LUN_COUNT)
            .filter_map(|i| {
                if self.selected[i] {
                    self.file_paths[i].clone().map(|p| (i as u8, p))
                } else {
                    None
                }
            })
            .collect()
    }
}

impl Wizard for FlashPhysWizard {
    type Step = FlashPhysStep;

    fn steps(&self) -> &'static [FlashPhysStep] {
        &[
            FlashPhysStep::Loader,
            FlashPhysStep::Select,
            FlashPhysStep::Confirm,
            FlashPhysStep::Exec,
        ]
    }
    fn step(&self) -> FlashPhysStep {
        self.step
    }
    fn set_step(&mut self, step: FlashPhysStep) {
        self.step = step;
    }
    fn can_next(&self) -> bool {
        match self.step {
            FlashPhysStep::Loader => self.loader_path.is_some() && self.loader_error.is_none(),
            // At least one row selected AND every selected row has a file.
            FlashPhysStep::Select => {
                let any = self.selected.iter().any(|&s| s);
                let all_have_file = self
                    .selected
                    .iter()
                    .zip(self.file_paths.iter())
                    .all(|(&s, f)| !s || f.is_some());
                any && all_have_file
            }
            FlashPhysStep::Confirm => true,
            FlashPhysStep::Exec => false,
        }
    }
}
