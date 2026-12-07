//! Dashboard lookups: device info, OTA and QFIL popups.

use super::*;

impl App {
    pub(super) fn device_info_open(&mut self) -> Task<Message> {
        self.queries.cancel_lookup(LookupKind::Info);
        let serial = self.device.serial.trim().to_string();
        if serial.is_empty() {
            return Task::none();
        }
        if self.queries.info_cache.contains_key(&serial) {
            self.device_info_popup = Some((serial, DeviceInfoState::Ready));
            return Task::none();
        }
        self.spawn_device_info_fetch(serial)
    }

    /// Show the popup as loading and fetch `serial`'s machine info. The result
    /// arrives as `Message::DeviceInfoFetched`.
    fn spawn_device_info_fetch(&mut self, serial: String) -> Task<Message> {
        self.device_info_popup = Some((serial.clone(), DeviceInfoState::Loading));
        let task = task_heavy(
            move || {
                let result =
                    ltbox_core::lenovo_info::fetch_machine_info(&serial).map_err(|e| e.to_string());
                (serial, result)
            },
            |(s, r)| Message::DeviceInfoFetched(s, r),
            |e| (String::new(), Err(e)),
        );
        self.queries.track_lookup(LookupKind::Info, task)
    }

    pub(super) fn device_info_fetched(
        &mut self,
        serial: String,
        result: Result<ltbox_core::lenovo_info::MachineInfo, String>,
    ) -> Task<Message> {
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
        Task::none()
    }

    pub(super) fn device_info_retry(&mut self) -> Task<Message> {
        let Some((serial, _)) = self.device_info_popup.clone() else {
            return Task::none();
        };
        self.spawn_device_info_fetch(serial)
    }

    pub(super) fn ota_open(&mut self) -> Task<Message> {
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
        self.spawn_ota_fetch(serial, firmware_id)
    }

    /// Show the popup as loading and query the OTA server. The result arrives
    /// as `Message::OtaFetched`, keyed by the pair it was started for.
    fn spawn_ota_fetch(&mut self, serial: String, firmware_id: String) -> Task<Message> {
        self.ota_popup = Some((serial.clone(), firmware_id.clone(), OtaPopupState::Loading));
        let s = serial.clone();
        let f = firmware_id.clone();
        let task = task_heavy(
            move || {
                let result = ltbox_core::lenovo_ota::fetch_ota(&s, &f).map_err(|e| e.to_string());
                (s, f, result)
            },
            |(s, f, r)| Message::OtaFetched(s, f, r),
            move |e| (serial, firmware_id, Err(e)),
        );
        self.queries.track_lookup(LookupKind::Ota, task)
    }

    pub(super) fn ota_fetched(
        &mut self,
        serial: String,
        firmware_id: String,
        result: Result<Option<ltbox_core::lenovo_ota::OtaUpdate>, String>,
    ) -> Task<Message> {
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
        Task::none()
    }

    pub(super) fn ota_retry(&mut self) -> Task<Message> {
        let Some((serial, firmware_id, _)) = self.ota_popup.clone() else {
            return Task::none();
        };
        self.spawn_ota_fetch(serial, firmware_id)
    }

    pub(super) fn qfil_open(&mut self) -> Task<Message> {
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
        self.spawn_qfil_fetch(serial)
    }

    pub(super) fn qfil_fetched(
        &mut self,
        serial: String,
        result: Result<QfilOutcome, String>,
    ) -> Task<Message> {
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
        Task::none()
    }

    pub(super) fn qfil_retry(&mut self) -> Task<Message> {
        let Some((serial, _)) = self.qfil_popup.clone() else {
            return Task::none();
        };
        self.qfil_popup = Some((serial.clone(), QfilPopupState::Loading));
        self.spawn_qfil_fetch(serial)
    }
}
