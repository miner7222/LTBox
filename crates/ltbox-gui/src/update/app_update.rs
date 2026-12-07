//! Self-update and driver installation.

use super::*;

impl App {
    pub(super) fn open_update_dialog(&mut self) -> Task<Message> {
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
        Task::none()
    }

    pub(super) fn install_self_update(&mut self) -> Task<Message> {
        if !self.can_install_self_update() {
            return Task::none();
        }
        let Some(release) = self.update_available.as_ref() else {
            return Task::none();
        };
        let tag = release.tag.clone();
        self.operation.start(None, OperationKind::SelfUpdate, None);
        self.operation.direct_update = DirectUpdateState::Updating;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || self_update::install_release_and_restart(tag))
                    .await
                    .unwrap_or_else(|_| {
                        Err(SelfUpdateFailure {
                            kind: SelfUpdateFailureKind::Swap,
                            detail: ltbox_core::i18n::tr("err_task_panicked"),
                        })
                    })
            },
            Message::SelfUpdateFinished,
        )
    }

    pub(super) fn self_update_finished(
        &mut self,
        result: Result<(), SelfUpdateFailure>,
    ) -> Task<Message> {
        if self.operation.direct_update != DirectUpdateState::Updating {
            return Task::none();
        }
        match result {
            Ok(()) => {
                self.operation.direct_update = DirectUpdateState::Restarting;
                return self.exit_after_update_soon();
            }
            Err(error) => {
                self.operation.finish(false);
                self.operation.direct_update = DirectUpdateState::Failed(error);
            }
        }
        Task::none()
    }

    /// Deliver `ExitAfterUpdate` shortly, bound to the running operation so a
    /// stale one is discarded.
    fn exit_after_update_soon(&self) -> Task<Message> {
        let id = self.operation.id();
        Task::perform(
            async {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            },
            move |_| match id {
                Some(id) => Message::OperationEvent(id, Box::new(Message::ExitAfterUpdate)),
                None => Message::ExitAfterUpdate,
            },
        )
    }

    pub(super) fn exit_after_update(&mut self) -> Task<Message> {
        if self.operation.direct_update != DirectUpdateState::Restarting {
            return Task::none();
        }
        if !self.can_exit_after_self_update() {
            // Defensive: keep processing completion messages until the
            // existing operation has released the device/resources.
            return self.exit_after_update_soon();
        }
        iced::exit()
    }

    pub(super) fn install_drivers(&mut self) -> Task<Message> {
        if self.installing_drivers {
            return Task::none();
        }
        self.installing_drivers = true;
        self.log_push(format!("[Driver] {}", self.t("live_driver_starting")));
        Task::perform(
            async {
                tokio::task::spawn_blocking(|| match ltbox_device::driver::download_and_install() {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        live_tr!("Driver", "live_driver_failed", error = e.to_string());
                        Err(format!("{e}"))
                    }
                })
                .await
                .unwrap_or_else(|_| Err(ltbox_core::i18n::tr("err_task_panicked")))
            },
            Message::InstallDriversDone,
        )
    }

    pub(super) fn install_drivers_done(&mut self, result: Result<(), String>) -> Task<Message> {
        self.installing_drivers = false;
        // Drain pending sink/tap lines so the worker's `live_driver_install_finished`
        // line lands before the banner re-check; the worker already logged its
        // completion line, so push no second one.
        let _ = self.drain_pending_log_streams();
        match result {
            Ok(()) => {
                // The driver is now at the latest release: drop any update banner. The
                // presence re-check below clears the missing-driver banner.
                self.driver_update = None;
                self.driver_restart_recommended = true;
                return Task::perform(
                    async {
                        tokio::task::spawn_blocking(ltbox_device::driver::check_required_drivers)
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
        Task::none()
    }
}
