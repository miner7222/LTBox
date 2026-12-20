//! Advanced-menu handlers: physical/partition dump+flash, wizard nav.

use crate::*;

mod partitions;
mod physical;
mod simple;
mod wizard;

impl App {
    /// Device a picker opened now is bound to.
    pub(crate) fn picker_origin(&self) -> PickerOrigin {
        PickerOrigin {
            device: self.device.identity(),
            epoch: self.picker_epoch,
        }
    }

    /// Native dialogs and synchronous recent-path buttons share the same
    /// handlers. Only the dialog can outlive the wizard that requested it.
    pub(crate) fn picker_reply(&self) -> impl Fn(Message) -> Message + use<> {
        let origin = self.picker_origin();
        move |reply| Message::PickerReply(origin.clone(), Box::new(reply))
    }

    /// Invalidate every picker reply still in flight.
    pub(crate) fn bump_picker_epoch(&mut self) {
        self.picker_epoch = self.picker_epoch.wrapping_add(1);
    }

    /// Open or close an Advanced wizard; replies from pickers opened before the
    /// change are stale, even when the same wizard is reopened. Staying closed
    /// (`None` → `None`, e.g. visiting Advanced) changes nothing, so a picker
    /// opened elsewhere (the EDL reboot loader) stays valid.
    pub(crate) fn set_advanced_wizard_open(&mut self, open: AdvancedWizardOpen) {
        let stays_closed = open == AdvancedWizardOpen::None
            && self.advanced_wizard_open == AdvancedWizardOpen::None;
        self.advanced_wizard_open = open;
        if !stays_closed {
            self.bump_picker_epoch();
        }
    }

    /// Whether a picker reply still belongs to the device in front of us.
    pub(crate) fn picker_origin_is_current(&self, origin: &PickerOrigin) -> bool {
        *origin == self.picker_origin()
    }
}
