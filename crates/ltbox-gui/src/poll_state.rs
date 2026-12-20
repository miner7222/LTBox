//! Async device-poll results, popup UI state and their parsing helpers.

use crate::*;
use ltbox_device::controller::Slot;

#[derive(Debug, Clone, Default)]
pub(crate) struct DevicePollResult {
    pub(crate) status: ConnectionStatus,
    /// Fastboot endpoint answered `is-userspace: yes` (fastbootd, not the
    /// bootloader). Display only; no behaviour branches on it.
    pub(crate) fastboot_userspace: bool,
    /// A full getvar probe was attempted, even if it returned no variables.
    pub(crate) fastboot_vars_probed: bool,
    pub(crate) model: String,
    /// Trimmed `ro.build.version.release`. ADB polls only; fastboot and EDL
    /// expose no Android properties.
    pub(crate) android_version: String,
    pub(crate) slot: String,
    /// `ro.build.display.id` with the leading device-model prefix stripped.
    pub(crate) firmware: String,
    /// `ro.build.display.id` exactly as reported. Lenovo's OTA
    /// `querynewfirmware` matches the full string; the trimmed form returns
    /// an empty `<firmwareupdate/>`.
    pub(crate) firmware_full: String,
    pub(crate) arb: String,
    /// `boot` / `vbmeta_system` rollback floors classified from the fastboot
    /// `stored_rollback_index:N` vars. `Some` only on a bootloader-mode poll.
    pub(crate) rollback_floors: Option<ltbox_patch::rollback::FastbootRollbackFloors>,
    pub(crate) ram: String,
    pub(crate) storage: String,
    pub(crate) market_name: String,
    /// Serial from ADB or fastboot (EDL/Sahara reports none); keys the Lenovo
    /// PTSTPD query. Reset on disconnect so a stale serial cannot carry over
    /// to a different device.
    pub(crate) serial: String,
    pub(crate) platform_supported: Option<bool>, // None = unknown, Some(true) = qcom, Some(false) = unsupported
    /// Android/EDL USB devices seen before any transport was opened. Two or
    /// more means the poll opened none and `status` is `None`.
    pub(crate) inventory: Vec<crate::device_choice::DeviceChoice>,
}

/// Loading state for the device-info popup.
#[derive(Debug, Clone)]
pub(crate) enum DeviceInfoState {
    /// Fetch is in flight; render a progress indicator and disable retry.
    Loading,
    /// `device_info_cache[serial]` is populated; render the table.
    Ready,
    /// Fetch failed; render the message + a retry pill.
    Error(String),
}

/// Loading state for the firmware-OTA popup. Like `DeviceInfoState` plus
/// `NoUpdate`: an empty upstream `<firmwareupdate/>` means no OTA is staged
/// for this firmware id and is not an error.
#[derive(Debug, Clone)]
pub(crate) enum OtaPopupState {
    Loading,
    NoUpdate,
    Ready(ltbox_core::lenovo_ota::OtaUpdate),
    Error(String),
}

/// Worker result for the QFIL-firmware lookup: a global (non-CN) device, a CN
/// device whose MTM has no published package, or the resolved package.
#[derive(Debug, Clone)]
pub(crate) enum QfilOutcome {
    /// `SaleArea != CN` — point the user at Lenovo Software Fix instead.
    Global,
    /// CN device, but the MTM resolved to no flashing-machine package.
    NoPackage,
    /// Resolved official QFIL package.
    Package(ltbox_core::lenovo_qfil::QfilPackage),
}

/// Loading state for the QFIL-firmware popup. Mirrors [`OtaPopupState`] with a
/// `Global` arm (non-CN device) and a `NoPackage` arm (CN, MTM unmatched).
#[derive(Debug, Clone)]
pub(crate) enum QfilPopupState {
    Loading,
    Global,
    NoPackage,
    Ready(ltbox_core::lenovo_qfil::QfilPackage),
    Error(String),
}

/// Parse hwboardid: `"SM8750P_16+512_13"` → `("16 GB", "512 GB")`.
pub(crate) fn parse_hwboardid_ram_storage(hwboardid: &str) -> (String, String) {
    let parts: Vec<&str> = hwboardid.split('_').collect();
    for part in &parts {
        if let Some((ram, storage)) = part.split_once('+')
            && ram.chars().all(|c| c.is_ascii_digit())
            && storage.chars().all(|c| c.is_ascii_digit())
        {
            return (
                ltbox_core::tr_args!("unit_gigabytes", value = ram.to_string()),
                ltbox_core::tr_args!("unit_gigabytes", value = storage.to_string()),
            );
        }
    }
    (String::new(), String::new())
}

/// How the rollback-index popup renders a stored floor; clicking a value
/// cycles to the next form.
///
/// A rollback index is a unix timestamp, but fastboot reports it in hex
/// (`stored_rollback_index:N = 41B7A200`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RollbackValueFormat {
    /// As `fastboot getvar all` prints it — base-16.
    #[default]
    Raw,
    /// The same number in decimal, i.e. a plain unix timestamp.
    Unix,
    /// `YYYY-MM-DD`, UTC.
    Date,
}

impl RollbackValueFormat {
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Raw => Self::Unix,
            Self::Unix => Self::Date,
            Self::Date => Self::Raw,
        }
    }

    /// Render `index` in this form; this is also the copy-button text.
    pub(crate) fn render(self, index: u64) -> String {
        match self {
            Self::Raw => format!("0x{index:X}"),
            Self::Unix => index.to_string(),
            Self::Date => format_unix_date_utc(index),
        }
    }

    /// i18n key naming the current form, shown beside the value.
    pub(crate) const fn label_key(self) -> &'static str {
        match self {
            Self::Raw => "rollback_format_raw",
            Self::Unix => "rollback_format_unix",
            Self::Date => "rollback_format_date",
        }
    }

    /// Parse input in the form [`Self::render`] produces: `0x…` hex, decimal,
    /// or a UTC calendar day taken at midnight.
    pub(crate) fn parse(self, input: &str) -> Result<u64, String> {
        let trimmed = input.trim();
        match self {
            Self::Raw => {
                let digits = trimmed
                    .strip_prefix("0x")
                    .or_else(|| trimmed.strip_prefix("0X"))
                    .ok_or_else(|| "rollback_manual_error_prefix".to_string())?;
                u64::from_str_radix(digits, 16).map_err(|_| "rollback_manual_error_hex".to_string())
            }
            Self::Unix => trimmed
                .parse::<u64>()
                .map_err(|_| "rollback_manual_error_decimal".to_string()),
            Self::Date => {
                let bytes = trimmed.as_bytes();
                if trimmed.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
                    return Err("rollback_manual_error_date_shape".to_string());
                }
                let (year, rest) = trimmed.split_at(4);
                if rest.len() != 6 || !rest.starts_with('-') {
                    return Err("rollback_manual_error_date_shape".to_string());
                }
                let month = &rest[1..3];
                let day = &rest[4..6];
                let year: i32 = year
                    .parse()
                    .map_err(|_| "rollback_manual_error_date_value".to_string())?;
                let month: u32 = month
                    .parse()
                    .ok()
                    .filter(|month| (1..=12).contains(month))
                    .ok_or_else(|| "rollback_manual_error_date_value".to_string())?;
                let day: u32 = day
                    .parse()
                    .ok()
                    .filter(|day| (1..=31).contains(day))
                    .ok_or_else(|| "rollback_manual_error_date_value".to_string())?;

                let days_since_epoch = civil_from_days_ordinal(year, month, day)
                    .ok_or_else(|| "rollback_manual_error_date_value".to_string())?;
                let timestamp = days_since_epoch * 86_400;
                u64::try_from(timestamp).map_err(|_| "rollback_manual_error_date_value".to_string())
            }
        }
    }
}

/// Convert a proleptic Gregorian UTC date to days since the Unix epoch.
/// Returns `None` for impossible dates such as February 30.
pub(crate) fn civil_from_days_ordinal(year: i32, month: u32, day: u32) -> Option<i64> {
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
    Some(
        date.signed_duration_since(chrono::DateTime::UNIX_EPOCH.date_naive())
            .num_days(),
    )
}

/// Current Unix timestamp in whole seconds.
pub(crate) fn current_unix_timestamp() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

/// Rollback-protection answer for a model, or `""` when the model is
/// unknown.
///
/// `is_rollback_protected_model` treats every model except the unprotected
/// ones (TB322FC, TB324ZC) as protected, so an empty model would read "Yes"
/// instead of the em dash other fields show.
pub(crate) fn arb_from_model(model: &str) -> &'static str {
    if model.trim().is_empty() {
        ""
    } else if is_rollback_protected_model(model) {
        "arb_yes"
    } else {
        "arb_no"
    }
}

/// Full flash writes slot A and calls set_active_slot_a before reset.
pub(crate) const FLASH_TARGET_SLOT: Slot = Slot::A;

pub(crate) fn flash_target_partition(name: &str) -> String {
    format!("{name}{}", FLASH_TARGET_SLOT.suffix())
}

/// Unknown input falls back to slot A. That is a default, never evidence of
/// the active slot, and it is kept apart from `FLASH_TARGET_SLOT`.
pub(crate) fn active_slot_suffix(slot: Option<&str>) -> &'static str {
    match slot {
        Some(s) if s.eq_ignore_ascii_case("_b") || s.eq_ignore_ascii_case("b") => Slot::B.suffix(),
        _ => Slot::A.suffix(),
    }
}

/// Route device into EDL (Qualcomm 9008). Used by Flash and system-update Rescue.
/// Root, Unroot and KonaBess use the slot-aware transition, which checks the
/// Fastboot slot on the ADB hop or, when that hop is skipped, in EDL.
///
/// Already-EDL: no-op. Fastboot live: continue system boot, wait for ADB,
/// then `adb reboot edl`. ADB live: `adb reboot edl`. If ADB is not
/// usable, ask the user to reboot manually and wait for 9008.
///
/// `conn` is only a fallback: the body re-probes EDL → Fastboot → ADB because
/// a flow may reboot the device between worker spawn and this call, leaving
/// the captured `conn` stale.
pub(crate) fn transition_to_edl(conn: ConnectionStatus) -> std::result::Result<(), String> {
    ltbox_device::selection::ensure_unambiguous_target().map_err(|e| e.to_string())?;
    let live = probe_connection_for_edl().unwrap_or(conn);
    ensure_edl(live, "EDL").map_err(|()| ltbox_core::i18n::tr("err_edl_transition_failed"))
}

/// Quick EDL/Fastboot/ADB probe in that order. Returns `None` only when
/// every transport is silent (caller falls back to its captured conn).
pub(crate) fn probe_connection_for_edl() -> Option<ConnectionStatus> {
    if ltbox_device::edl::check_device() {
        return Some(ConnectionStatus::Edl);
    }
    if ltbox_device::fastboot::FastbootDevice::check_device() {
        return Some(ConnectionStatus::Fastboot);
    }
    let mut adb = ltbox_device::adb::AdbManager::new();
    match adb.check_device_state().ok().flatten() {
        Some("device" | "recovery") => Some(ConnectionStatus::Adb),
        Some("adb_server_blocking") => Some(ConnectionStatus::AdbServerBlocking),
        Some("unauthorized" | "authorizing") => Some(ConnectionStatus::AdbUnauthorized),
        Some("sideload") => Some(ConnectionStatus::AdbSideload),
        _ => None,
    }
}

/// Run `f` as a `Task<Message>` on a 64 MiB stack (`spawn_blocking` +
/// `run_heavy`) and send the result through `done`. A `run_heavy` panic or a
/// `spawn_blocking` join error is mapped through `fallback`.
pub(crate) fn task_heavy<T, F, G, D>(f: F, done: D, fallback: G) -> Task<Message>
where
    F: FnOnce() -> T + Send + 'static,
    G: FnOnce(String) -> T + Send + 'static,
    D: FnOnce(T) -> Message + Send + 'static,
    T: Send + 'static,
{
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || ltbox_core::runtime::run_heavy(f)).await {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => fallback(e),
                Err(_) => fallback("task panicked".to_string()),
            }
        },
        done,
    )
}

/// Run a fallible device worker as a `Task<Message>` on the 64 MiB stack and
/// hand its result to `done`. A worker panic arrives as `run_heavy`'s generic
/// `Err`; a lost blocking task as `err_task_failed`.
pub(crate) fn task_worker<T, F, D>(worker: F, done: D) -> Task<Message>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    D: FnOnce(Result<T, String>) -> Message + Send + 'static,
    T: Send + 'static,
{
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                ltbox_core::runtime::run_heavy(worker).and_then(|r| r)
            })
            .await
            .unwrap_or_else(|_| Err(ltbox_core::i18n::tr("err_task_failed")))
        },
        done,
    )
}

/// [`task_heavy`] for a worker whose result only ends the running operation:
/// `Ok` becomes [`Message::OperationDone`], `Err` [`Message::OperationError`].
pub(crate) fn task_operation<T, F, G>(f: F, fallback: G) -> Task<Message>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    G: FnOnce(String) -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    task_heavy(
        f,
        |result| match result {
            Ok(_) => Message::OperationDone,
            Err(e) => Message::OperationError(e),
        },
        fallback,
    )
}

/// Map a PTSTPD `MachineInfo`'s `SaleArea` to a flash region: `"CN"` → PRC,
/// JSON `null` → ROW, anything else (or missing) → `None` (can't infer).
pub(crate) fn region_from_salearea(
    info: &ltbox_core::lenovo_info::MachineInfo,
) -> Option<DeviceRegion> {
    match info.field("SaleArea") {
        ltbox_core::lenovo_info::FieldValue::Value(s) if s.eq_ignore_ascii_case("CN") => {
            Some(DeviceRegion::Prc)
        }
        ltbox_core::lenovo_info::FieldValue::Null => Some(DeviceRegion::Row),
        _ => None,
    }
}

/// Resolve the QFIL-firmware outcome for a serial (blocking; runs in the
/// worker). `cached` supplies MTM + SaleArea when already known; otherwise
/// machine info is fetched here. Non-CN `SaleArea` short-circuits to
/// [`QfilOutcome::Global`]; a CN device queries the official package.
pub(crate) fn resolve_qfil(
    serial: &str,
    cached: Option<(String, String)>,
) -> Result<QfilOutcome, String> {
    use ltbox_core::lenovo_info::FieldValue;
    let (mtm, area) = match cached {
        Some(t) => t,
        None => {
            let info =
                ltbox_core::lenovo_info::fetch_machine_info(serial).map_err(|e| e.to_string())?;
            let field = |k: &str| match info.field(k) {
                FieldValue::Value(s) => s,
                _ => String::new(),
            };
            (field("MTM"), field("SaleArea"))
        }
    };
    // Global (non-CN) devices have no PTSTPD flashing-machine entry.
    if !area.eq_ignore_ascii_case("CN") {
        return Ok(QfilOutcome::Global);
    }
    if mtm.trim().is_empty() {
        return Ok(QfilOutcome::NoPackage);
    }
    match ltbox_core::lenovo_qfil::fetch_qfil_package(&mtm).map_err(|e| e.to_string())? {
        Some(pkg) => Ok(QfilOutcome::Package(pkg)),
        None => Ok(QfilOutcome::NoPackage),
    }
}
