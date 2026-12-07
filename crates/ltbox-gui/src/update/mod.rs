//! Top-level `Message` dispatcher: routes each variant to an `update_*`
//! handler or handles it inline.

use crate::*;
use iced::Task;
use ltbox_core::tr_args;

#[cfg(test)]
mod device_poll_tests;
#[cfg(test)]
mod poll_gate_tests;

mod advanced;
mod device_poll_gate;
mod flash;
mod konabess;
mod reboot;
mod root;
mod self_update_gate;
mod settings;
mod sys;
mod unroot;
mod window;

#[cfg(not(test))]
fn read_session_target() -> Option<ltbox_device::selection::TargetIdentity> {
    ltbox_device::selection::current_target()
}

/// Tests share one process-wide device-layer target across threads; read the
/// per-thread stand-in instead.
#[cfg(test)]
fn read_session_target() -> Option<ltbox_device::selection::TargetIdentity> {
    device_choice::test_target::current()
}

/// Probe ADB, then Fastboot, then (when `probe_edl`) EDL, filling `r` from the
/// first that answers. Opens transports: the caller has decided that the
/// device they reach is the single device or the session target.
fn probe_transports(r: &mut DevicePollResult, probe_edl: bool) {
    // ADB first: distinguish unauthorized /
    // authorizing from a ready device.
    let mut adb = ltbox_device::adb::AdbManager::new();
    match adb.check_device_state() {
        Ok(Some("adb_server_blocking")) => {
            r.status = ConnectionStatus::AdbServerBlocking;
            return;
        }
        Ok(Some("unauthorized")) | Ok(Some("authorizing")) => {
            r.status = ConnectionStatus::AdbUnauthorized;
            return;
        }
        Ok(Some("sideload")) => {
            r.status = ConnectionStatus::AdbSideload;
            return;
        }
        Ok(Some("device")) | Ok(Some("recovery")) => {
            let raw_model = adb.get_model().ok().flatten().unwrap_or_default();
            // Empty model = USB debugging off or auth pending (`adbd: error: closed`);
            // report AdbUnauthorized so the dashboard doesn't call the platform
            // unsupported.
            if raw_model.is_empty() {
                r.status = ConnectionStatus::AdbUnauthorized;
                return;
            }
            // TWRP: `twrp_<model>` via `ro.product.device`.
            r.status = if is_twrp_product(&raw_model) {
                ConnectionStatus::AdbRecovery
            } else {
                ConnectionStatus::Adb
            };
            r.model = strip_twrp_prefix(&raw_model);
            r.android_version = adb
                .shell("getprop ro.build.version.release")
                .unwrap_or_default()
                .trim()
                .to_string();
            r.slot = adb.get_slot_suffix().ok().flatten().unwrap_or_default();
            let fw_raw = adb.shell("getprop ro.build.display.id").unwrap_or_default();
            r.firmware = trim_build_display(&fw_raw);
            r.firmware_full = fw_raw.trim().to_string();
            r.arb = arb_from_model(&r.model).to_string();
            let hwboard = adb.shell("getprop ro.boot.hwboardid").unwrap_or_default();
            if !hwboard.is_empty() {
                let (ram, storage) = parse_hwboardid_ram_storage(&hwboard);
                r.ram = ram;
                r.storage = storage;
            }
            r.market_name = select_device_name(|prop| {
                adb.shell(&format!("getprop {prop}")).unwrap_or_default()
            });
            let hw = adb.shell("getprop ro.boot.hardware").unwrap_or_default();
            r.platform_supported = Some(hw.to_lowercase() == "qcom");
            if let Some(sn) = adb.serial() {
                r.serial = sn.to_string();
            }
            return;
        }
        _ => {
            // Offline / noperm / detached fall through to Fastboot/EDL.
        }
    }
    // Open once and reuse the handle for get_all_vars: an open+drop followed
    // by an immediate re-open can fail transiently on Windows WinUSB and
    // leave blank Fastboot fields until a later poll.
    if let Ok(mut dev) = ltbox_device::fastboot::FastbootDevice::open() {
        r.status = ConnectionStatus::Fastboot;
        r.fastboot_userspace = dev.is_userspace();
        let vars = dev.get_all_vars().unwrap_or_default();
        r.model = vars.model.unwrap_or_default();
        r.slot = vars.current_slot.unwrap_or_default();
        let fw_raw = vars.build_display_id.unwrap_or_default();
        r.firmware = trim_build_display(&fw_raw);
        r.firmware_full = fw_raw.trim().to_string();
        r.ram = vars.ram_gb.unwrap_or_default();
        r.storage = vars.storage_gb.unwrap_or_default();
        r.market_name = vars.product.unwrap_or_default();
        r.serial = vars.serialno.unwrap_or_default();
        // Bootloader mode reports committed floors, but the Dashboard cell stays
        // a model-based yes/no like every other transport; the numbers are shown
        // in the rollback popup.
        r.arb = arb_from_model(&r.model).to_string();
        r.rollback_floors =
            ltbox_patch::rollback::classify_fastboot_rollback_floors(&vars.rollback_indices);
        return;
    }
    if probe_edl && ltbox_device::edl::check_device() {
        r.status = ConnectionStatus::Edl;
    }
}

impl App {
    /// Close device-bound views when identity or transport changes. Completed
    /// serial-keyed caches remain available for their original device.
    fn invalidate_device_views(&mut self) {
        self.rollback_popup_open = false;
        self.device_info_popup = None;
        self.ota_popup = None;
        self.qfil_popup = None;
        self.queries.invalidate_context();
    }

    /// The device layer's session target. Demo scenes never read it.
    fn session_target(&self) -> Option<ltbox_device::selection::TargetIdentity> {
        #[cfg(feature = "demo")]
        if self.demo_scene.is_some() {
            return None;
        }
        read_session_target()
    }

    /// The only GUI writer of the device layer's session target (I7): on the
    /// update loop, never while an operation runs or a poll is in flight.
    /// Returns whether the target changed; every change forgets what was read
    /// from the previous device.
    pub(crate) fn apply_target_action(&mut self, action: device_choice::TargetAction) -> bool {
        #[cfg(feature = "demo")]
        if self.demo_scene.is_some() {
            return false;
        }
        if action == device_choice::TargetAction::Keep {
            return false;
        }
        if self.operation.is_running() || self.queries.poll_in_flight.is_some() {
            tracing::warn!("session target left unchanged while the device is in use: {action:?}");
            return false;
        }
        let current = self.session_target();
        let changed = match action {
            device_choice::TargetAction::Keep => false,
            device_choice::TargetAction::Clear => {
                if current.is_some() {
                    tracing::debug!("clearing the session target");
                    #[cfg(test)]
                    device_choice::test_target::clear();
                    #[cfg(not(test))]
                    ltbox_device::selection::clear_target();
                    true
                } else {
                    false
                }
            }
            device_choice::TargetAction::Set(identity) => {
                if current.as_ref() != Some(&identity) {
                    tracing::debug!("session target set: {identity:?}");
                    #[cfg(test)]
                    device_choice::test_target::set(identity);
                    #[cfg(not(test))]
                    ltbox_device::selection::set_target(identity);
                    true
                } else {
                    false
                }
            }
        };
        if changed {
            self.forget_previous_target();
        }
        changed
    }

    /// The session target moved (A to B, none to B, or cleared). Nothing read
    /// from the previous device may reach a Start: the snapshot reads as
    /// disconnected, so `device_block_reason` blocks every Start until a poll
    /// of the new target is applied. Runs under I7, so no worker owns these
    /// inputs; execution results stay, as on a disconnect.
    fn forget_previous_target(&mut self) {
        self.device = device_snapshot::DeviceSnapshot::default();
        self.invalidate_device_views();
        // Dialogs that act on "the device" were opened for the previous one.
        self.reboot_confirm_target = None;
        self.flash_serial_prompt = None;
        self.confirm_edit_field = None;
        // Pre-execution scans and probes read the previous device.
        if !self.flash_parts.is_in_exec() {
            self.flash_parts.reset();
        }
        if !self.dump_parts.is_in_exec() {
            self.dump_parts.reset();
        }
        // An automatic region came from the previous serial and the PRC-only
        // shortcut from its model; neither is distinguishable from a pick now.
        if !self.flash.is_in_exec() {
            self.flash.reset();
        }
        // The inspection dumped the previous device. Its EDL cancel worker
        // would now reach the new target, so only the local copy goes.
        if self.konabess.prepared.is_some() {
            self.konabess.cleanup_prepared();
            self.konabess.step = KonaBessStep::Loader;
        }
        if !self.root.kernel_version_manual {
            self.root.kernel_version = None;
        }
        // A backup picked for the previous device names only its model, so on a
        // same-model GBL tablet it would restore the previous device's images.
        if !self.unroot.is_in_exec() {
            self.unroot.reset();
        }
        // Queued device work (`defers_message`) was meant for the previous
        // device and goes; choice input and host-only actions survive.
        let queued = self.queries.poll_deferred.len();
        self.queries.poll_deferred.retain(|message| {
            matches!(
                message,
                Message::DeviceChoice(_)
                    | Message::InstallSelfUpdate
                    | Message::KillAdbServer
                    | Message::InstallDrivers
                    | Message::ConfirmCloseSoftwareFix
                    | Message::ForceCloseSoftwareFix
                    | Message::Settings(SettingsMsg::SetQcomDriverMode(_))
            )
        });
        let dropped = queued - self.queries.poll_deferred.len();
        if dropped > 0 {
            tracing::debug!("dropped {dropped} device action(s) queued before the target changed");
        }
    }

    fn apply_device_snapshot(&mut self, mut poll: DevicePollResult) {
        let target_held = self.session_target().is_some();
        let action = self
            .device_choice
            .apply(poll.inventory.clone(), target_held);
        self.apply_target_action(action);
        if self.device_choice.chosen_absent() {
            // The chosen device is rebooting or unplugged: show it disconnected.
            poll.status = ConnectionStatus::None;
        }
        self.apply_observed_connection(poll);
    }

    /// Fold a connection observation into the snapshot without touching the
    /// choice state. For results that did not enumerate USB (a GPT scan
    /// proving EDL): their empty inventory says nothing about attached devices.
    pub(crate) fn apply_observed_connection(&mut self, poll: DevicePollResult) {
        let change = self.device.apply(poll);
        if change.reset_identity || change.context_changed {
            self.invalidate_device_views();
        }
        // A running worker owns its captured inputs. Completed scans must not
        // survive a disconnect or a newly identified device.
        if !self.operation.is_running()
            && (change.reset_identity
                || (change.context_changed && self.device.connection != ConnectionStatus::Edl))
        {
            // Preserve execution/results across the worker's reboot or disconnect.
            // Only pre-execution scans belong to the previous device context.
            if !self.flash_parts.is_in_exec() {
                self.flash_parts.reset();
            }
            if !self.dump_parts.is_in_exec() {
                self.dump_parts.reset();
            }
        }
        if change.left_fastboot
            || (self.device.connection != ConnectionStatus::Fastboot
                && !self
                    .device
                    .is_fresh(device_snapshot::SnapshotField::RollbackFloors))
        {
            self.rollback_popup_open = false;
        }
    }

    fn open_available_release_page(&self) {
        let Some(release) = self.update_available.as_ref() else {
            return;
        };
        // `open::that_detached` hands the URL to the host's default handler.
        // Failure is logged, not surfaced, like other external links.
        if let Err(error) = open::that_detached(&release.html_url) {
            tracing::warn!("failed to open update URL: {error}");
        }
    }

    fn open_country_popup(&mut self) {
        self.country_popup_search.clear();
        self.country_popup_draft = if self.adv_needs_country {
            self.country_popup_selected_code()
                .map(|code| CountryAction::Set(code.to_string()))
                .unwrap_or(CountryAction::Unset)
        } else {
            self.wf_config.country_action.clone()
        };
        self.country_popup_open = true;
    }

    pub(crate) fn update(&mut self, msg: Message) -> Task<Message> {
        let previous_error = self.error_msg.clone();
        let task = self.update_with_gates(msg);
        if self.error_msg != previous_error
            && let Some(error) = self.error_msg.clone()
            && !self
                .log_lines
                .last()
                .is_some_and(|line| line.contains(&error))
        {
            // Banners show only a summary. Preserve the complete diagnostic
            // even for validation and picker failures outside OperationError.
            self.log_push(tr_args!("log_operation_error", error = error));
        }
        task
    }

    fn update_with_gates(&mut self, msg: Message) -> Task<Message> {
        let msg = match msg {
            Message::DeviceLookupEvent(token, message) => {
                if !self.queries.finish_lookup(token) {
                    return Task::none();
                }
                *message
            }
            Message::OperationEvent(id, message) => {
                if self.operation.id() != Some(id) {
                    return Task::none();
                }
                *message
            }
            message => message,
        };
        let previous = self.operation.id();
        let task = self.dispatch_message(msg);
        if self.operation.id() != previous
            && let Some(id) = self.operation.bind_completion()
        {
            task.map(move |message| match message {
                Message::OperationEvent(..) => message,
                message => Message::OperationEvent(id, Box::new(message)),
            })
        } else {
            task
        }
    }

    fn dispatch_message(&mut self, msg: Message) -> Task<Message> {
        // Input queued before a reservation (including native picker replies)
        // must not start or reshape another workflow while its owner runs.
        // Navigation and log/window controls remain available.
        if self.operation.is_running()
            && !matches!(msg, Message::Navigate(_))
            && (self_update_gate::blocks_message(&msg)
                || matches!(msg, Message::FileSelected(_) | Message::FolderSelected(_)))
        {
            return Task::none();
        }
        if self.operation.direct_update.is_active() && self_update_gate::blocks_message(&msg) {
            return Task::none();
        }
        #[cfg(feature = "demo")]
        if demo::blocks_device_action(self, &msg) {
            return Task::none();
        }
        if (self.queries.poll_in_flight.is_some()
            || self.adb_server_kill_in_flight
            || self.software_fix.closing)
            && device_poll_gate::defers_message(self, &msg)
        {
            self.queries.poll_deferred.push_back(msg);
            return Task::none();
        }
        match msg {
            Message::FocusMove(backward) => {
                return (if backward {
                    iced::widget::operation::focus_previous()
                } else {
                    iced::widget::operation::focus_next()
                })
                .chain(focus_button::reveal_focus());
            }
            Message::DeviceLookupEvent(..) => unreachable!("lookup envelopes are handled at entry"),
            Message::OperationEvent(..) => unreachable!("operation envelopes are handled at entry"),
            Message::StartupDisclaimerToggled(checked) => {
                self.startup_disclaimer_checked = checked;
            }
            Message::StartupDisclaimerConfirm => {
                if self.startup_disclaimer_checked {
                    self.startup_disclaimer_open = false;
                    if let Some(model) = self.dual_usb_advisory_model().map(str::to_owned) {
                        self.dual_usb_help_name = self.device.market_name.trim().to_owned();
                        self.dual_usb_help_model = model;
                        self.dual_usb_help_open = true;
                    }
                }
            }
            Message::StartupDisclaimerExit => {
                return self.update_window(WindowMsg::WindowClose);
            }
            Message::HelpShow(title, body) => {
                self.help_dialog = Some((title, body));
            }
            Message::HelpClose => {
                self.help_dialog = None;
            }
            Message::AboutLicensesOpen => {
                self.about_licenses_open = true;
            }
            Message::AboutLicensesClose => {
                self.about_licenses_open = false;
            }
            // Window chrome (titlebar buttons, drag/resize, persisted geometry) lives in `update_window`.
            Message::Window(m) => return self.update_window(m),
            Message::WindowResized(w, h) => return self.update_window_resized(w, h),
            Message::WindowMaximized(maximized) => {
                self.window_maximized = maximized;
            }
            Message::WindowGeometryMeasured(request, w, h, maximized) => {
                if request == self.window_size_last_change {
                    self.window_maximized = maximized;
                    if !maximized {
                        self.window_restore_size = (w, h);
                        self.window_size_dirty = true;
                    }
                }
            }
            Message::PersistWindowSize => return self.update_persist_window_size(),
            Message::Noop => {}
            Message::RebootWaitDismiss => {
                self.reboot_wait_dialog_open = false;
            }
            Message::ResumeBusyOperation => {
                if let Some(view) =
                    busy_navigation_target(self.operation.is_running(), self.operation.view())
                {
                    return self.update(Message::Navigate(view));
                }
            }
            Message::Navigate(v) => {
                if self.current_view == View::KonaBess
                    && v != View::KonaBess
                    && !self.operation.is_running()
                    && !self.konabess_in_progress()
                {
                    self.konabess.reset();
                }
                self.current_view = v;
                // Entry resets skip busy and in-progress wizards so a sidebar bounce keeps
                // state and picks (and never kicks a running flash back to step 0).
                let busy = self.operation.is_running();
                if v == View::Root
                    && !busy
                    && !self.root.is_in_exec()
                    && !self.root.is_on_confirm_step()
                {
                    self.root.reset();
                }
                if v == View::Flash
                    && !busy
                    && !self.flash.is_in_exec()
                    && !self.flash.is_on_confirm_step()
                {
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
                    self.sysupdate.reset();
                }
                if v == View::Unroot
                    && !busy
                    && !self.unroot.is_in_exec()
                    && !self.unroot.is_on_confirm_step()
                {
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
                    self.konabess.reset();
                    self.apply_remembered_loader_to_konabess();
                }
                // Unroot loader pre-fill happens on `UnrootNext`, not on view entry, so the
                // loader step stays reachable for picking a different loader.
                // Advanced view: reset every sub-wizard and the generic wizard's action and
                // file on entry so a sidebar bounce doesn't reopen one with a stale path.
                if v == View::Advanced && !busy && !self.advanced_in_progress() {
                    self.advanced_wizard_open = AdvancedWizardOpen::None;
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
            }
            Message::SetTheme(choice) => {
                self.theme_choice = choice;
                self.dark_mode = match choice {
                    ThemeChoice::Light => false,
                    ThemeChoice::Dark => true,
                    ThemeChoice::System => theme_detect::system_prefers_dark(),
                };
                self.sync_runtime_theme();
                self.persist_settings();
            }
            Message::RefreshSystemTheme => {
                if self.theme_choice == ThemeChoice::System {
                    let dark = theme_detect::system_prefers_dark();
                    if self.dark_mode != dark {
                        self.dark_mode = dark;
                        self.sync_runtime_theme();
                        self.persist_settings();
                    }
                }
            }
            Message::ToggleLogPopup(open) => {
                self.log_popup_open = open;
            }
            Message::Settings(m) => return self.update_settings(m),
            Message::Flash(m) => return self.update_flash(m),
            Message::CountrySearchInput(query) => {
                self.country_popup_search = query;
            }
            Message::SelectCountry(code) => {
                // PRC-only models accept only `CN` in the Flash wizard; drop a stale dispatch
                // for any other code, except the Advanced Change Country Code op (any
                // country, any model).
                if self.is_prc_only() && !self.adv_needs_country && !code.eq_ignore_ascii_case("CN")
                {
                    return Task::none();
                }
                self.country_popup_draft = CountryAction::Set(code);
            }
            Message::CountryPopupConfirm => {
                let draft = self.country_popup_draft.clone();
                if self.adv_needs_country {
                    let CountryAction::Set(code) = draft else {
                        return Task::none();
                    };
                    // Advanced wizard stores on `adv_wizard.country` and
                    // always requires a concrete target.
                    self.adv_wizard.country = Some(code);
                    self.adv_needs_country = false;
                } else {
                    // Wipe mode requires an explicit country or Skip choice;
                    // keep-data may retain its neutral Unset value.
                    if self.wf_config.wipe && matches!(draft, CountryAction::Unset) {
                        return Task::none();
                    }
                    self.wf_config.country_action = draft;
                }
                self.country_popup_open = false;
                self.country_popup_search.clear();
            }
            Message::SkipCountryPatch => {
                // Flash wizard only — stage "Do not change" and leave the
                // popup open until the footer action confirms it.
                if !self.adv_needs_country {
                    self.country_popup_draft = CountryAction::Skip;
                }
            }
            Message::DismissCountryPopup => {
                self.country_popup_open = false;
                self.country_popup_search.clear();
                self.country_popup_draft = CountryAction::Unset;
                if self.adv_needs_country {
                    self.adv_needs_country = false;
                    self.adv_wizard.reset();
                    self.adv_confirm_path = None;
                } else if self.flash.step() == FlashStep::Folder
                    && matches!(self.wf_config.country_action, CountryAction::Unset)
                {
                    // Flash wizard — back to Data so user can switch wipe off.
                    self.flash.back();
                }
            }
            Message::SelectRegionTarget(target) => {
                // A row only selects; `ConfirmRegionTarget` commits.
                self.adv_wizard.region_target_pending = Some(target);
            }
            Message::ConfirmRegionTarget => {
                if let Some(target) = self.adv_wizard.region_target_pending.take() {
                    self.adv_wizard.region_target = Some(target);
                    self.region_target_popup_open = false;
                }
            }
            Message::DismissRegionTargetPopup => {
                self.region_target_popup_open = false;
                self.adv_wizard.region_target_pending = None;
            }
            Message::Sys(m) => return self.update_sys(m),
            Message::Root(m) => return self.update_root(m),
            Message::Unroot(m) => return self.update_unroot(m),
            Message::Adv(m) => return self.update_adv(m),
            Message::KonaBess(m) => return self.update_konabess(m),
            Message::FileSelected(path) => {
                if let Some(p) = path {
                    self.remember_recent(self.picker_target.kind(), &p);
                    if self.picker_target == PickerTarget::RootFile {
                        self.root.file_path = Some(p);
                    }
                }
                self.picker_target = PickerTarget::None;
            }
            Message::FolderSelected(path) => {
                if let Some(p) = path {
                    self.remember_recent(self.picker_target.kind(), &p);
                    match self.picker_target {
                        PickerTarget::UnrootFolder => self.unroot.folder_path = Some(p),
                        PickerTarget::FlashFolder => self.set_flash_firmware_folder(p),
                        _ => {}
                    }
                }
                self.picker_target = PickerTarget::None;
            }
            Message::RecentFilePicked(target, path) => {
                // Stale entries self-heal on the next real pick.
                if !std::path::Path::new(&path).is_file() {
                    return Task::none();
                }
                self.remember_recent(target.kind(), &path);
                if target == PickerTarget::RootFile {
                    self.root.file_path = Some(path);
                }
            }
            Message::RecentFolderPicked(target, path) => {
                if !std::path::Path::new(&path).is_dir() {
                    return Task::none();
                }
                self.remember_recent(target.kind(), &path);
                match target {
                    PickerTarget::UnrootFolder => self.unroot.folder_path = Some(path),
                    PickerTarget::FlashFolder => self.set_flash_firmware_folder(path),
                    _ => {}
                }
            }
            Message::OperationDone => {
                self.flush_exec_done_log();
                self.end_op();
            }
            Message::OperationError(e) => {
                // Pipeline errors cannot name the operation and leave `{work}` in the
                // message; fill it here, the last point where the running operation is
                // still known (`fail_op` clears it).
                let e =
                    ltbox_core::i18n::format_template(&e, &[("work", self.busy_operation_label())]);
                let reboot_wait_failed = self.operation.view() == Some(View::Reboot);
                self.fail_op();
                if reboot_wait_failed {
                    self.reboot_wait_transition = false;
                    self.reboot_wait_dialog_open = false;
                }
                self.operation_error = Some(e.clone());
                self.error_msg = Some(e.clone());
                self.log_push(tr_args!("log_operation_error", error = e.to_string()));
            }
            Message::DismissError => self.error_msg = None,
            Message::DeviceChoice(message) => {
                // Choice input waits for a running poll (`defers_message`) and is
                // dropped while an operation runs, so the target never moves under
                // a worker.
                if !self.operation.is_running() && self.queries.poll_in_flight.is_none() {
                    let action = self.device_choice.handle(message);
                    if self.apply_target_action(action) {
                        // Read the new target now rather than on the next tick.
                        return Task::done(Message::PollDevice);
                    }
                }
            }
            Message::KillAdbServer => {
                if self.operation.is_running()
                    || self.installing_drivers
                    || self.adb_server_kill_in_flight
                {
                    return Task::none();
                }
                self.adb_server_kill_in_flight = true;
                return Task::perform(
                    async {
                        tokio::task::spawn_blocking(ltbox_device::adb::kill_adb_server)
                            .await
                            .unwrap_or_else(|e| {
                                Err(ltbox_device::adb::AdbError::Client(format!(
                                    "spawn_blocking join: {e}"
                                )))
                            })
                    },
                    |res| Message::AdbServerKillFinished(res.map_err(|e| e.to_string())),
                );
            }
            Message::AdbServerKillFinished(result) => {
                self.adb_server_kill_in_flight = false;
                if let Err(error) = result {
                    self.error_msg = Some(format!("Kill adb server: {error}"));
                }
                return self
                    .resume_after_device_poll()
                    .chain(Task::done(Message::PollDevice));
            }
            Message::StartOver => {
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
                match self.current_view {
                    View::Root => self.root.reset(),
                    View::Flash => self.flash.reset(),
                    View::SystemUpdate => self.sysupdate.reset(),
                    View::Unroot => self.unroot.reset(),
                    View::KonaBess => {
                        self.konabess.reset();
                        self.apply_remembered_loader_to_konabess();
                    }
                    View::Advanced => {
                        // Return to the Advanced grid, not step 0 of the open sub-flow.
                        self.advanced_wizard_open = AdvancedWizardOpen::None;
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
            }
            Message::DrainStdoutTap => {
                // Drain the typed live sink and the native stdout tap (third-party
                // output from qdl / magiskboot / pbr).
                self.drain_pending_log_streams();
                // Snapshot live firmware-write progress only while the
                // busy op is on the exact firmware-progress phase.
                self.refresh_flash_progress_snapshot();
                // A loader that finished its Sahara upload on the worker
                // thread is credited to the model this operation was armed
                // with, so the next run on that model can skip its loader step.
                self.drain_uploaded_loader();
                // Batched rebuild — at most one cosmic-text reshape per tick.
                if self.log_dirty {
                    self.rebuild_log_editor();
                }
            }
            Message::LogEditorAction(action) => {
                // Read-only: swallow `Edit(_)`, forward selection / scroll / caret
                // motion so drag-select and Ctrl+C work.
                use iced::widget::text_editor::Action;
                if !matches!(action, Action::Edit(_)) {
                    self.log_editor.perform(action);
                }
            }
            Message::ImageInfoLogEditorAction(action) => {
                use iced::widget::text_editor::Action;
                if !matches!(action, Action::Edit(_)) {
                    self.image_info_log_editor.perform(action);
                }
            }
            Message::RecentClear(paths) => {
                if self.recent_paths.remove(&paths) {
                    self.persist_settings();
                }
            }
            Message::ClearLog => {
                self.log_lines.clear();
                self.log_history = self.log_history.cleared();
                self.rebuild_log_editor();
            }
            Message::SaveLog => {
                let source = self.active_log_save_source();
                self.pending_log_save_source = source;
                let file_name = match source {
                    LogSaveSource::Main => "ltbox.log",
                    LogSaveSource::ImageInfo => "image_info.txt",
                };
                let dialog = pickers::build_file_dialog(
                    &pickers::FilePickSpec::single().with_filter("Log", &["log", "txt"]),
                    &self.recent_paths,
                )
                .set_file_name(file_name);
                return Task::perform(
                    async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) },
                    Message::SaveLogPath,
                );
            }
            Message::SaveLogPath(path) => {
                if let Some(path) = path {
                    let source = self.pending_log_save_source;
                    self.drain_pending_log_streams();
                    let joined = self.log_text_for_save(source);
                    let output = path.clone();
                    return task_heavy(
                        move || std::fs::write(output, joined).map_err(|e| e.to_string()),
                        move |result| Message::LogSaved(source, path, result),
                        Err,
                    );
                }
            }
            Message::LogSaved(source, path, result) => match result {
                Ok(()) => {
                    self.remember_recent(pickers::PickerKind::File, &path.to_string_lossy());
                    self.note_log_save_result(
                        source,
                        tr_args!("log_save_succeeded", path = path.display()),
                    );
                }
                Err(error) => {
                    self.error_msg = Some(tr_args!("err_log_save_failed", error = error.clone()));
                    self.note_log_save_result(source, tr_args!("log_save_failed", error = error));
                }
            },
            Message::PollSoftwareFix => return self.poll_software_fix(),
            Message::SoftwareFixPolled(result) => self.software_fix_polled(result),
            Message::ForceCloseSoftwareFix => return self.force_close_software_fix(),
            Message::ConfirmCloseSoftwareFix => return self.confirm_close_software_fix(),
            Message::CancelCloseSoftwareFix => self.software_fix.confirm_open = false,
            Message::SoftwareFixClosed(result) => return self.software_fix_closed(result),
            Message::PollDevice => {
                if !self.can_poll_device() {
                    return Task::none();
                }
                let poll_id = self.queries.start_poll();
                #[cfg(feature = "demo")]
                if let Some(result) = demo::poll_result(self) {
                    return Task::done(Message::DevicePollFinished(poll_id, Some(result)));
                }
                // The worker predicts the state from the same inputs the update
                // loop folds in afterwards; neither can change while it runs.
                let prev = self.device_choice.clone();
                let target = self.session_target();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            device_poll_gate::run_device_poll(
                                &prev,
                                target.as_ref(),
                                &mut device_poll_gate::UsbPoll,
                            )
                        })
                        .await
                        .ok()
                        .flatten()
                    },
                    move |result| Message::DevicePollFinished(poll_id, result),
                );
            }
            Message::DevicePollFinished(poll_id, result) => {
                return self.finish_device_poll(poll_id, result);
            }
            Message::DevicePolled(r) => {
                let previous_dual_usb_advisory_model =
                    self.dual_usb_advisory_model().map(str::to_owned);
                self.apply_device_snapshot(r);

                let dual_usb_advisory_model = self.dual_usb_advisory_model().map(str::to_owned);
                if !self.startup_disclaimer_open
                    && dual_usb_advisory_model != previous_dual_usb_advisory_model
                    && let Some(model) = dual_usb_advisory_model
                {
                    self.dual_usb_help_name = self.device.market_name.trim().to_owned();
                    self.dual_usb_help_model = model;
                    self.dual_usb_help_open = true;
                }
            }
            Message::DeviceInfoOpen => {
                self.queries.cancel_lookup(LookupKind::Info);
                let serial = self.device.serial.trim().to_string();
                if serial.is_empty() {
                    return Task::none();
                }
                if self.queries.info_cache.contains_key(&serial) {
                    self.device_info_popup = Some((serial, DeviceInfoState::Ready));
                    return Task::none();
                }
                self.device_info_popup = Some((serial.clone(), DeviceInfoState::Loading));
                let serial_for_task = serial.clone();
                let task = task_heavy(
                    move || {
                        let result = ltbox_core::lenovo_info::fetch_machine_info(&serial_for_task)
                            .map_err(|e| e.to_string());
                        (serial_for_task, result)
                    },
                    |(s, r)| Message::DeviceInfoFetched(s, r),
                    |e| (String::new(), Err(e)),
                );
                return self.queries.track_lookup(LookupKind::Info, task);
            }
            Message::DeviceInfoFetched(serial, result) => {
                if serial.is_empty() {
                    // Worker panic fallback (`task_heavy`): show it on the open popup.
                    if let Some((s, _)) = self.device_info_popup.clone() {
                        let msg = match result {
                            Err(e) => e,
                            Ok(_) => "task panicked".to_string(),
                        };
                        self.device_info_popup = Some((s, DeviceInfoState::Error(msg)));
                    }
                    return Task::none();
                }
                match result {
                    Ok(info) => {
                        // Cache only; region detection is the Flash wizard's Auto FAB, not a
                        // preselect from here.
                        self.queries.info_cache.insert(serial.clone(), info);
                        if matches!(&self.device_info_popup, Some((s, _)) if s == &serial) {
                            self.device_info_popup = Some((serial, DeviceInfoState::Ready));
                        }
                    }
                    Err(e) => {
                        if matches!(&self.device_info_popup, Some((s, _)) if s == &serial) {
                            self.device_info_popup = Some((serial, DeviceInfoState::Error(e)));
                        }
                    }
                }
            }
            Message::DeviceInfoRetry => {
                let Some((serial, _)) = self.device_info_popup.clone() else {
                    return Task::none();
                };
                self.device_info_popup = Some((serial.clone(), DeviceInfoState::Loading));
                let serial_for_task = serial;
                let task = task_heavy(
                    move || {
                        let result = ltbox_core::lenovo_info::fetch_machine_info(&serial_for_task)
                            .map_err(|e| e.to_string());
                        (serial_for_task, result)
                    },
                    |(s, r)| Message::DeviceInfoFetched(s, r),
                    |e| (String::new(), Err(e)),
                );
                return self.queries.track_lookup(LookupKind::Info, task);
            }
            Message::DeviceInfoClose => {
                self.queries.cancel_lookup(LookupKind::Info);
                self.device_info_popup = None;
            }
            Message::OtaOpen => {
                self.queries.cancel_lookup(LookupKind::Ota);
                let serial = self.device.serial.trim().to_string();
                // Use the untrimmed firmware id: Lenovo's `querynewfirmware` keys on the
                // full `ro.build.display.id` (model prefix included), so the trimmed
                // dashboard form never matches. Fall back to it only if the full id is empty.
                let firmware_id = if !self.device.firmware_full.is_empty() {
                    self.device.firmware_full.trim().to_string()
                } else {
                    self.device.firmware.trim().to_string()
                };
                if serial.is_empty() || firmware_id.is_empty() {
                    return Task::none();
                }
                // Cache hit: restore the prior result without a network query.
                let key = (serial.clone(), firmware_id.clone());
                if let Some(cached) = self.queries.ota_cache.get(&key).cloned() {
                    let new_state = match cached {
                        Some(update) => OtaPopupState::Ready(update),
                        None => OtaPopupState::NoUpdate,
                    };
                    self.seed_ota_changelog_editor(&new_state);
                    self.ota_popup = Some((serial, firmware_id, new_state));
                    return Task::none();
                }
                self.ota_popup =
                    Some((serial.clone(), firmware_id.clone(), OtaPopupState::Loading));
                let s = serial.clone();
                let f = firmware_id.clone();
                let task = task_heavy(
                    move || {
                        let result =
                            ltbox_core::lenovo_ota::fetch_ota(&s, &f).map_err(|e| e.to_string());
                        (s, f, result)
                    },
                    |(s, f, r)| Message::OtaFetched(s, f, r),
                    move |e| (serial, firmware_id, Err(e)),
                );
                return self.queries.track_lookup(LookupKind::Ota, task);
            }
            Message::OtaFetched(serial, firmware_id, result) => {
                // Drop results for a stale serial/firmware (popup closed or reopened
                // for another device).
                let still_relevant = matches!(
                    &self.ota_popup,
                    Some((s, f, _)) if s == &serial && f == &firmware_id
                );
                if !still_relevant {
                    return Task::none();
                }
                let new_state = match result {
                    Ok(Some(update)) => OtaPopupState::Ready(update),
                    Ok(None) => OtaPopupState::NoUpdate,
                    Err(e) => OtaPopupState::Error(e),
                };
                // Cache Ready/NoUpdate only; errors are not cached so a transient
                // network failure clears on the next open.
                let key = (serial.clone(), firmware_id.clone());
                match &new_state {
                    OtaPopupState::Ready(u) => {
                        self.queries.ota_cache.insert(key, Some(u.clone()));
                    }
                    OtaPopupState::NoUpdate => {
                        self.queries.ota_cache.insert(key, None);
                    }
                    _ => {}
                }
                self.seed_ota_changelog_editor(&new_state);
                self.ota_popup = Some((serial, firmware_id, new_state));
            }
            Message::OtaClose => {
                self.queries.cancel_lookup(LookupKind::Ota);
                self.ota_popup = None;
                self.ota_changelog_editor = iced::widget::text_editor::Content::with_text("");
            }
            Message::OtaChangelogAction(action) => {
                use iced::widget::text_editor::Action;
                if !matches!(action, Action::Edit(_)) {
                    self.ota_changelog_editor.perform(action);
                }
            }
            Message::OtaRetry => {
                let Some((serial, firmware_id, _)) = self.ota_popup.clone() else {
                    return Task::none();
                };
                self.ota_popup =
                    Some((serial.clone(), firmware_id.clone(), OtaPopupState::Loading));
                let s = serial.clone();
                let f = firmware_id.clone();
                let task = task_heavy(
                    move || {
                        let result =
                            ltbox_core::lenovo_ota::fetch_ota(&s, &f).map_err(|e| e.to_string());
                        (s, f, result)
                    },
                    |(s, f, r)| Message::OtaFetched(s, f, r),
                    move |e| (serial, firmware_id, Err(e)),
                );
                return self.queries.track_lookup(LookupKind::Ota, task);
            }
            Message::OpenUrl(url) => {
                // Hand the URL to the host's default browser, not an in-app webview.
                if let Err(e) = open::that_detached(url) {
                    tracing::warn!("failed to open URL {url}: {e}");
                }
            }
            Message::OtaOpenDownload(url) => {
                if let Err(e) = open::that_detached(&url) {
                    tracing::warn!("failed to open OTA download URL: {e}");
                }
            }
            Message::OpenExternalUrl(url) => {
                if let Err(e) = open::that_detached(&url) {
                    tracing::warn!("failed to open URL {url}: {e}");
                }
            }
            Message::QfilOpen => {
                self.queries.cancel_lookup(LookupKind::Qfil);
                let serial = self.device.serial.trim().to_string();
                if serial.is_empty() {
                    return Task::none();
                }
                // Cache hit → restore the prior result without re-querying.
                if let Some(cached) = self.queries.qfil_cache.get(&serial).cloned() {
                    self.qfil_popup = Some((serial, cached));
                    return Task::none();
                }
                self.qfil_popup = Some((serial.clone(), QfilPopupState::Loading));
                return self.spawn_qfil_fetch(serial);
            }
            Message::QfilFetched(serial, result) => {
                if serial.is_empty() {
                    // Worker panic fallback — surface on whichever popup is open.
                    if let Some((s, _)) = self.qfil_popup.clone() {
                        let msg = match result {
                            Err(e) => e,
                            Ok(_) => "task panicked".to_string(),
                        };
                        self.qfil_popup = Some((s, QfilPopupState::Error(msg)));
                    }
                    return Task::none();
                }
                let new_state = match result {
                    Ok(QfilOutcome::Global) => QfilPopupState::Global,
                    Ok(QfilOutcome::NoPackage) => QfilPopupState::NoPackage,
                    Ok(QfilOutcome::Package(p)) => QfilPopupState::Ready(p),
                    Err(e) => QfilPopupState::Error(e),
                };
                // Cache every non-error outcome so reopening never re-queries.
                if !matches!(new_state, QfilPopupState::Error(_)) {
                    self.queries
                        .qfil_cache
                        .insert(serial.clone(), new_state.clone());
                }
                if matches!(&self.qfil_popup, Some((s, _)) if s == &serial) {
                    self.qfil_popup = Some((serial, new_state));
                }
            }
            Message::QfilClose => {
                self.queries.cancel_lookup(LookupKind::Qfil);
                self.qfil_popup = None;
            }
            Message::QfilRetry => {
                let Some((serial, _)) = self.qfil_popup.clone() else {
                    return Task::none();
                };
                self.qfil_popup = Some((serial.clone(), QfilPopupState::Loading));
                return self.spawn_qfil_fetch(serial);
            }
            Message::CopyToClipboard(payload) => {
                let toast = self.t("toast_copied").to_string();
                return iced::clipboard::write::<Message>(payload)
                    .chain(Task::done(Message::ToastShow(toast)));
            }
            Message::ToastShow(msg) => {
                self.toast_msg = Some(msg);
                self.toast_generation = self.toast_generation.wrapping_add(1);
                let generation = self.toast_generation;
                return Task::perform(
                    async {
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    },
                    move |_| Message::ToastClear(generation),
                );
            }
            Message::ToastClear(generation) => {
                if generation == self.toast_generation {
                    self.toast_msg = None;
                }
            }
            Message::SidebarHoverEnter => {
                if self.window_size_class() == WindowSizeClass::Compact {
                    self.sidebar_expanded = true;
                }
            }
            Message::SidebarHoverExit => {
                self.sidebar_expanded = false;
            }
            Message::SidebarAnimTick => {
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
                self.sidebar_label_alpha =
                    (label_target + (offset + c * DT) * decay).clamp(0.0, 1.0);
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
            }
            Message::RollbackDetailOpen => {
                // Guarded so a stale click during a transport change can't
                // open a popup with nothing to show.
                if self.device.rollback_floors.is_some() {
                    self.rollback_popup_open = true;
                    self.rollback_value_format = RollbackValueFormat::default();
                }
            }
            Message::RollbackDetailClose => {
                self.rollback_popup_open = false;
            }
            Message::RollbackDetailCycleFormat => {
                self.rollback_value_format = self.rollback_value_format.next();
            }
            Message::DriverCheckDone(status) => {
                self.driver_status = Some(status);
            }
            Message::ConnectivityChecked(online) => {
                self.online = Some(online);
            }
            Message::StartupConnectivityProbed(report) => {
                // A dead link already implies GitHub is dead, so only the
                // more specific of the two lines is worth logging.
                if !report.internet {
                    self.log_push(ltbox_core::i18n::tr("live_startup_no_internet"));
                } else if !report.github {
                    self.log_push(ltbox_core::i18n::tr("live_startup_no_github"));
                }
            }
            Message::DriverUpdateCheckDone(update) => {
                // Respect a dismissal that may have landed between the
                // startup spawn and this result arriving.
                if !self.qcom_driver_update_dismissed {
                    self.driver_update = update;
                }
            }
            Message::DismissDriverUpdate => {
                self.qcom_driver_update_dismissed = true;
                self.driver_update = None;
                self.persist_settings();
            }
            Message::CloseDriverRestartRecommended => {
                self.driver_restart_recommended = false;
            }
            Message::DismissDualUsbAdvisory(model) => {
                if !self
                    .dual_usb_advisory_dismissed
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(&model))
                {
                    self.dual_usb_advisory_dismissed.push(model);
                    self.persist_settings();
                }
                self.dual_usb_help_open = false;
            }
            Message::CloseDualUsbAdvisory(model) => {
                if !self
                    .dual_usb_advisory_closed
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(&model))
                {
                    self.dual_usb_advisory_closed.push(model);
                }
                self.dual_usb_help_open = false;
            }
            Message::UpdateCheckDone(result) => {
                // `None` = no banner: already on the latest stable, only prereleases
                // exist, or the probe failed.
                self.update_available = result;
            }
            Message::OpenUpdate => {
                // A queued sidebar click must not reset Updating/Restarting to Ready.
                if self.operation.direct_update.is_active() {
                    return Task::none();
                }
                let source = ltbox_core::install_source::install_source();
                match source {
                    ltbox_core::install_source::InstallSource::Direct => {
                        self.operation.direct_update = DirectUpdateState::Ready;
                        self.update_dialog_source = Some(source);
                    }
                    _ => {
                        self.update_dialog_source = Some(source);
                    }
                }
            }
            Message::UpdateDialogClose => {
                if !self.operation.direct_update.is_active() {
                    self.update_dialog_source = None;
                }
            }
            Message::InstallSelfUpdate => {
                if !self.can_install_self_update() {
                    return Task::none();
                }
                let Some(release) = self.update_available.as_ref() else {
                    return Task::none();
                };
                let tag = release.tag.clone();
                self.operation.start(None, OperationKind::SelfUpdate, None);
                self.operation.direct_update = DirectUpdateState::Updating;
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            self_update::install_release_and_restart(tag)
                        })
                        .await
                        .unwrap_or_else(|_| {
                            Err(SelfUpdateFailure {
                                kind: SelfUpdateFailureKind::Swap,
                                detail: ltbox_core::i18n::tr("err_task_panicked"),
                            })
                        })
                    },
                    Message::SelfUpdateFinished,
                );
            }
            Message::SelfUpdateFinished(result) => {
                if self.operation.direct_update != DirectUpdateState::Updating {
                    return Task::none();
                }
                match result {
                    Ok(()) => {
                        self.operation.direct_update = DirectUpdateState::Restarting;
                        let id = self.operation.id();
                        return Task::perform(
                            async {
                                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                            },
                            move |_| match id {
                                Some(id) => {
                                    Message::OperationEvent(id, Box::new(Message::ExitAfterUpdate))
                                }
                                None => Message::ExitAfterUpdate,
                            },
                        );
                    }
                    Err(error) => {
                        self.operation.finish(false);
                        self.operation.direct_update = DirectUpdateState::Failed(error);
                    }
                }
            }
            Message::ExitAfterUpdate => {
                if self.operation.direct_update != DirectUpdateState::Restarting {
                    return Task::none();
                }
                if !self.can_exit_after_self_update() {
                    // Defensive: keep processing completion messages until the
                    // existing operation has released the device/resources.
                    let id = self.operation.id();
                    return Task::perform(
                        async {
                            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                        },
                        move |_| match id {
                            Some(id) => {
                                Message::OperationEvent(id, Box::new(Message::ExitAfterUpdate))
                            }
                            None => Message::ExitAfterUpdate,
                        },
                    );
                }
                return iced::exit();
            }
            Message::OpenUpdateReleasePage => self.open_available_release_page(),
            Message::InstallDrivers => {
                if self.installing_drivers {
                    return Task::none();
                }
                self.installing_drivers = true;
                self.log_push(format!("[Driver] {}", self.t("live_driver_starting")));
                return Task::perform(
                    async {
                        tokio::task::spawn_blocking(|| {
                            let mut log = Vec::new();
                            match ltbox_device::driver::download_and_install(&mut log) {
                                Ok(()) => Ok(log),
                                Err(e) => {
                                    live_tr!(
                                        log,
                                        "Driver",
                                        "live_driver_failed",
                                        error = e.to_string()
                                    );
                                    Err(format!("{e}"))
                                }
                            }
                        })
                        .await
                        .unwrap_or_else(|_| Err(ltbox_core::i18n::tr("err_task_panicked")))
                    },
                    Message::InstallDriversDone,
                );
            }
            Message::FlashParts(m) => return self.update_flash_parts(m),
            Message::DumpParts(m) => return self.update_dump_parts(m),
            Message::DumpPhys(m) => return self.update_dump_phys(m),
            Message::FlashPhys(m) => return self.update_flash_phys(m),
            // Simple Firmware Flash: stock-equivalent, no checks.
            Message::SimpleFlash(m) => return self.update_simple_flash(m),
            Message::Reboot(m) => {
                match &m {
                    RebootMsg::RebootTo(target) => {
                        let conn = self.device.connection;
                        let wait_for_edl = *target == RebootTarget::Edl
                            && matches!(
                                conn,
                                ConnectionStatus::Adb
                                    | ConnectionStatus::AdbRecovery
                                    | ConnectionStatus::Fastboot
                            )
                            && target.available_from(conn)
                            && !target.is_current_from(conn, self.device.fastboot_userspace);
                        self.reboot_wait_transition = wait_for_edl;
                        self.reboot_wait_dialog_open = wait_for_edl;
                    }
                    RebootMsg::RebootEdlWithLoader(..) | RebootMsg::RebootDone => {
                        self.reboot_wait_transition = false;
                        self.reboot_wait_dialog_open = false;
                    }
                    _ => {}
                }
                return self.update_reboot(m);
            }
            Message::InstallDriversDone(result) => {
                self.installing_drivers = false;
                // Drain pending sink/tap lines so the worker's `live_driver_install_finished`
                // line lands before the banner re-check; the worker already logged its
                // completion line, so push no second one.
                let _ = self.drain_pending_log_streams();
                match result {
                    Ok(_log) => {
                        // The driver is now at the latest release: drop any update banner. The
                        // presence re-check below clears the missing-driver banner.
                        self.driver_update = None;
                        self.driver_restart_recommended = true;
                        return Task::perform(
                            async {
                                tokio::task::spawn_blocking(
                                    ltbox_device::driver::check_required_drivers,
                                )
                                .await
                                .unwrap_or(ltbox_device::driver::DriverStatus::NotWindows)
                            },
                            Message::DriverCheckDone,
                        );
                    }
                    Err(e) => {
                        self.log_lines
                            .push(tr_args!("driver_install_failed", e = e));
                        self.error_msg = Some(tr_args!("driver_install_failed", e = e));
                    }
                }
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod feedback_tests {
    use super::*;

    #[test]
    fn advanced_country_popup_precedes_loader_and_confirmation() {
        let mut app = App::default();
        let _ = app.update(Message::Adv(AdvMsg::AdvWizOpen(AdvAction::PatchDevinfo)));
        assert!(app.country_popup_open && app.adv_needs_country);
        let _ = app.update(Message::CountryPopupConfirm);
        assert!(app.country_popup_open);
        let _ = app.update(Message::SelectCountry("KR".into()));
        let _ = app.update(Message::CountryPopupConfirm);
        assert!(!app.country_popup_open && !app.adv_needs_country);
        assert_eq!(app.adv_wizard.steps()[0].label_key(), "edl_loader_label");
        assert!(!app.adv_wizard.can_next());
        app.adv_wizard.file_path = Some("loader.elf".into());
        let _ = app.update(Message::Adv(AdvMsg::AdvWizNext));
        assert!(app.adv_wizard.is_confirm_step());
        let _ = app.update(Message::Adv(AdvMsg::AdvWizOpen(AdvAction::PatchDevinfo)));
        let _ = app.update(Message::DismissCountryPopup);
        assert!(app.adv_wizard.action.is_none());
    }

    #[test]
    fn help_remains_open_until_explicitly_closed() {
        let mut app = App::default();
        let _ = app.update(Message::HelpShow("title".into(), "explanation".into()));
        let _ = app.update(Message::ToastClear(0));
        assert_eq!(
            app.help_dialog.as_ref().map(|(_, body)| body.as_str()),
            Some("explanation")
        );
        let _ = app.update(Message::HelpClose);
        assert!(app.help_dialog.is_none());
    }

    #[test]
    fn expired_toast_cannot_clear_its_replacement() {
        let mut app = App::default();
        let _ = app.update(Message::ToastShow("first".into()));
        let first = app.toast_generation;
        let _ = app.update(Message::ToastShow("second".into()));
        let _ = app.update(Message::ToastClear(first));
        assert_eq!(app.toast_msg.as_deref(), Some("second"));
        let _ = app.update(Message::ToastClear(app.toast_generation));
        assert!(app.toast_msg.is_none());
    }
}
