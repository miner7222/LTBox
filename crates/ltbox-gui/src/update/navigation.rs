//! View switching, Start over and the sidebar animation.

use super::*;

impl App {
    pub(super) fn navigate(&mut self, v: View) -> Task<Message> {
        if self.current_view == View::KonaBess
            && v != View::KonaBess
            && !self.operation.is_running()
            && !self.konabess_in_progress()
        {
            self.bump_picker_epoch();
            self.konabess.reset();
        }
        self.current_view = v;
        // Entry resets skip busy and in-progress wizards so a sidebar bounce keeps
        // state and picks (and never kicks a running flash back to step 0).
        let busy = self.operation.is_running();
        if v == View::Root && !busy && !self.root.is_in_exec() && !self.root.is_on_confirm_step() {
            self.bump_picker_epoch();
            self.root.reset();
        }
        if v == View::Flash && !busy && !self.flash.is_in_exec() && !self.flash.is_on_confirm_step()
        {
            self.bump_picker_epoch();
            self.flash.reset();
            // Fresh entry clears any in-flight region lookup. Normal models stay on
            // the region choices; only the PRC-only SKU and the demo setup skip them.
            self.queries.region_pending = None;
            self.flash_serial_prompt = None;
            return self.prepare_flash_region_on_entry();
        }
        if v == View::SystemUpdate
            && !busy
            && !self.sysupdate.is_in_exec()
            && !self.sysupdate.is_on_confirm_step()
        {
            self.bump_picker_epoch();
            self.sysupdate.reset();
        }
        if v == View::Unroot
            && !busy
            && !self.unroot.is_in_exec()
            && !self.unroot.is_on_confirm_step()
        {
            self.bump_picker_epoch();
            self.unroot.reset();
        }
        if v == View::KonaBess
            && !busy
            && matches!(
                self.konabess.step,
                KonaBessStep::Loader | KonaBessStep::Table
            )
            && !self.konabess_in_progress()
        {
            self.bump_picker_epoch();
            self.konabess.reset();
            self.apply_remembered_loader_to_konabess();
        }
        // Unroot loader pre-fill happens on `UnrootNext`, not on view entry, so the
        // loader step stays reachable for picking a different loader.
        // Advanced view: reset every sub-wizard and the generic wizard's action and
        // file on entry so a sidebar bounce doesn't reopen one with a stale path.
        if v == View::Advanced && !busy && !self.advanced_in_progress() {
            self.set_advanced_wizard_open(AdvancedWizardOpen::None);
            if self.adv_wizard.action.is_some() {
                self.bump_picker_epoch();
            }
            self.adv_wizard = AdvWizard::default();
            self.flash_parts = FlashPartsWizard::default();
            self.dump_parts = DumpPartsWizard::default();
            self.flash_phys = FlashPhysWizard::default();
            self.dump_phys = DumpPhysWizard::default();
            self.simple_flash = SimpleFlashWizard::default();
        }
        // Settings entry: rescan removable temp files so the cleanup button
        // reflects the disk.
        if v == View::Settings && !self.cleaning_temp {
            return self.scan_temp_files_task();
        }
        Task::none()
    }

    pub(super) fn start_over(&mut self) -> Task<Message> {
        // The shared footer calls StartOver for Cancel. A partition
        // scan may have moved the device into EDL; release that session
        // through the same entry-mode-aware path as the table's Cancel.
        if self.current_view == View::Advanced
            && self.advanced_wizard_open == AdvancedWizardOpen::FlashParts
            && matches!(
                self.flash_parts.step,
                FlashPartsStep::Select | FlashPartsStep::Confirm
            )
        {
            return self.update(Message::FlashParts(FlashPartsMsg::FlashPartsClose));
        }
        self.bump_picker_epoch();
        match self.current_view {
            View::Root => self.root.reset(),
            View::Flash => self.flash.reset(),
            View::SystemUpdate => self.sysupdate.reset(),
            View::Unroot => self.unroot.reset(),
            View::KonaBess => {
                // A prepared inspection left the device in EDL: Start over
                // releases it through the cancel worker, as Cancel does. A
                // cancel already in flight finishes the cleanup itself.
                let demo = {
                    #[cfg(feature = "demo")]
                    {
                        demo::is_active(self)
                    }
                    #[cfg(not(feature = "demo"))]
                    {
                        false
                    }
                };
                if self.konabess.prepared.is_some()
                    && matches!(
                        self.konabess.step,
                        KonaBessStep::Table | KonaBessStep::Confirm
                    )
                    && !demo
                {
                    self.error_msg = None;
                    self.operation_error = None;
                    if self.operation.is_running() {
                        return Task::none();
                    }
                    return self.cancel_konabess_inspection();
                }
                self.konabess.reset();
                self.apply_remembered_loader_to_konabess();
            }
            View::Advanced => {
                // Return to the Advanced grid, not step 0 of the open sub-flow.
                self.set_advanced_wizard_open(AdvancedWizardOpen::None);
                self.flash_parts.reset();
                self.dump_parts.reset();
                self.dump_phys.reset();
                self.flash_phys.reset();
                self.simple_flash.reset();
                self.adv_wizard.reset();
                self.adv_confirm_path = None;
                self.set_image_info_log(String::new());
            }
            _ => {}
        }
        self.error_msg = None;
        self.operation_error = None;
        Task::none()
    }

    pub(super) fn sidebar_anim_tick(&mut self) -> Task<Message> {
        // Expanded has no hover drawer. Clear compact hover state
        // inherited across a resize, then let the same spring settle
        // invisibly to its compact-collapsed resting value.
        if self.window_size_class() == WindowSizeClass::Expanded {
            self.sidebar_expanded = false;
        }
        // M3 Expressive default spatial: stiffness 380, ratio 0.8.
        const STIFFNESS: f32 = 380.0;
        let damping = 2.0 * 0.8 * STIFFNESS.sqrt();
        const DT: f32 = 0.016;
        let target = self.sidebar_anim_target();
        let label_target = f32::from(self.sidebar_expanded);
        if theme_detect::reduced_motion() {
            self.sidebar_anim = target;
            self.sidebar_velocity = 0.0;
            self.sidebar_label_alpha = label_target;
            self.sidebar_label_velocity = 0.0;
            return Task::none();
        }
        // Closed-form critically damped default effects spring (1600/1).
        // Unlike spatial motion, opacity cannot overshoot.
        let offset = self.sidebar_label_alpha - label_target;
        let c = self.sidebar_label_velocity + 40.0 * offset;
        let decay = (-40.0 * DT).exp();
        self.sidebar_label_alpha = (label_target + (offset + c * DT) * decay).clamp(0.0, 1.0);
        self.sidebar_label_velocity = (self.sidebar_label_velocity - 40.0 * c * DT) * decay;
        if (self.sidebar_label_alpha - label_target).abs() < 0.001
            && self.sidebar_label_velocity.abs() < 0.05
        {
            self.sidebar_label_alpha = label_target;
            self.sidebar_label_velocity = 0.0;
        }
        let displacement = target - self.sidebar_anim;
        let force = displacement * STIFFNESS;
        let damp = -self.sidebar_velocity * damping;
        self.sidebar_velocity += (force + damp) * DT;
        let next = self.sidebar_anim + self.sidebar_velocity * DT;
        // Settle only when displacement AND velocity are near zero, tested on this
        // tick's new value: `subscription` stops ticking on the same condition, so
        // testing the old value would leave the rail a hair off zero and the
        // drawer shadow stuck.
        if (target - next).abs() < 0.001 && self.sidebar_velocity.abs() < 0.05 {
            self.sidebar_anim = target;
            self.sidebar_velocity = 0.0;
        } else {
            self.sidebar_anim = next.clamp(-0.05, 1.05);
        }
        Task::none()
    }
}
