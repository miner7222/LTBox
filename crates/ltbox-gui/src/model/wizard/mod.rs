//! Per-flow wizard state structs and their navigation logic.

use crate::pickers;
use crate::{
    AdvAction, ConnectionStatus, Family, LOADER_PICKER_EXTS, NightlySource, Provider, RootMode,
    SkrootFlavor, VerChoice, is_loader_file,
};
use std::collections::BTreeMap;

use ltbox_patch::konabess::{
    GpuGroup, GpuTable, GpuTableIssue, GpuTableValidation, KonaBessExport, VendorBootDtbInfo,
    build_gpu_level_from_template, chip_names_match, normalize_edited_gpu_table, parse_gpu_cell,
    validate_gpu_table,
};

mod advanced;
mod flash;
mod konabess;
mod partitions;
mod physical;
mod root;
mod simple_flash;
mod sysupdate;
mod unroot;

pub(crate) use advanced::*;
pub(crate) use flash::*;
pub(crate) use konabess::*;
pub(crate) use partitions::*;
pub(crate) use physical::*;
pub(crate) use root::*;
pub(crate) use simple_flash::*;
pub(crate) use sysupdate::*;
pub(crate) use unroot::*;

/// One screen of a wizard, named instead of numbered.
pub(crate) trait WizardStep: Copy + PartialEq + 'static {
    /// Locale key of the step-bar label.
    fn label_key(self) -> &'static str;
}

/// Wizard contract: `next` / `back` walk [`Wizard::steps`], the route the
/// current choices give, and `step` names the screen that is showing.
pub(crate) trait Wizard: Default {
    type Step: WizardStep;

    fn steps(&self) -> &'static [Self::Step];
    fn step(&self) -> Self::Step;
    fn set_step(&mut self, step: Self::Step);
    fn can_next(&self) -> bool;

    /// Position of `step` in the route; the first step when it is not on it.
    fn step_index(&self) -> usize {
        let step = self.step();
        self.steps().iter().position(|s| *s == step).unwrap_or(0)
    }
    fn reset(&mut self) {
        *self = Self::default();
    }
    fn next(&mut self) {
        if let Some(step) = self.steps().get(self.step_index() + 1) {
            self.set_step(*step);
        }
    }
    fn back(&mut self) {
        if let Some(index) = self.step_index().checked_sub(1) {
            self.set_step(self.steps()[index]);
        }
    }
    // Both compare positions, not steps: an index kept across a route change
    // can lie past the route, and that is neither exec nor confirm.
    fn is_in_exec(&self) -> bool {
        self.step_index() + 1 == self.steps().len()
    }
    /// True on the confirm/start screen, the step just before exec. A sidebar
    /// bounce here keeps the wizard instead of resetting to the first step.
    fn is_on_confirm_step(&self) -> bool {
        self.step_index() + 2 == self.steps().len()
    }
}
