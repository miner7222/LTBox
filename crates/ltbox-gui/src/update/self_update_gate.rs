//! Keep direct updates exclusive with work that must survive until completion.
use crate::*;

impl App {
    pub(crate) fn self_update_blocked_reason(&self) -> Option<String> {
        if self.software_fix.closing {
            return Some(self.t("software_fix_closing").to_string());
        }
        if self.installing_drivers {
            return Some(self.t("driver_installing_btn").to_string());
        }
        if self.cleaning_temp {
            return Some(self.t("settings_cleanup_busy").to_string());
        }
        let operation = if self.operation.is_running() {
            self.busy_operation_label()
        } else if self.konabess.prepared.is_some() {
            // Inspection has ended, but the user still owns a staged EDL workflow.
            self.t("nav_konabess").to_string()
        } else {
            return None;
        };
        Some(ltbox_core::tr_args!(
            "progress_dialog_body",
            operation = operation
        ))
    }

    pub(crate) fn can_install_self_update(&self) -> bool {
        self.update_dialog_source == Some(ltbox_core::install_source::InstallSource::Direct)
            && self.update_available.is_some()
            && !self.operation.direct_update.is_active()
            && self.self_update_blocked_reason().is_none()
    }

    pub(super) fn can_exit_after_self_update(&self) -> bool {
        self.operation.direct_update == DirectUpdateState::Restarting
            && self.self_update_blocked_reason().is_none()
    }
}

enum UpdatePolicy {
    Allow,
    Block,
    Completion,
}

impl Message {
    fn self_update_policy(&self) -> UpdatePolicy {
        match self {
            Self::PickerReply(_, reply) => reply.self_update_policy(),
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
            | Self::OperationError(..)
            | Self::OperationDone
            | Self::DismissError
            | Self::PollSoftwareFix
            | Self::SoftwareFixPolled(..)
            | Self::CancelCloseSoftwareFix
            | Self::SoftwareFixClosed(..)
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
            | Self::InstallSelfUpdate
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
            | Self::PersistWindowSize => UpdatePolicy::Allow,
            Self::Navigate(..)
            | Self::RecentFilePicked(..)
            | Self::RecentFolderPicked(..)
            | Self::StartOver
            | Self::ForceCloseSoftwareFix
            | Self::ConfirmCloseSoftwareFix
            | Self::PollDevice
            | Self::KillAdbServer
            | Self::InstallDrivers => UpdatePolicy::Block,
            Self::Window(
                WindowMsg::WindowIdReceived(..)
                | WindowMsg::WindowDrag
                | WindowMsg::WindowMinimize
                | WindowMsg::WindowToggleMaximize
                | WindowMsg::WindowClose
                | WindowMsg::WindowResize(..),
            ) => UpdatePolicy::Allow,
            Self::Flash(
                FlashMsg::FlashAutoRegionFetched(..)
                | FlashMsg::FlashFirmwareIdentityInspected(..)
                | FlashMsg::FlashBootloaderAnalysed(..)
                | FlashMsg::FlashExecDone,
            ) => UpdatePolicy::Completion,
            Self::Flash(
                FlashMsg::FlashRegion(..)
                | FlashMsg::FlashRegionAuto
                | FlashMsg::FlashSerialPromptInput(..)
                | FlashMsg::FlashSerialPromptSubmit
                | FlashMsg::FlashSerialPromptSkip
                | FlashMsg::FlashTarget(..)
                | FlashMsg::FlashDataMode(..)
                | FlashMsg::FlashNext
                | FlashMsg::FlashBack
                | FlashMsg::FlashSelectFolder
                | FlashMsg::FlashClearFolder
                | FlashMsg::FlashFirmwareIdentityDialogAction
                | FlashMsg::FlashSelectBootloader
                | FlashMsg::FlashBootloaderChosen(..)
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
                | FlashMsg::FlashExecStart,
            ) => UpdatePolicy::Block,
            Self::Root(RootMsg::RootKernelVersionProbeDone(..) | RootMsg::RootExecDone(..)) => {
                UpdatePolicy::Completion
            }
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
                | RootMsg::RootNext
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
                | RootMsg::RootExecStart
                | RootMsg::CopySkrootKey,
            ) => UpdatePolicy::Block,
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
                | UnrootMsg::UnrootNext
                | UnrootMsg::UnrootBack
                | UnrootMsg::UnrootExecStart,
            ) => UpdatePolicy::Block,
            Self::Sys(
                SysMsg::SysAction(..)
                | SysMsg::SysNext
                | SysMsg::SysBack
                | SysMsg::SysExecStart
                | SysMsg::SysRescueSelectFolder
                | SysMsg::SysRescueFolderChosen(..)
                | SysMsg::SysRescueRegion(..)
                | SysMsg::SysRescueRegionConfirm
                | SysMsg::SysRescueRegionPopupDismiss,
            ) => UpdatePolicy::Block,
            Self::Adv(
                AdvMsg::AdvImageInfoExecDone(..)
                | AdvMsg::AdvAblAnalysisExecDone(..)
                | AdvMsg::AdvDetectArbExecDone(..),
            ) => UpdatePolicy::Completion,
            Self::Adv(
                AdvMsg::AdvConfirm(..)
                | AdvMsg::AdvExec(..)
                | AdvMsg::AdvFileSelected(..)
                | AdvMsg::AdvWizOpen(..)
                | AdvMsg::AdvWizBack
                | AdvMsg::AdvWizNext
                | AdvMsg::AdvWizBrowse
                | AdvMsg::AdvWizBrowseDone(..)
                | AdvMsg::AdvWizBrowseManyDone(..)
                | AdvMsg::AdvImageInfoExecStart
                | AdvMsg::AdvAblAnalysisExecStart
                | AdvMsg::AdvAblExportCsv
                | AdvMsg::AdvAblCsvPath(..)
                | AdvMsg::AdvAblCsvSaved(..)
                | AdvMsg::AdvDetectArbExecStart
                | AdvMsg::AdvWizOpenRegionTarget
                | AdvMsg::AdvWizOpenOutputFolder,
            ) => UpdatePolicy::Block,
            Self::KonaBess(
                KonaBessMsg::KonaBessInspectionReady(..)
                | KonaBessMsg::KonaBessInspectionFailed(..)
                | KonaBessMsg::KonaBessCancelDone
                | KonaBessMsg::KonaBessFlashDone,
            ) => UpdatePolicy::Completion,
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
                | KonaBessMsg::KonaBessNext
                | KonaBessMsg::KonaBessBack
                | KonaBessMsg::KonaBessTargetSelected(..)
                | KonaBessMsg::KonaBessTargetConfirm
                | KonaBessMsg::KonaBessTargetDismiss,
            ) => UpdatePolicy::Block,
            Self::FlashParts(FlashPartsMsg::FlashPartsScanDone(..)) => UpdatePolicy::Completion,
            Self::FlashParts(
                FlashPartsMsg::FlashPartsSelectLoader
                | FlashPartsMsg::FlashPartsLoaderChosen(..)
                | FlashPartsMsg::FlashPartsToggleRow(..)
                | FlashPartsMsg::FlashPartsPickRowFile(..)
                | FlashPartsMsg::FlashPartsRowFileChosen(..)
                | FlashPartsMsg::FlashPartsClearRowFile(..)
                | FlashPartsMsg::FlashPartsNext
                | FlashPartsMsg::FlashPartsBack
                | FlashPartsMsg::FlashPartsClose
                | FlashPartsMsg::FlashPartsScanStart
                | FlashPartsMsg::FlashPartsExecStart
                | FlashPartsMsg::FlashPartsSortBy(..)
                | FlashPartsMsg::FlashPartsSearchInput(..)
                | FlashPartsMsg::FlashPartsSelectedOnlyToggled(..)
                | FlashPartsMsg::FlashPartsEraseAckToggled(..),
            ) => UpdatePolicy::Block,
            Self::DumpParts(DumpPartsMsg::DumpPartsScanDone(..)) => UpdatePolicy::Completion,
            Self::DumpParts(
                DumpPartsMsg::DumpPartsSelectLoader
                | DumpPartsMsg::DumpPartsLoaderChosen(..)
                | DumpPartsMsg::DumpPartsToggleRow(..)
                | DumpPartsMsg::DumpPartsNext
                | DumpPartsMsg::DumpPartsBack
                | DumpPartsMsg::DumpPartsClose
                | DumpPartsMsg::DumpPartsScanStart
                | DumpPartsMsg::DumpPartsSelectFolder
                | DumpPartsMsg::DumpPartsFolderChosen(..)
                | DumpPartsMsg::DumpPartsSortBy(..)
                | DumpPartsMsg::DumpPartsToggleAll
                | DumpPartsMsg::DumpPartsSearchInput(..),
            ) => UpdatePolicy::Block,
            Self::DumpPhys(
                DumpPhysMsg::DumpPhysSelectLoader
                | DumpPhysMsg::DumpPhysLoaderChosen(..)
                | DumpPhysMsg::DumpPhysToggleRow(..)
                | DumpPhysMsg::DumpPhysNext
                | DumpPhysMsg::DumpPhysBack
                | DumpPhysMsg::DumpPhysClose
                | DumpPhysMsg::DumpPhysSelectFolder
                | DumpPhysMsg::DumpPhysFolderChosen(..),
            ) => UpdatePolicy::Block,
            Self::FlashPhys(
                FlashPhysMsg::FlashPhysSelectLoader
                | FlashPhysMsg::FlashPhysLoaderChosen(..)
                | FlashPhysMsg::FlashPhysToggleRow(..)
                | FlashPhysMsg::FlashPhysPickRowFile(..)
                | FlashPhysMsg::FlashPhysRowFileChosen(..)
                | FlashPhysMsg::FlashPhysNext
                | FlashPhysMsg::FlashPhysBack
                | FlashPhysMsg::FlashPhysClose
                | FlashPhysMsg::FlashPhysExecStart,
            ) => UpdatePolicy::Block,
            Self::SimpleFlash(
                SimpleFlashMsg::SimpleFlashNext
                | SimpleFlashMsg::SimpleFlashBack
                | SimpleFlashMsg::SimpleFlashClose
                | SimpleFlashMsg::SimpleFlashSelectFolder
                | SimpleFlashMsg::SimpleFlashFolderChosen(..)
                | SimpleFlashMsg::SimpleFlashExecStart,
            ) => UpdatePolicy::Block,
            Self::DeviceChoice(
                DeviceChoiceMsg::Open
                | DeviceChoiceMsg::Pick(..)
                | DeviceChoiceMsg::Confirm
                | DeviceChoiceMsg::Cancel,
            ) => UpdatePolicy::Allow,
            Self::Reboot(RebootMsg::RebootDone) => UpdatePolicy::Completion,
            Self::Reboot(
                RebootMsg::RebootRequest(..)
                | RebootMsg::RebootConfirm
                | RebootMsg::RebootDismiss
                | RebootMsg::RebootTo(..)
                | RebootMsg::RebootEdlWithLoader(..),
            ) => UpdatePolicy::Block,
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
                | SettingsMsg::CleanupDone
                | SettingsMsg::TempScanDone(..),
            ) => UpdatePolicy::Allow,
            Self::Settings(SettingsMsg::SetQcomDriverMode(..) | SettingsMsg::CleanupTempFiles) => {
                UpdatePolicy::Block
            }
        }
    }
}

/// Freeze workflow input, including late picker replies that can launch work.
/// Preserve worker results so a defensive deferred exit can release its blockers.
/// Gate at the dispatcher: many starts are reached through Next or picker replies,
/// not just messages named ExecStart. No worker is cancelled by this gate.
pub(super) fn blocks_message(msg: &Message) -> bool {
    match msg.self_update_policy() {
        UpdatePolicy::Block => true,
        UpdatePolicy::Allow | UpdatePolicy::Completion => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_app() -> App {
        App {
            update_dialog_source: Some(ltbox_core::install_source::InstallSource::Direct),
            update_available: Some(ltbox_core::github::StableRelease {
                tag: "v99.0.0".into(),
                html_url: "https://example.invalid/release".into(),
            }),
            ..App::default()
        }
    }

    #[test]
    fn self_update_refuses_install_while_an_operation_is_busy() {
        for view in [
            View::Flash,
            View::Root,
            View::Unroot,
            View::Advanced,
            View::Reboot,
        ] {
            let mut app = ready_app();
            // The update dialog was opened before the device operation started.
            app.begin_silent_op(view);
            assert!(!app.can_install_self_update());
            assert_eq!(app.update(Message::InstallSelfUpdate).units(), 0);
            assert_eq!(app.operation.direct_update, DirectUpdateState::Ready);
            assert!(app.operation.is_running());
            app.end_silent_op();
            assert!(app.can_install_self_update());
        }
    }

    #[test]
    fn self_update_refuses_driver_cleanup_and_prepared_konabess_work() {
        let mut app = ready_app();
        app.installing_drivers = true;
        assert_eq!(app.update(Message::InstallSelfUpdate).units(), 0);
        app.installing_drivers = false;
        app.cleaning_temp = true;
        assert_eq!(app.update(Message::InstallSelfUpdate).units(), 0);
        app.cleaning_temp = false;
        app.konabess.prepared = Some(KonaBessPrepared {
            work_dir: Default::default(),
            vendor_boot: Default::default(),
            vbmeta: Default::default(),
            backup_dir: Default::default(),
            slot_suffix: "_a".into(),
            probable_dtb_index: None,
            device_model: "TB323FU".into(),
        });
        // Do not depend on the latest poll's connection status.
        assert_eq!(app.update(Message::InstallSelfUpdate).units(), 0);
        assert_eq!(app.operation.direct_update, DirectUpdateState::Ready);
        app.konabess.prepared = None;
        assert!(app.can_install_self_update());
    }

    #[test]
    fn self_update_start_is_exclusive_and_reopening_cannot_reset_it() {
        let mut app = ready_app();
        // Dropping the task does not run the network/filesystem worker.
        assert_eq!(app.update(Message::InstallSelfUpdate).units(), 1);
        for state in [DirectUpdateState::Updating, DirectUpdateState::Restarting] {
            app.operation.direct_update = state.clone();
            assert_eq!(app.update(Message::OpenUpdate).units(), 0);
            assert_eq!(app.update(Message::UpdateDialogClose).units(), 0);
            assert_eq!(app.update(Message::InstallSelfUpdate).units(), 0);
            assert_eq!(app.operation.direct_update, state);
            assert!(app.update_dialog_source.is_some());
        }
    }

    #[test]
    fn self_update_blocks_starts_next_steps_and_late_picker_replies() {
        let inputs = vec![
            Message::Flash(FlashMsg::FlashExecStart),
            Message::Root(RootMsg::RootExecStart),
            Message::Root(RootMsg::RootNext),
            Message::Unroot(UnrootMsg::UnrootExecStart),
            Message::Sys(SysMsg::SysExecStart),
            Message::Adv(AdvMsg::AdvWizNext),
            Message::Adv(AdvMsg::AdvDetectArbExecStart),
            Message::KonaBess(KonaBessMsg::KonaBessNext),
            Message::FlashParts(FlashPartsMsg::FlashPartsScanStart),
            Message::FlashParts(FlashPartsMsg::FlashPartsExecStart),
            Message::DumpParts(DumpPartsMsg::DumpPartsFolderChosen(
                PickerOrigin::default(),
                Some("dump".into()),
            )),
            Message::DumpPhys(DumpPhysMsg::DumpPhysFolderChosen(
                PickerOrigin::default(),
                Some("dump".into()),
            )),
            Message::FlashPhys(FlashPhysMsg::FlashPhysExecStart),
            Message::SimpleFlash(SimpleFlashMsg::SimpleFlashExecStart),
            Message::Reboot(RebootMsg::RebootConfirm),
            Message::Reboot(RebootMsg::RebootEdlWithLoader(
                RebootTarget::System,
                PickerOrigin::default(),
                Some("loader.elf".into()),
            )),
            Message::Settings(SettingsMsg::CleanupTempFiles),
            Message::InstallDrivers,
            Message::KillAdbServer,
            Message::PollDevice,
            Message::Navigate(View::Flash),
            Message::StartOver,
        ];
        for state in [DirectUpdateState::Updating, DirectUpdateState::Restarting] {
            let mut app = ready_app();
            app.operation.direct_update = state.clone();
            for message in &inputs {
                assert!(blocks_message(message), "unguarded input: {message:?}");
                assert_eq!(app.update(message.clone()).units(), 0, "{message:?}");
                assert!(!app.operation.is_running());
                assert!(!app.installing_drivers);
                assert!(!app.cleaning_temp);
                assert_eq!(app.operation.direct_update, state);
            }
        }
    }

    #[test]
    fn self_update_failure_releases_gate_and_allows_retry() {
        let mut app = ready_app();
        app.operation.direct_update = DirectUpdateState::Updating;
        let failure = SelfUpdateFailure {
            kind: SelfUpdateFailureKind::Download,
            detail: "offline".into(),
        };
        drop(app.update(Message::SelfUpdateFinished(Err(failure.clone()))));
        assert_eq!(
            app.operation.direct_update,
            DirectUpdateState::Failed(failure)
        );
        assert!(app.can_install_self_update());
        drop(app.update(Message::Root(RootMsg::RootFamily(Family::Magisk))));
        assert_eq!(app.root.family, Some(Family::Magisk));
    }

    #[test]
    fn self_update_exit_requires_success_and_waits_for_existing_work() {
        let mut app = ready_app();
        assert_eq!(app.update(Message::ExitAfterUpdate).units(), 0);
        assert_eq!(app.update(Message::SelfUpdateFinished(Ok(()))).units(), 0);
        assert_eq!(app.operation.direct_update, DirectUpdateState::Ready);
        app.operation.direct_update = DirectUpdateState::Updating;
        assert_eq!(app.update(Message::ExitAfterUpdate).units(), 0);
        drop(app.update(Message::SelfUpdateFinished(Ok(()))));
        assert!(app.can_exit_after_self_update());
        app.begin_silent_op(View::Root);
        assert!(!app.can_exit_after_self_update());
        // This task reschedules the exit check; completion messages still run.
        drop(app.update(Message::ExitAfterUpdate));
        assert!(app.operation.is_running());
        drop(app.update(Message::Root(RootMsg::RootExecDone(
            crate::workers::root::RootWorkerResult {
                skroot_root_key: None,
                manager_flash_warning: false,
            },
        ))));
        assert!(!app.operation.is_running());
        assert!(app.can_exit_after_self_update());
        app.installing_drivers = true;
        assert!(!app.can_exit_after_self_update());
    }
}
