//! Simple Firmware Flash wizard state (Advanced → EDL ops).

use super::*;

/// Minimal flash wizard for the "Firmware Simple Flasher" advanced op: pick a
/// firmware folder, review a read-only confirm screen, flash. No region /
/// rollback / data choices: the firmware's own rawprogram runs verbatim.
#[derive(Default)]
pub(crate) struct SimpleFlashWizard {
    pub(crate) step: SimpleFlashStep,
    pub(crate) firmware_folder: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SimpleFlashStep {
    #[default]
    Source,
    Confirm,
    Exec,
}

impl WizardStep for SimpleFlashStep {
    fn label_key(self) -> &'static str {
        match self {
            Self::Source => "adv_step_source",
            Self::Confirm => "flash_step_confirm",
            Self::Exec => "flash_step_flash",
        }
    }
}

impl Wizard for SimpleFlashWizard {
    type Step = SimpleFlashStep;

    fn steps(&self) -> &'static [SimpleFlashStep] {
        &[
            SimpleFlashStep::Source,
            SimpleFlashStep::Confirm,
            SimpleFlashStep::Exec,
        ]
    }
    fn step(&self) -> SimpleFlashStep {
        self.step
    }
    fn set_step(&mut self, step: SimpleFlashStep) {
        self.step = step;
    }
    fn can_next(&self) -> bool {
        match self.step {
            SimpleFlashStep::Source => self.firmware_folder.is_some(),
            SimpleFlashStep::Confirm => true,
            SimpleFlashStep::Exec => false,
        }
    }
}
