//! GUI message types: the top-level [`Message`] plus the per-area
//! sub-message enums it wraps, dispatched by `App::update`.

use crate::{
    AblAnalysisReport, AdvAction, ConfirmField, ConnectionStatus, DataMode, DevicePollResult,
    DeviceRegion, DumpPartsScanResult, Family, FirmwareIdentity, FlashPartsScanResult, FlashRowKey,
    FlashTarget, GpuCellKey, Language, ManualRollbackEditor, NightlySource, PartsSortColumn,
    PickerTarget, Provider, RebootTarget, RescueRegion, RollbackSetting, RootMode, SkrootFlavor,
    SysUpdateAction, ThemeChoice, ThemeSeed, UnrootType, VerChoice, View,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DeviceIdentity {
    pub(crate) connection: ConnectionStatus,
    pub(crate) serial: String,
}

impl crate::DeviceSnapshot {
    pub(crate) fn identity(&self) -> DeviceIdentity {
        DeviceIdentity {
            connection: self.connection,
            serial: self.serial.clone(),
        }
    }
}

impl DeviceIdentity {
    /// Whether a poll still shows the device this identity was taken from.
    /// The connection must match. The serial is not compared in EDL, which
    /// reports none reliably, or when this identity was stored without one.
    pub(crate) fn matches_poll(&self, result: &DevicePollResult) -> bool {
        self.connection == result.status
            && (result.status == ConnectionStatus::Edl
                || self.serial.is_empty()
                || self.serial == result.serial)
    }
}

/// Device a non-modal picker was opened for. A reply that arrives after the
/// connection or serial changed is stale and must not act on the new device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PickerOrigin {
    pub(crate) device: DeviceIdentity,
    /// `App::picker_epoch` when the picker opened; any wizard reopen, rescan or
    /// device context change since then makes the reply stale.
    pub(crate) epoch: u64,
}

#[derive(Debug, Clone)]
pub(crate) enum Message {
    PickerReply(PickerOrigin, Box<Message>),
    DeviceLookupEvent(crate::device_queries::LookupToken, Box<Message>),
    /// A result owned by one foreground operation; late results are discarded.
    OperationEvent(crate::operation_execution::OperationId, Box<Message>),
    /// No-op for click-blocker mouse_area widgets.
    Noop,
    FocusMove(bool),
    /// Hide only the modeless EDL wait dialog; the worker keeps running.
    RebootWaitDismiss,
    StartupDisclaimerToggled(bool),
    StartupDisclaimerConfirm,
    StartupDisclaimerExit,
    AboutLicensesOpen,
    AboutLicensesClose,
    HelpShow(String, String),
    HelpClose,
    Navigate(View),
    ResumeBusyOperation,
    /// Open a URL (an About link, a QFIL download link, the Software Fix
    /// page) in the host's default browser via `open::that_detached`; there
    /// is no in-app webview.
    OpenExternalUrl(String),
    SetTheme(ThemeChoice),
    ToggleLogPopup(bool),
    CountrySearchInput(String),
    /// Stage a row in the country popup; the footer action commits it.
    SelectCountry(String),
    CountryPopupConfirm,
    SkipCountryPatch,
    DismissCountryPopup,
    SelectRegionTarget(DeviceRegion),
    ConfirmRegionTarget,
    DismissRegionTargetPopup,
    FileSelected(Option<String>),
    FolderSelected(Option<String>),
    RecentFilePicked(PickerTarget, String),
    RecentFolderPicked(PickerTarget, String),
    OperationError(String),
    /// A worker finished and only the operation has to be closed.
    OperationDone,
    DismissError,
    StartOver,
    PollSoftwareFix,
    SoftwareFixPolled(Result<bool, String>),
    ForceCloseSoftwareFix,
    ConfirmCloseSoftwareFix,
    CancelCloseSoftwareFix,
    SoftwareFixClosed(Result<(), ltbox_device::software_fix::CloseError>),
    PollDevice,
    DevicePolled(DevicePollResult),
    DevicePollFinished(u64, Option<DevicePollResult>),
    AdbServerKillFinished(Result<(), String>),
    /// Dashboard "Kill Server" button, shown when an external adb server holds the
    /// Android USB interface: sends `host:kill` to `127.0.0.1:5037` so LTBox's libusb
    /// claim can succeed on the next poll.
    KillAdbServer,
    /// Click on the dashboard device portrait. Opens the popup; fires
    /// the Lenovo PTSTPD fetch unless the serial is already cached.
    DeviceInfoOpen,
    /// Result of the PTSTPD fetch keyed by the serial it was started for. A result for a
    /// different serial than the open popup is cached but does not change the popup state.
    DeviceInfoFetched(String, Result<ltbox_core::lenovo_info::MachineInfo, String>),
    /// User dismissed the device-info popup.
    DeviceInfoClose,
    /// Retry fetch for the currently open popup serial.
    DeviceInfoRetry,
    /// Click on the dashboard OTA lookup action. Opens the OTA popup
    /// and fires the upstream `querynewfirmware` request.
    OtaOpen,
    /// Result of the OTA fetch, keyed by the (serial, firmware-id) pair it was started
    /// for so a device swap can't surface the wrong firmware's changelog.
    OtaFetched(
        String,
        String,
        Result<Option<ltbox_core::lenovo_ota::OtaUpdate>, String>,
    ),
    /// User dismissed the OTA popup.
    OtaClose,
    /// Retry fetch for the currently open OTA popup query.
    OtaRetry,
    /// Open the OTA download URL in the host's default browser.
    OtaOpenDownload(String),
    /// Read-only forward of `text_editor::Action` for the OTA popup's
    /// changelog editor. Edit actions are dropped so the user can
    /// drag-select / Ctrl+C without mutating the changelog buffer.
    OtaChangelogAction(iced::widget::text_editor::Action),
    /// Click the dashboard firmware lookup action. Resolves the device MTM, then the
    /// official QFIL package (CN-only), and opens the QFIL popup.
    QfilOpen,
    /// Result of the QFIL fetch, keyed by the serial it was started for.
    QfilFetched(String, Result<crate::QfilOutcome, String>),
    /// User dismissed the QFIL popup.
    QfilClose,
    /// Retry the QFIL fetch for the currently open popup serial.
    QfilRetry,
    /// Copy `payload` to the OS clipboard. Paired with `ToastShow` for visual
    /// confirmation; iced clipboard writes return a `Task<Message>`, so it is chained.
    CopyToClipboard(String),
    /// Show a transient bottom-of-screen toast message. Auto-clears
    /// via `ToastClear` after a short delay.
    ToastShow(String),
    /// Clear the active toast (timer expiry).
    ToastClear(u64),
    /// Sidebar mouse-area entered — expand to full width.
    SidebarHoverEnter,
    /// Sidebar mouse-area exited — collapse back to icon-only width.
    SidebarHoverExit,
    /// Periodic system-theme probe while "Follow system" is active.
    RefreshSystemTheme,
    /// 16 ms tick from the sidebar tween subscription: steps the Spatial and effects
    /// springs toward their targets. The subscription stops once the value has settled.
    SidebarAnimTick,
    /// Dashboard rollback cell → open the `boot` / `vbmeta_system`
    /// floor breakdown. Only reachable in bootloader mode.
    RollbackDetailOpen,
    RollbackDetailClose,
    /// Step the popup's value rendering raw → unix → date → raw.
    RollbackDetailCycleFormat,
    DriverCheckDone(ltbox_device::driver::DriverStatus),
    InstallDrivers,
    InstallDriversDone(Result<(), String>),
    UpdateCheckDone(Option<ltbox_core::github::StableRelease>),
    /// Click the sidebar update pill. Direct installs open the self-updater;
    /// package-managed installs open channel-specific upgrade instructions.
    OpenUpdate,
    UpdateDialogClose,
    /// Begin the verified direct-download update worker.
    InstallSelfUpdate,
    /// Direct-download update worker completion. Success means the replacement
    /// has been installed and its lock-aware relaunch process was spawned.
    SelfUpdateFinished(Result<(), crate::SelfUpdateFailure>),
    /// Briefly show the successful result, then exit so the waiting replacement
    /// process can acquire the singleton lock.
    ExitAfterUpdate,
    /// Open the available release in the host's default browser from the
    /// package-manager instructions dialog.
    OpenUpdateReleasePage,
    /// Startup GitHub-reachability probe result. Gates the driver
    /// install/update buttons (offline → disabled + "needs internet" tip).
    ConnectivityChecked(bool),
    /// Startup internet + GitHub reachability probe. Advisory only: it
    /// gates nothing, it just puts a "some features may be unavailable"
    /// line in the log for users on networks that block GitHub.
    StartupConnectivityProbed(ltbox_core::connectivity::ConnectivityReport),
    /// Startup Qualcomm-driver version check result. `Some` → installed
    /// driver is older than the latest release; drives the optional update
    /// banner. `None` → up to date / not installed / offline (no banner).
    DriverUpdateCheckDone(Option<ltbox_device::driver::DriverUpdate>),
    /// "Don't show again" on the driver-update banner — persist the
    /// dismissal and drop the banner for the rest of the session.
    DismissDriverUpdate,
    /// "Close" on the post-install restart recommendation — hide it for
    /// this session only (returns after another successful driver install).
    CloseDriverRestartRecommended,
    /// "Don't show again" on the dual-USB-C port guide for the given
    /// model — persist it so that model never shows the guide again.
    DismissDualUsbAdvisory(String),
    /// "Close" on the dual-USB-C port guide for the given model — hide it
    /// for this session only (returns on the next launch).
    CloseDualUsbAdvisory(String),
    DrainStdoutTap,
    LogEditorAction(iced::widget::text_editor::Action),
    ImageInfoLogEditorAction(iced::widget::text_editor::Action),
    ClearLog,
    /// Forget these recent paths (the picker's Clear menu).
    RecentClear(Vec<String>),
    SaveLog,
    SaveLogPath(Option<std::path::PathBuf>),
    LogSaved(crate::LogSaveSource, std::path::PathBuf, Result<(), String>),
    Window(WindowMsg),
    Flash(FlashMsg),
    Root(RootMsg),
    Unroot(UnrootMsg),
    Sys(SysMsg),
    Adv(AdvMsg),
    KonaBess(KonaBessMsg),
    FlashParts(FlashPartsMsg),
    DumpParts(DumpPartsMsg),
    DumpPhys(DumpPhysMsg),
    FlashPhys(FlashPhysMsg),
    SimpleFlash(SimpleFlashMsg),
    Reboot(RebootMsg),
    DeviceChoice(DeviceChoiceMsg),
    Settings(SettingsMsg),
    /// Window resized — carries the new logical size from
    /// `iced::Event::Window(Resized)`. Persisted with throttling so the
    /// user's preferred geometry survives a restart.
    WindowResized(f32, f32),
    /// Current host maximized state. Queried from iced because window
    /// events expose resize/move but not a dedicated maximize notification.
    WindowMaximized(bool),
    WindowGeometryMeasured(std::time::Instant, f32, f32, bool),
    /// Tick from a periodic subscription; flushes the latest window
    /// size to disk if `window_size_dirty` is set and the debounce
    /// interval has elapsed since the last save.
    PersistWindowSize,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum WindowMsg {
    WindowIdReceived(Option<iced::window::Id>),
    WindowDrag,
    WindowMinimize,
    WindowToggleMaximize,
    WindowClose,
    /// Cursor-drag resize emitted by the invisible edge/corner
    /// handles overlaid on the root Stack. The borderless titlebar
    /// removes native winit resize edges, so the GUI synthesizes them.
    WindowResize(iced::window::Direction),
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum FlashMsg {
    FlashRegion(DeviceRegion),
    FlashRegionAuto,
    /// Result of an on-demand auto-region PTSTPD fetch: `(probe_id, serial,
    /// result)`. The monotonic `probe_id` is the staleness token — only the
    /// currently-pending probe is applied. Preselects PRC/ROW from SaleArea
    /// and advances past the step.
    FlashAutoRegionFetched(
        u64,
        String,
        Result<ltbox_core::lenovo_info::MachineInfo, String>,
    ),
    /// Manual-serial prompt: typing.
    FlashSerialPromptInput(String),
    /// Manual-serial prompt: submit the entered serial and query.
    FlashSerialPromptSubmit,
    /// Manual-serial prompt: skip auto-detect and pick the region manually.
    FlashSerialPromptSkip,
    FlashTarget(FlashTarget),
    FlashDataMode(DataMode),
    FlashNext,
    FlashBack,
    FlashSelectFolder,
    FlashClearFolder,
    FlashFirmwareIdentityInspected(String, Result<FirmwareIdentity, String>),
    FlashFirmwareIdentityDialogAction,
    FlashSelectBootloader,
    FlashBootloaderChosen(Option<String>),
    FlashBootloaderAnalysed(
        String,
        ltbox_patch::key_map::KeyClass,
        ltbox_patch::abl::EfispLoad,
    ),
    FlashClearBootloader,
    /// Confirm-step "hidden dropdown": open the option editor for a row.
    FlashConfirmOpen(ConfirmField),
    /// Dismiss the confirm-step option editor without a change.
    FlashConfirmClose,
    FlashConfirmSetRegion(DeviceRegion),
    FlashConfirmSetTarget(FlashTarget),
    FlashConfirmSetData(DataMode),
    FlashConfirmSetRegionEdit(bool),
    FlashConfirmSetRollback(RollbackSetting),
    FlashManualRollbackInput(ManualRollbackEditor, String),
    FlashManualRollbackCycleFormat,
    FlashManualRollbackCancel,
    FlashManualRollbackConfirm,
    FlashExecStart,
    FlashExecDone,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum RootMsg {
    RootFamily(Family),
    RootProvider(Provider),
    RootMode(RootMode),
    RootSkrootFlavor(SkrootFlavor),
    RootVersion(VerChoice),
    RootReleasesLoaded(
        std::time::Instant,
        Result<Vec<ltbox_core::github::PublishedRelease>, String>,
    ),
    RootReleaseSelect(usize),
    RootReleaseConfirm,
    RootReleaseCancel,
    RootNightlySource(NightlySource),
    RootSelectFile,
    RootSelectKsuPayload(bool),
    RootKsuPayloadSelected(bool, Option<String>),
    /// Open the EDL loader picker for the root pipeline. The pick is stored in
    /// `root.folder_path`, which holds a single loader file, not a folder.
    RootSelectFolder,
    /// Loader picked for the root pipeline, or `None` on cancel. Routed
    /// through `resolve_loader_input` like every other loader step.
    RootLoaderChosen(Option<String>),
    RootNext,
    RootBack,
    RootSelectKpm,
    RootKpmSelected(Option<Vec<String>>),
    RootKpmRemove(String),
    RootRunIdInput(String),
    RootRunIdConfirm,
    RootRunIdCancel,
    RootKernelVersionInput(String),
    RootKernelVersionConfirm,
    RootKernelVersionCancel,
    /// Result of the off-UI-thread ADB probe started by `RootNext` when
    /// the wizard hits step 6 with `needs_ksu_lkm_kernel_version()`.
    /// `Some(kver)` advances the wizard; `None` opens the manual-input
    /// popup.
    RootKernelVersionProbeDone(Option<String>),
    RootExecStart,
    RootExecDone(crate::workers::root::RootWorkerResult),
    CopySkrootKey,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum UnrootMsg {
    SetUnrootType(UnrootType),
    UnrootSelectFolder,
    UnrootBackupPicked(String),
    UnrootBackupManifestOpen(String),
    UnrootBackupManifestClose,
    BackupsLoaded(
        std::time::Instant,
        Result<Vec<crate::backup::BackupFolderEntry>, String>,
    ),
    ManifestLoaded(std::time::Instant, crate::backup::BackupManifestDialog),
    UnrootSelectLoader,
    UnrootLoaderChosen(Option<String>),
    UnrootNext,
    UnrootBack,
    UnrootExecStart,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum SysMsg {
    SysAction(SysUpdateAction),
    SysNext,
    SysBack,
    SysExecStart,
    SysRescueSelectFolder,
    SysRescueFolderChosen(Option<String>),
    SysRescueRegion(RescueRegion),
    SysRescueRegionConfirm,
    SysRescueRegionPopupDismiss,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum AdvMsg {
    AdvConfirm(AdvAction),
    AdvExec(AdvAction),
    AdvFileSelected(AdvAction, Option<String>),
    AdvWizOpen(AdvAction),
    AdvWizBack,
    AdvWizNext,
    AdvWizBrowse,
    AdvWizBrowseDone(Option<String>),
    AdvWizBrowseManyDone(Option<Vec<String>>),
    AdvImageInfoExecStart,
    AdvImageInfoExecDone(Result<String, String>),
    AdvAblAnalysisExecStart,
    AdvAblAnalysisExecDone(Result<AblAnalysisReport, String>),
    AdvAblExportCsv,
    AdvAblCsvPath(Option<std::path::PathBuf>),
    AdvAblCsvSaved(std::path::PathBuf, Result<(), String>),
    /// DetectArb: starts the fastboot+EDL anti-rollback probe on the heavy pool, from
    /// Next on the source step.
    AdvDetectArbExecStart,
    /// DetectArb worker result; `Err(_)` carries a banner message.
    AdvDetectArbExecDone(Result<(), String>),
    AdvWizOpenRegionTarget,
    AdvWizOpenOutputFolder,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum KonaBessMsg {
    KonaBessSelectLoader,
    KonaBessLoaderChosen(Option<String>),
    KonaBessSelectImport,
    KonaBessImportChosen(Option<String>),
    KonaBessOpenTarget,
    KonaBessRevertEdits,
    KonaBessCellChanged(GpuCellKey, String),
    KonaBessAddLevel(usize),
    KonaBessRemoveLevel(usize, usize),
    /// Open or close the advisory finding panel under the table summary.
    KonaBessToggleWarnings,
    /// Open or close one level's bus/other property detail, by
    /// (group position, level position).
    KonaBessToggleRowDetails(usize, usize),
    KonaBessNext,
    KonaBessBack,
    /// Feed the retained workspace plus parsed device GPU tables into the
    /// target-selection transition.
    KonaBessInspectionReady(crate::KonaBessInspectionResult),
    KonaBessInspectionFailed(String),
    KonaBessTargetSelected(usize),
    KonaBessTargetConfirm,
    KonaBessTargetDismiss,
    KonaBessCancelDone,
    KonaBessFlashDone,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum FlashPartsMsg {
    FlashPartsSelectLoader,
    FlashPartsLoaderChosen(PickerOrigin, Option<String>),
    FlashPartsToggleRow(FlashRowKey),
    FlashPartsPickRowFile(FlashRowKey),
    FlashPartsRowFileChosen(PickerOrigin, FlashRowKey, Option<String>),
    FlashPartsClearRowFile(FlashRowKey),
    FlashPartsNext,
    FlashPartsBack,
    FlashPartsClose,
    FlashPartsScanStart,
    FlashPartsScanDone(FlashPartsScanResult),
    FlashPartsExecStart,
    /// Header click in the Select-step table.
    FlashPartsSortBy(PartsSortColumn),
    /// Select-step search field edit; filters the table as the user types.
    FlashPartsSearchInput(String),
    /// Select-step "Selected only" view filter; changes no row state.
    FlashPartsSelectedOnlyToggled(bool),
    /// Confirm-step acknowledgement that the erase rows cannot be recovered.
    FlashPartsEraseAckToggled(bool),
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum DumpPartsMsg {
    DumpPartsSelectLoader,
    DumpPartsLoaderChosen(PickerOrigin, Option<String>),
    DumpPartsToggleRow(usize),
    DumpPartsNext,
    DumpPartsBack,
    DumpPartsClose,
    DumpPartsScanStart,
    DumpPartsScanDone(DumpPartsScanResult),
    DumpPartsSelectFolder,
    DumpPartsFolderChosen(PickerOrigin, Option<String>),
    /// Header click in the Select-step table.
    DumpPartsSortBy(PartsSortColumn),
    /// Header checkbox: select every visible row when any is unselected,
    /// otherwise clear the visible rows.
    DumpPartsToggleAll,
    /// Select-step search field edit; filters the table as the user types.
    DumpPartsSearchInput(String),
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum DumpPhysMsg {
    DumpPhysSelectLoader,
    DumpPhysLoaderChosen(PickerOrigin, Option<String>),
    DumpPhysToggleRow(usize),
    DumpPhysNext,
    DumpPhysBack,
    DumpPhysClose,
    DumpPhysSelectFolder,
    DumpPhysFolderChosen(PickerOrigin, Option<String>),
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum FlashPhysMsg {
    FlashPhysSelectLoader,
    FlashPhysLoaderChosen(PickerOrigin, Option<String>),
    FlashPhysToggleRow(usize),
    FlashPhysPickRowFile(usize),
    FlashPhysRowFileChosen(PickerOrigin, usize, Option<String>),
    FlashPhysNext,
    FlashPhysBack,
    FlashPhysClose,
    FlashPhysExecStart,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum SimpleFlashMsg {
    SimpleFlashNext,
    SimpleFlashBack,
    SimpleFlashClose,
    SimpleFlashSelectFolder,
    SimpleFlashFolderChosen(Option<String>),
    SimpleFlashExecStart,
}

/// Dashboard device-choice dialog. No-ops while an operation runs.
#[derive(Debug, Clone)]
pub(crate) enum DeviceChoiceMsg {
    /// Open the dialog with no row staged.
    Open,
    /// Stage a row in the dialog.
    Pick(crate::device_choice::ChoiceId),
    /// Commit the staged row.
    Confirm,
    Cancel,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum RebootMsg {
    RebootRequest(RebootTarget),
    RebootConfirm,
    RebootDismiss,
    RebootTo(RebootTarget),
    RebootEdlWithLoader(RebootTarget, PickerOrigin, Option<String>),
    RebootDone,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub(crate) enum SettingsMsg {
    SetLanguage(Language),
    SetThemeSeed(ThemeSeed),
    SetUseSystemFont(bool),
    /// Ask to switch the driver mode: opens the confirm dialog when the mode
    /// differs from the current one. Changes nothing else.
    RequestQcomDriverMode(ltbox_device::driver::QcomDriverMode),
    /// Dismiss the driver-switch confirm dialog; the stored mode is unchanged.
    CancelQcomDriverMode,
    /// The switch itself. Sent only by the confirm dialog's action.
    SetQcomDriverMode(ltbox_device::driver::QcomDriverMode),
    /// Toggle whether a model's successfully-uploaded EDL loader is
    /// remembered and reused on its next loader step.
    SetRememberEdlLoader(bool),
    SetSkipModelCheck(bool),
    /// Grant or withdraw consent to the GitHub relays (`gh-proxy.com`, `gh-proxy.org`) used when
    /// GitHub is unreachable.
    SetGithubRelay(bool),
    /// Create and open the persistent device-backup directory.
    OpenBackupFolder,
    /// Remove leftover temp files (`work_*` scratch + `output_*` auto-output).
    CleanupTempFiles,
    /// Cleanup sweep finished; triggers a rescan.
    CleanupDone,
    /// Result of a temp-file size scan, in bytes. Drives the button's
    /// enabled state + the size readout next to the label.
    TempScanDone(u64),
}
