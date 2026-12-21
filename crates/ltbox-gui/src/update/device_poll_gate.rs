//! Serialize background USB polling only with actions that can acquire the
//! same device. Navigation, selection, and ordinary wizard transitions stay
//! synchronous so a periodic poll never makes the GUI feel unresponsive.
use crate::device_choice::{
    MultiDeviceState, PollProbe, inventory_from_candidates, poll_probe, target_in_edl,
};
use crate::*;
use iced::Task;
use ltbox_device::selection::{TargetIdentity, UsbCandidate, UsbSelectionError};

/// The USB calls one device poll makes, so tests can show which states open
/// nothing.
pub(super) trait PollUsb {
    /// Enumeration only; claims nothing.
    fn list_candidates(&mut self) -> Result<Vec<UsbCandidate>, UsbSelectionError>;
    /// Enumeration only; never binds an EDL device.
    fn target_visible(&mut self) -> Result<bool, UsbSelectionError>;
    /// Opens transports: ADB, then Fastboot, then EDL when `probe_edl`.
    fn probe_transports(&mut self, result: &mut DevicePollResult, probe_edl: bool);
}

/// The real USB stack.
pub(super) struct UsbPoll;

impl PollUsb for UsbPoll {
    fn list_candidates(&mut self) -> Result<Vec<UsbCandidate>, UsbSelectionError> {
        ltbox_device::selection::list_candidates()
    }

    fn target_visible(&mut self) -> Result<bool, UsbSelectionError> {
        ltbox_device::selection::target_visible()
    }

    fn probe_transports(&mut self, result: &mut DevicePollResult, probe_edl: bool) {
        super::probe_transports(result, probe_edl);
    }
}

/// One device poll on the worker thread. `prev` and `target` are the update
/// loop's state when the poll started; the update loop folds the inventory in
/// with the same inputs, so the state predicted here is the one it computes.
///
/// Transports open only for the single device (no target, as before) or the
/// chosen one. In `NeedsChoice`, `MultipleEdl` and `Unselectable` nothing opens.
/// `None` keeps the last snapshot: enumeration failed while a choice matters.
pub(super) fn run_device_poll(
    prev: &device_choice::DeviceChoiceState,
    target: Option<&TargetIdentity>,
    usb: &mut impl PollUsb,
) -> Option<DevicePollResult> {
    let mut result = DevicePollResult::default();
    match usb.list_candidates() {
        Ok(candidates) => result.inventory = inventory_from_candidates(&candidates),
        Err(error) => {
            tracing::debug!("USB enumeration failed: {error}");
            // Without a device list nothing can be told apart. A session that
            // has only seen one device probes as before; any other keeps its state.
            if target.is_some() || prev.state != MultiDeviceState::Single {
                return None;
            }
            usb.probe_transports(&mut result, true);
            return Some(result);
        }
    }
    match poll_probe(prev, &result.inventory, target.is_some()) {
        PollProbe::Nothing => {}
        PollProbe::Untargeted => usb.probe_transports(&mut result, true),
        PollProbe::Target => {
            let Some(target) = target else {
                return Some(result);
            };
            match usb.target_visible() {
                // Never `edl::check_device()` here: with a target it resolves and
                // can bind. EDL presence comes from the inventory instead.
                Ok(true) if target_in_edl(target, &result.inventory) => {
                    result.status = ConnectionStatus::Edl;
                }
                Ok(true) => usb.probe_transports(&mut result, false),
                Ok(false) => {}
                // A refused proof (`UnprovenSuccessor`, `AmbiguousTarget`) or a
                // failed enumeration: the target is not visible, never present.
                Err(error) => tracing::debug!("chosen device treated as not visible: {error}"),
            }
        }
    }
    Some(result)
}

enum PollPolicy<'a> {
    Immediate,
    Defer,
    FolderChosen(Option<&'a str>),
    FlashNext,
    RootNext,
    UnrootNext,
    SysNext,
    FlashPartsNext,
    FlashPartsBack,
    FlashPartsClose,
    DumpPartsNext,
    DumpPartsBack,
    FlashPhysNext,
    SimpleFlashNext,
    KonaBessNext,
    KonaBessBack,
    AdvWizNext,
}

impl Message {
    fn device_poll_policy(&self) -> PollPolicy<'_> {
        match self {
            Self::ForceCloseSoftwareFix
            | Self::ConfirmCloseSoftwareFix
            | Self::KillAdbServer
            | Self::InstallDrivers
            | Self::InstallSelfUpdate => PollPolicy::Defer,
            Self::PickerReply(_, reply) => reply.device_poll_policy(),
            Self::DeviceLookupEvent(..)
            | Self::OperationEvent(..)
            | Self::Noop
            | Self::FocusMove(..)
            | Self::RebootWaitDismiss
            | Self::StartupDisclaimerToggled(..)
            | Self::StartupDisclaimerConfirm
            | Self::StartupDisclaimerExit
            | Self::AboutLicensesOpen
            | Self::AboutLicensesClose
            | Self::HelpShow(..)
            | Self::HelpClose
            | Self::Navigate(..)
            | Self::ResumeBusyOperation
            | Self::OpenExternalUrl(..)
            | Self::SetTheme(..)
            | Self::ToggleLogPopup(..)
            | Self::CountrySearchInput(..)
            | Self::SelectCountry(..)
            | Self::CountryPopupConfirm
            | Self::SkipCountryPatch
            | Self::DismissCountryPopup
            | Self::SelectRegionTarget(..)
            | Self::ConfirmRegionTarget
            | Self::DismissRegionTargetPopup
            | Self::FileSelected(..)
            | Self::FolderSelected(..)
            | Self::RecentFilePicked(..)
            | Self::RecentFolderPicked(..)
            | Self::OperationError(..)
            | Self::OperationDone
            | Self::DismissError
            | Self::StartOver
            | Self::PollSoftwareFix
            | Self::SoftwareFixPolled(..)
            | Self::CancelCloseSoftwareFix
            | Self::SoftwareFixClosed(..)
            | Self::PollDevice
            | Self::DevicePolled(..)
            | Self::DevicePollFinished(..)
            | Self::AdbServerKillFinished(..)
            | Self::DeviceInfoOpen
            | Self::DeviceInfoFetched(..)
            | Self::DeviceInfoClose
            | Self::DeviceInfoRetry
            | Self::OtaOpen
            | Self::OtaFetched(..)
            | Self::OtaClose
            | Self::OtaRetry
            | Self::OtaOpenDownload(..)
            | Self::OtaChangelogAction(..)
            | Self::QfilOpen
            | Self::QfilFetched(..)
            | Self::QfilClose
            | Self::QfilRetry
            | Self::CopyToClipboard(..)
            | Self::ToastShow(..)
            | Self::ToastClear(..)
            | Self::SidebarHoverEnter
            | Self::SidebarHoverExit
            | Self::RefreshSystemTheme
            | Self::SidebarAnimTick
            | Self::RollbackDetailOpen
            | Self::RollbackDetailClose
            | Self::RollbackDetailCycleFormat
            | Self::DriverCheckDone(..)
            | Self::InstallDriversDone(..)
            | Self::UpdateCheckDone(..)
            | Self::OpenUpdate
            | Self::UpdateDialogClose
            | Self::SelfUpdateFinished(..)
            | Self::ExitAfterUpdate
            | Self::OpenUpdateReleasePage
            | Self::ConnectivityChecked(..)
            | Self::StartupConnectivityProbed(..)
            | Self::DriverUpdateCheckDone(..)
            | Self::DismissDriverUpdate
            | Self::CloseDriverRestartRecommended
            | Self::DismissDualUsbAdvisory(..)
            | Self::CloseDualUsbAdvisory(..)
            | Self::DrainStdoutTap
            | Self::LogEditorAction(..)
            | Self::ImageInfoLogEditorAction(..)
            | Self::ClearLog
            | Self::RecentClear(..)
            | Self::SaveLog
            | Self::SaveLogPath(..)
            | Self::LogSaved(..)
            | Self::WindowResized(..)
            | Self::WindowMaximized(..)
            | Self::WindowGeometryMeasured(..)
            | Self::PersistWindowSize => PollPolicy::Immediate,
            Self::Window(
                WindowMsg::WindowIdReceived(..)
                | WindowMsg::WindowDrag
                | WindowMsg::WindowMinimize
                | WindowMsg::WindowToggleMaximize
                | WindowMsg::WindowClose
                | WindowMsg::WindowResize(..),
            ) => PollPolicy::Immediate,
            Self::Flash(FlashMsg::FlashNext) => PollPolicy::FlashNext,
            Self::Flash(FlashMsg::FlashExecStart) => PollPolicy::Defer,
            Self::Flash(
                FlashMsg::FlashRegion(..)
                | FlashMsg::FlashRegionAuto
                | FlashMsg::FlashAutoRegionFetched(..)
                | FlashMsg::FlashSerialPromptInput(..)
                | FlashMsg::FlashSerialPromptSubmit
                | FlashMsg::FlashSerialPromptSkip
                | FlashMsg::FlashTarget(..)
                | FlashMsg::FlashDataMode(..)
                | FlashMsg::FlashBack
                | FlashMsg::FlashSelectFolder
                | FlashMsg::FlashClearFolder
                | FlashMsg::FlashFirmwareIdentityInspected(..)
                | FlashMsg::FlashFirmwareIdentityDialogAction
                | FlashMsg::FlashSelectBootloader
                | FlashMsg::FlashBootloaderChosen(..)
                | FlashMsg::FlashBootloaderAnalysed(..)
                | FlashMsg::FlashClearBootloader
                | FlashMsg::FlashConfirmOpen(..)
                | FlashMsg::FlashConfirmClose
                | FlashMsg::FlashConfirmSetRegion(..)
                | FlashMsg::FlashConfirmSetTarget(..)
                | FlashMsg::FlashConfirmSetData(..)
                | FlashMsg::FlashConfirmSetRegionEdit(..)
                | FlashMsg::FlashConfirmSetRollback(..)
                | FlashMsg::FlashManualRollbackInput(..)
                | FlashMsg::FlashManualRollbackCycleFormat
                | FlashMsg::FlashManualRollbackCancel
                | FlashMsg::FlashManualRollbackConfirm
                | FlashMsg::FlashExecDone,
            ) => PollPolicy::Immediate,
            Self::Root(RootMsg::RootNext) => PollPolicy::RootNext,
            Self::Root(RootMsg::RootExecStart) => PollPolicy::Defer,
            Self::Root(
                RootMsg::RootFamily(..)
                | RootMsg::RootProvider(..)
                | RootMsg::RootMode(..)
                | RootMsg::RootSkrootFlavor(..)
                | RootMsg::RootVersion(..)
                | RootMsg::RootReleasesLoaded(..)
                | RootMsg::RootReleaseSelect(..)
                | RootMsg::RootReleaseConfirm
                | RootMsg::RootReleaseCancel
                | RootMsg::RootNightlySource(..)
                | RootMsg::RootSelectFile
                | RootMsg::RootSelectKsuPayload(..)
                | RootMsg::RootKsuPayloadSelected(..)
                | RootMsg::RootSelectFolder
                | RootMsg::RootLoaderChosen(..)
                | RootMsg::RootBack
                | RootMsg::RootSelectKpm
                | RootMsg::RootKpmSelected(..)
                | RootMsg::RootKpmRemove(..)
                | RootMsg::RootRunIdInput(..)
                | RootMsg::RootRunIdConfirm
                | RootMsg::RootRunIdCancel
                | RootMsg::RootKernelVersionInput(..)
                | RootMsg::RootKernelVersionConfirm
                | RootMsg::RootKernelVersionCancel
                | RootMsg::RootKernelVersionProbeDone(..)
                | RootMsg::RootExecDone(..)
                | RootMsg::CopySkrootKey,
            ) => PollPolicy::Immediate,
            Self::Unroot(UnrootMsg::UnrootNext) => PollPolicy::UnrootNext,
            Self::Unroot(UnrootMsg::UnrootExecStart) => PollPolicy::Defer,
            Self::Unroot(
                UnrootMsg::SetUnrootType(..)
                | UnrootMsg::UnrootSelectFolder
                | UnrootMsg::UnrootBackupPicked(..)
                | UnrootMsg::UnrootBackupManifestOpen(..)
                | UnrootMsg::UnrootBackupManifestClose
                | UnrootMsg::BackupsLoaded(..)
                | UnrootMsg::ManifestLoaded(..)
                | UnrootMsg::UnrootSelectLoader
                | UnrootMsg::UnrootLoaderChosen(..)
                | UnrootMsg::UnrootBack,
            ) => PollPolicy::Immediate,
            Self::Sys(SysMsg::SysNext) => PollPolicy::SysNext,
            Self::Sys(SysMsg::SysExecStart) => PollPolicy::Defer,
            Self::Sys(
                SysMsg::SysAction(..)
                | SysMsg::SysBack
                | SysMsg::SysRescueSelectFolder
                | SysMsg::SysRescueFolderChosen(..)
                | SysMsg::SysRescueRegion(..)
                | SysMsg::SysRescueRegionConfirm
                | SysMsg::SysRescueRegionPopupDismiss,
            ) => PollPolicy::Immediate,
            Self::Adv(AdvMsg::AdvWizNext) => PollPolicy::AdvWizNext,
            Self::Adv(AdvMsg::AdvDetectArbExecStart) => PollPolicy::Defer,
            Self::Adv(
                AdvMsg::AdvConfirm(..)
                | AdvMsg::AdvExec(..)
                | AdvMsg::AdvFileSelected(..)
                | AdvMsg::AdvWizOpen(..)
                | AdvMsg::AdvWizBack
                | AdvMsg::AdvWizBrowse
                | AdvMsg::AdvWizBrowseDone(..)
                | AdvMsg::AdvWizBrowseManyDone(..)
                | AdvMsg::AdvImageInfoExecStart
                | AdvMsg::AdvImageInfoExecDone(..)
                | AdvMsg::AdvAblAnalysisExecStart
                | AdvMsg::AdvAblAnalysisExecDone(..)
                | AdvMsg::AdvAblExportCsv
                | AdvMsg::AdvAblCsvPath(..)
                | AdvMsg::AdvAblCsvSaved(..)
                | AdvMsg::AdvDetectArbExecDone(..)
                | AdvMsg::AdvWizOpenRegionTarget
                | AdvMsg::AdvWizOpenOutputFolder,
            ) => PollPolicy::Immediate,
            Self::KonaBess(KonaBessMsg::KonaBessNext) => PollPolicy::KonaBessNext,
            Self::KonaBess(KonaBessMsg::KonaBessBack) => PollPolicy::KonaBessBack,
            Self::KonaBess(
                KonaBessMsg::KonaBessSelectLoader
                | KonaBessMsg::KonaBessLoaderChosen(..)
                | KonaBessMsg::KonaBessSelectImport
                | KonaBessMsg::KonaBessImportChosen(..)
                | KonaBessMsg::KonaBessOpenTarget
                | KonaBessMsg::KonaBessRevertEdits
                | KonaBessMsg::KonaBessCellChanged(..)
                | KonaBessMsg::KonaBessAddLevel(..)
                | KonaBessMsg::KonaBessRemoveLevel(..)
                | KonaBessMsg::KonaBessToggleWarnings
                | KonaBessMsg::KonaBessToggleRowDetails(..)
                | KonaBessMsg::KonaBessInspectionReady(..)
                | KonaBessMsg::KonaBessInspectionFailed(..)
                | KonaBessMsg::KonaBessTargetSelected(..)
                | KonaBessMsg::KonaBessTargetConfirm
                | KonaBessMsg::KonaBessTargetDismiss
                | KonaBessMsg::KonaBessCancelDone
                | KonaBessMsg::KonaBessFlashDone,
            ) => PollPolicy::Immediate,
            Self::FlashParts(FlashPartsMsg::FlashPartsNext) => PollPolicy::FlashPartsNext,
            Self::FlashParts(FlashPartsMsg::FlashPartsBack) => PollPolicy::FlashPartsBack,
            Self::FlashParts(FlashPartsMsg::FlashPartsClose) => PollPolicy::FlashPartsClose,
            Self::FlashParts(
                FlashPartsMsg::FlashPartsScanStart | FlashPartsMsg::FlashPartsExecStart,
            ) => PollPolicy::Defer,
            Self::FlashParts(
                FlashPartsMsg::FlashPartsSelectLoader
                | FlashPartsMsg::FlashPartsLoaderChosen(..)
                | FlashPartsMsg::FlashPartsToggleRow(..)
                | FlashPartsMsg::FlashPartsPickRowFile(..)
                | FlashPartsMsg::FlashPartsRowFileChosen(..)
                | FlashPartsMsg::FlashPartsClearRowFile(..)
                | FlashPartsMsg::FlashPartsScanDone(..)
                | FlashPartsMsg::FlashPartsSortBy(..)
                | FlashPartsMsg::FlashPartsSearchInput(..)
                | FlashPartsMsg::FlashPartsSelectedOnlyToggled(..)
                | FlashPartsMsg::FlashPartsEraseAckToggled(..),
            ) => PollPolicy::Immediate,
            Self::DumpParts(DumpPartsMsg::DumpPartsNext) => PollPolicy::DumpPartsNext,
            Self::DumpParts(DumpPartsMsg::DumpPartsBack) => PollPolicy::DumpPartsBack,
            Self::DumpParts(DumpPartsMsg::DumpPartsScanStart) => PollPolicy::Defer,
            Self::DumpParts(DumpPartsMsg::DumpPartsFolderChosen(_, folder)) => {
                PollPolicy::FolderChosen(folder.as_deref())
            }
            Self::DumpParts(
                DumpPartsMsg::DumpPartsSelectLoader
                | DumpPartsMsg::DumpPartsLoaderChosen(..)
                | DumpPartsMsg::DumpPartsToggleRow(..)
                | DumpPartsMsg::DumpPartsClose
                | DumpPartsMsg::DumpPartsScanDone(..)
                | DumpPartsMsg::DumpPartsSelectFolder
                | DumpPartsMsg::DumpPartsSortBy(..)
                | DumpPartsMsg::DumpPartsToggleAll
                | DumpPartsMsg::DumpPartsSearchInput(..),
            ) => PollPolicy::Immediate,
            Self::DumpPhys(DumpPhysMsg::DumpPhysFolderChosen(_, folder)) => {
                PollPolicy::FolderChosen(folder.as_deref())
            }
            Self::DumpPhys(
                DumpPhysMsg::DumpPhysSelectLoader
                | DumpPhysMsg::DumpPhysLoaderChosen(..)
                | DumpPhysMsg::DumpPhysToggleRow(..)
                | DumpPhysMsg::DumpPhysNext
                | DumpPhysMsg::DumpPhysBack
                | DumpPhysMsg::DumpPhysClose
                | DumpPhysMsg::DumpPhysSelectFolder,
            ) => PollPolicy::Immediate,
            Self::FlashPhys(FlashPhysMsg::FlashPhysNext) => PollPolicy::FlashPhysNext,
            Self::FlashPhys(FlashPhysMsg::FlashPhysExecStart) => PollPolicy::Defer,
            Self::FlashPhys(
                FlashPhysMsg::FlashPhysSelectLoader
                | FlashPhysMsg::FlashPhysLoaderChosen(..)
                | FlashPhysMsg::FlashPhysToggleRow(..)
                | FlashPhysMsg::FlashPhysPickRowFile(..)
                | FlashPhysMsg::FlashPhysRowFileChosen(..)
                | FlashPhysMsg::FlashPhysBack
                | FlashPhysMsg::FlashPhysClose,
            ) => PollPolicy::Immediate,
            Self::SimpleFlash(SimpleFlashMsg::SimpleFlashNext) => PollPolicy::SimpleFlashNext,
            Self::SimpleFlash(SimpleFlashMsg::SimpleFlashExecStart) => PollPolicy::Defer,
            Self::SimpleFlash(
                SimpleFlashMsg::SimpleFlashBack
                | SimpleFlashMsg::SimpleFlashClose
                | SimpleFlashMsg::SimpleFlashSelectFolder
                | SimpleFlashMsg::SimpleFlashFolderChosen(..),
            ) => PollPolicy::Immediate,
            Self::DeviceChoice(
                DeviceChoiceMsg::Open
                | DeviceChoiceMsg::Pick(..)
                | DeviceChoiceMsg::Confirm
                | DeviceChoiceMsg::Cancel,
            ) => PollPolicy::Defer,
            Self::Reboot(
                RebootMsg::RebootConfirm
                | RebootMsg::RebootTo(..)
                | RebootMsg::RebootEdlWithLoader(..),
            ) => PollPolicy::Defer,
            Self::Reboot(
                RebootMsg::RebootRequest(..) | RebootMsg::RebootDismiss | RebootMsg::RebootDone,
            ) => PollPolicy::Immediate,
            Self::Settings(SettingsMsg::SetQcomDriverMode(..)) => PollPolicy::Defer,
            Self::Settings(
                SettingsMsg::SetLanguage(..)
                | SettingsMsg::SetThemeSeed(..)
                | SettingsMsg::SetUseSystemFont(..)
                | SettingsMsg::RequestQcomDriverMode(..)
                | SettingsMsg::CancelQcomDriverMode
                | SettingsMsg::SetRememberEdlLoader(..)
                | SettingsMsg::SetSkipModelCheck(..)
                | SettingsMsg::SetGithubRelay(..)
                | SettingsMsg::OpenBackupFolder
                | SettingsMsg::CleanupTempFiles
                | SettingsMsg::CleanupDone
                | SettingsMsg::TempScanDone(..),
            ) => PollPolicy::Immediate,
        }
    }
}

pub(super) fn defers_message(app: &App, message: &Message) -> bool {
    match message.device_poll_policy() {
        PollPolicy::Immediate => false,
        PollPolicy::Defer => true,
        PollPolicy::FolderChosen(folder) => folder.is_some(),
        PollPolicy::FlashNext => app.flash.step() == FlashStep::Confirm,
        PollPolicy::RootNext => app.root.step == RootStep::Confirm,
        PollPolicy::UnrootNext => app.unroot.step == UnrootStep::Confirm,
        PollPolicy::SysNext => app.sysupdate.step() == SysUpdateStep::Confirm,
        PollPolicy::FlashPartsNext => app.flash_parts.step != FlashPartsStep::Select,
        PollPolicy::FlashPartsBack => app.flash_parts.step == FlashPartsStep::Select,
        PollPolicy::FlashPartsClose => {
            matches!(
                app.flash_parts.step,
                FlashPartsStep::Select | FlashPartsStep::Confirm
            )
        }
        PollPolicy::DumpPartsNext => app.dump_parts.step == DumpPartsStep::Loader,
        PollPolicy::DumpPartsBack => app.dump_parts.step == DumpPartsStep::Select,
        PollPolicy::FlashPhysNext => app.flash_phys.step == FlashPhysStep::Confirm,
        PollPolicy::SimpleFlashNext => app.simple_flash.is_on_confirm_step(),
        PollPolicy::KonaBessNext => app.konabess.step != KonaBessStep::Table,
        PollPolicy::KonaBessBack => {
            app.konabess.step == KonaBessStep::Table && app.konabess.prepared.is_some()
        }
        PollPolicy::AdvWizNext => {
            matches!(app.adv_wizard.action, Some(AdvAction::DetectArb))
                || (matches!(
                    app.adv_wizard.action,
                    Some(AdvAction::PatchDevinfo | AdvAction::RpmbRegion)
                ) && app.adv_wizard.is_confirm_step())
        }
    }
}

impl App {
    pub(super) fn can_poll_device(&self) -> bool {
        self.queries.poll_deferred.is_empty() && self.device_free_for_poll()
    }

    /// No poll, operation or host job owns the device. Queued input does not
    /// count: a poll result is still applied before that input is replayed.
    fn device_free_for_poll(&self) -> bool {
        self.queries.poll_in_flight.is_none()
            && !self.operation.is_running()
            && !self.installing_drivers
            && !self.adb_server_kill_in_flight
            && !self.software_fix.closing
            && !self.operation.direct_update.is_active()
            && self.konabess.prepared.is_none()
    }

    pub(super) fn finish_device_poll(
        &mut self,
        id: u64,
        result: Option<DevicePollResult>,
    ) -> Task<Message> {
        // A duplicate or older completion must not release the current lease.
        if !self.queries.finish_poll(id) {
            return Task::none();
        }
        // Apply before the queue is replayed: a different device identified by
        // this poll drops the device work queued for the previous one.
        let apply = self.device_free_for_poll();
        // The snapshot merges partial polls and keeps the last serial, so the
        // result itself must name the device queued input was meant for.
        if let (Some(identity), Some(result)) = (&self.queries.poll_deferred_identity, &result)
            && !identity.matches_poll(result)
        {
            self.drop_queued_device_work();
        }
        let task = if apply && let Some(result) = result {
            self.update(Message::DevicePolled(result))
        } else {
            // Without an applied result nothing shows the device queued work
            // was meant for is still the one attached.
            self.drop_queued_device_work();
            Task::none()
        };
        // The blocking worker has returned and dropped its USB handles before
        // workflow input is replayed.
        task.chain(self.resume_after_device_poll())
    }

    /// A host job (ADB server kill, Software Fix close) ended. No poll has
    /// shown the device since, so queued device work goes; host-only input
    /// and device choices replay.
    pub(crate) fn resume_after_host_job(&mut self) -> Task<Message> {
        self.drop_queued_device_work();
        self.resume_after_device_poll()
    }

    pub(crate) fn resume_after_device_poll(&mut self) -> Task<Message> {
        if self.queries.poll_in_flight.is_some()
            || self.adb_server_kill_in_flight
            || self.software_fix.closing
        {
            return Task::none();
        }
        // Replay only on the device the input was queued for: same connection
        // mode and serial. EDL reports no serial, so two EDL devices of one
        // model remain indistinguishable here.
        if let Some(identity) = self.queries.poll_deferred_identity.take()
            && identity != self.device.identity()
        {
            self.drop_queued_device_work();
        }
        let mut tasks = Vec::new();
        while self.queries.poll_in_flight.is_none()
            && !self.adb_server_kill_in_flight
            && !self.software_fix.closing
        {
            let Some(message) = self.queries.poll_deferred.pop_front() else {
                break;
            };
            // Dispatch synchronously in input order so busy reservations and
            // wizard edits are applied before the next deferred action.
            tasks.push(self.update(message));
        }
        // Input still waiting (a replayed message started another poll) was
        // checked against the device shown now.
        if !self.queries.poll_deferred.is_empty() {
            self.queries.poll_deferred_identity = Some(self.device.identity());
        }
        Task::batch(tasks)
    }
}

#[cfg(test)]
mod tests {
    use super::super::self_update_gate::blocks_message;
    use super::*;

    #[test]
    fn device_gates_preserve_message_decisions() {
        use Message::*;
        use ltbox_device::driver::QcomDriverMode;

        let mut app = App::default();
        app.flash_parts.step = FlashPartsStep::Select;
        app.adv_wizard.action = Some(AdvAction::DetectArb);
        let parts = |folder| {
            DumpParts(DumpPartsMsg::DumpPartsFolderChosen(
                PickerOrigin::default(),
                folder,
            ))
        };
        let physical = |folder| {
            DumpPhys(DumpPhysMsg::DumpPhysFolderChosen(
                PickerOrigin::default(),
                folder,
            ))
        };

        // Decisions at 70110250: wait for a poll, block during a self-update.
        for (message, defer, block) in [
            (Noop, false, false),
            (InstallSelfUpdate, true, false),
            (PollDevice, false, true),
            (InstallDrivers, true, true),
            (Window(WindowMsg::WindowClose), false, false),
            (Flash(FlashMsg::FlashExecStart), true, true),
            (Flash(FlashMsg::FlashExecDone), false, false),
            (Root(RootMsg::RootNext), false, true),
            (
                Root(RootMsg::RootKernelVersionProbeDone(None)),
                false,
                false,
            ),
            (Unroot(UnrootMsg::UnrootExecStart), true, true),
            (Sys(SysMsg::SysExecStart), true, true),
            (Adv(AdvMsg::AdvWizNext), true, true),
            (Adv(AdvMsg::AdvImageInfoExecStart), false, true),
            (Adv(AdvMsg::AdvAblAnalysisExecStart), false, true),
            (
                Adv(AdvMsg::AdvAblAnalysisExecDone(Ok(Default::default()))),
                false,
                false,
            ),
            (Adv(AdvMsg::AdvDetectArbExecDone(Ok(()))), false, false),
            (KonaBess(KonaBessMsg::KonaBessNext), true, true),
            (KonaBess(KonaBessMsg::KonaBessCancelDone), false, false),
            (FlashParts(FlashPartsMsg::FlashPartsNext), false, true),
            (FlashParts(FlashPartsMsg::FlashPartsBack), true, true),
            (FlashParts(FlashPartsMsg::FlashPartsClose), true, true),
            (
                FlashParts(FlashPartsMsg::FlashPartsScanDone(Default::default())),
                false,
                false,
            ),
            (
                DumpParts(DumpPartsMsg::DumpPartsScanDone(Default::default())),
                false,
                false,
            ),
            (parts(None), false, true),
            (parts(Some(String::new())), true, true),
            (physical(None), false, true),
            (physical(Some(String::new())), true, true),
            (FlashPhys(FlashPhysMsg::FlashPhysExecStart), true, true),
            (
                SimpleFlash(SimpleFlashMsg::SimpleFlashExecStart),
                true,
                true,
            ),
            (Reboot(RebootMsg::RebootConfirm), true, true),
            (Reboot(RebootMsg::RebootDone), false, false),
            (DeviceChoice(DeviceChoiceMsg::Cancel), true, false),
            (
                Settings(SettingsMsg::SetQcomDriverMode(QcomDriverMode::Kernel)),
                true,
                true,
            ),
            (Settings(SettingsMsg::CleanupTempFiles), false, true),
            (Settings(SettingsMsg::CleanupDone), false, false),
        ] {
            assert_eq!(
                (defers_message(&app, &message), blocks_message(&message)),
                (defer, block),
                "{message:?}"
            );
        }

        // At 70110250 each of these steps both deferred navigation during
        // a poll and blocked it during a self-update.
        type StepCase = (Message, fn(&mut App));
        let cases: &[StepCase] = &[
            (Flash(FlashMsg::FlashNext), |app| {
                app.flash.set_step(FlashStep::Confirm)
            }),
            (Unroot(UnrootMsg::UnrootNext), |app| {
                app.unroot.step = UnrootStep::Confirm
            }),
            (Sys(SysMsg::SysNext), |app| {
                app.sysupdate.set_step(SysUpdateStep::Confirm)
            }),
            (DumpParts(DumpPartsMsg::DumpPartsNext), |app| {
                app.dump_parts.step = DumpPartsStep::Loader
            }),
            (DumpParts(DumpPartsMsg::DumpPartsBack), |app| {
                app.dump_parts.step = DumpPartsStep::Select
            }),
            (FlashPhys(FlashPhysMsg::FlashPhysNext), |app| {
                app.flash_phys.step = FlashPhysStep::Confirm
            }),
            (SimpleFlash(SimpleFlashMsg::SimpleFlashNext), |app| {
                app.simple_flash.step = SimpleFlashStep::Confirm
            }),
            (KonaBess(KonaBessMsg::KonaBessBack), |app| {
                app.konabess.step = KonaBessStep::Table;
                app.konabess.prepared = Some(KonaBessPrepared {
                    work_dir: Default::default(),
                    vendor_boot: Default::default(),
                    vbmeta: Default::default(),
                    backup_dir: Default::default(),
                    slot_suffix: "_a".into(),
                    probable_dtb_index: None,
                    device_model: "TB323FU".into(),
                });
            }),
        ];
        for (message, set_step) in cases {
            let mut app = App::default();
            set_step(&mut app);
            assert_eq!(
                (defers_message(&app, message), blocks_message(message)),
                (true, true),
                "{message:?}"
            );
        }
    }
}
