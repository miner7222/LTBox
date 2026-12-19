//! Root-wizard handler (family/mode/provider/version, confirm, exec).

use crate::*;
use iced::Task;
use ltbox_core::tr_args;

impl App {
    /// What to call this root run in the log.
    ///
    /// Family alone does not identify the route: Magisk and Magisk forks share
    /// a family but take different pipelines. The provider is set only where it
    /// means something (GKI and SKRoot have none), so append it when present.
    fn root_route_label(&self) -> String {
        let family = self
            .root
            .family
            .map(|f| self.t(f.label_key()).to_string())
            .unwrap_or_else(|| "?".to_string());
        match self
            .root
            .provider
            .map(|provider| self.t(provider.label_key()))
        {
            // A single-provider family carries the provider's own name.
            Some(provider) if provider != family => format!("{family} · {provider}"),
            _ => family,
        }
    }

    /// Start checks that run before a Root run begins: model support, a stale
    /// GKI pick and the loader. Sets the user-facing error and returns false on
    /// rejection.
    fn root_start_ready(&mut self) -> bool {
        if !ltbox_core::model::capabilities(&self.device.model).root {
            self.error_msg = Some(tr_args!(
                "model_unsupported",
                model = self.device.model.as_str()
            ));
            return false;
        }
        // Reject stale selections made before the model was identified.
        if !ltbox_core::model::capabilities(&self.device.model).gki_root && self.root.is_gki() {
            self.root.mode = None;
            self.root.step = RootStep::Mode; // Mode step
            self.error_msg = Some(tr_args!(
                "model_unsupported",
                model = self.device.model.as_str()
            ));
            return false;
        }
        self.validate_loader_path(&self.root.folder_path.clone())
            .is_ok()
    }

    /// Start a Root run. From Confirm the wizard moves to Exec only once the
    /// start checks pass; a rejected start leaves it on Confirm.
    fn start_root_exec(&mut self) -> Task<Message> {
        // Refuse while any op is live, including a held KSU probe
        // reservation; callers owning it release it first.
        if self.operation.is_running() {
            return Task::none();
        }
        if !self.root_start_ready() {
            return Task::none();
        }
        let family = self.root.family;
        let provider = self.root.provider;
        let local_ksu = if provider == Some(Provider::KernelSULocal) {
            match (
                &self.root.file_path,
                &self.root.ksuinit_path,
                &self.root.module_path,
            ) {
                (Some(apk), Some(init), Some(module)) => {
                    Some(ltbox_patch::root_pipeline::LocalKsuFiles {
                        manager_apk: apk.into(),
                        ksuinit: init.into(),
                        module: module.into(),
                    })
                }
                _ => return Task::none(),
            }
        } else {
            None
        };
        // Advance only now that every start check passed, so a rejected start stays
        // on Confirm instead of showing an Exec screen for a run that never began.
        if self.root.step == RootStep::Confirm {
            self.root.next();
        }
        let phases = self.begin_phased_op(View::Root, OperationPhaseKind::Root);
        self.error_msg = None;
        self.root.skroot_root_key = None;

        self.log_push(format!(
            "[Root] {}",
            tr_args!("log_op_starting", what = self.root_route_label())
        ));
        // Resolve the Magisk preinit device from /proc/self/mountinfo
        // while ADB is still up (it is gone once in EDL). The encryption
        // state gates `/data`: block/metadata-encrypted devices must not
        // get preinit on userdata.
        let preinit_device: String = if matches!(family, Some(Family::Magisk))
            && matches!(
                self.device.connection,
                ConnectionStatus::Adb | ConnectionStatus::AdbRecovery
            ) {
            let (mountinfo, encrypt_type) =
                if let Some(mut adb) = ltbox_device::adb::AdbManager::new_if_connected() {
                    let mi = adb.shell("cat /proc/self/mountinfo").unwrap_or_default();
                    let cs = adb.shell("getprop ro.crypto.state").unwrap_or_default();
                    let ct = adb.shell("getprop ro.crypto.type").unwrap_or_default();
                    let cme = adb
                        .shell("getprop ro.crypto.metadata.enabled")
                        .unwrap_or_default();
                    (
                        mi,
                        ltbox_patch::magisk::derive_encrypt_type(&cs, &ct, &cme).to_string(),
                    )
                } else {
                    (String::new(), String::from("file"))
                };
            if mountinfo.is_empty() {
                self.log_push(format!(
                    "[Magisk] {}",
                    ltbox_core::i18n::tr("log_magisk_preinit_adb_unavailable")
                ));
                String::new()
            } else {
                self.log_push(format!(
                    "[Magisk] {}",
                    tr_args!("log_magisk_crypto_state", encrypt_type = encrypt_type)
                ));
                match ltbox_patch::magisk::resolve_preinit_device(&mountinfo, &encrypt_type) {
                    Some(name) => {
                        self.log_push(format!(
                            "[Magisk] {}",
                            tr_args!("log_magisk_preinit_resolved", name = name)
                        ));
                        name
                    }
                    None => {
                        self.log_push(format!(
                            "[Magisk] {}",
                            ltbox_core::i18n::tr("log_magisk_preinit_none")
                        ));
                        String::new()
                    }
                }
            }
        } else {
            String::new()
        };
        let request = RootRequest {
            family,
            mode: self.root.mode,
            provider,
            version: self.root.version,
            file_path: self.root.file_path.clone(),
            local_ksu,
            gui_kernel_version: self.root.kernel_version.clone(),
            device_model: self.device.model.clone(),
            conn: self.device.connection,
            fw_folder: self.root.folder_path.clone(),
            kpm_paths: self
                .root
                .kpm_paths
                .iter()
                .map(std::path::PathBuf::from)
                .collect(),
            nightly_run_id: self.root.run_id.as_deref().and_then(|s| s.parse().ok()),
            release_tag: self.root.release_tag.clone(),
            preinit_device,
        };
        let ll = self.live_labels();

        task_worker(
            move || root_worker(request, ll, phases),
            |result| match result {
                Ok(result) => Message::Root(RootMsg::RootExecDone(result)),
                Err(e) => Message::OperationError(e),
            },
        )
    }

    pub(crate) fn update_root(&mut self, msg: RootMsg) -> Task<Message> {
        match msg {
            RootMsg::RootFamily(f) => {
                self.root.release_tag = None;
                self.root.release_request = None;
                self.root.release_popup_open = false;
                if !ltbox_core::model::capabilities(&self.device.model).root {
                    return Task::none();
                }
                self.root.family = Some(f);
                // A family with one provider has no Provider step to pick it on.
                self.root.provider = match f.providers() {
                    [only] => Some(*only),
                    _ => None,
                };
                self.root.mode = None;
                self.root.skroot_flavor = None;
                self.root.version = None;
                self.root.nightly_source = None;
                self.root.file_path = None;
                self.root.ksuinit_path = None;
                self.root.module_path = None;
                self.root.kernel_version = None;
                self.root.run_id = None;
                self.root.run_id_buffer.clear();
                Task::none()
            }
            RootMsg::RootProvider(p) => {
                self.root.release_tag = None;
                self.root.release_request = None;
                self.root.release_popup_open = false;
                self.root.provider = Some(p);
                self.root.run_id = None;
                self.root.run_id_buffer.clear();
                if matches!(p, Provider::MagiskForks | Provider::KernelSULocal) {
                    self.root.version = None;
                    self.root.nightly_source = None;
                }
                self.root.file_path = None;
                self.root.ksuinit_path = None;
                self.root.module_path = None;
                Task::none()
            }
            RootMsg::RootMode(m) => {
                if !ltbox_core::model::capabilities(&self.device.model).root {
                    return Task::none();
                }
                // Keep unsupported models gated at both selection and execution.
                if !ltbox_core::model::capabilities(&self.device.model).gki_root
                    && m == RootMode::Gki
                {
                    return Task::none();
                }
                self.root.mode = Some(m);
                self.root.file_path = None;
                self.root.ksuinit_path = None;
                self.root.module_path = None;
                self.root.kernel_version = None;
                Task::none()
            }
            RootMsg::RootSkrootFlavor(flavor) => {
                // Pro is shown but has no patch implementation; drop stale
                // messages so the wizard cannot enter that route.
                if flavor == SkrootFlavor::Pro {
                    return Task::none();
                }
                self.root.skroot_flavor = Some(flavor);
                Task::none()
            }
            RootMsg::RootVersion(v) => {
                self.root.release_tag = None;
                self.root.release_request = None;
                self.root.release_popup_open = false;
                self.root.version = Some(v);
                self.root.nightly_source = None;
                self.root.run_id = None;
                self.root.run_id_buffer.clear();
                Task::none()
            }
            RootMsg::RootNightlySource(s) => {
                self.root.release_popup_open = false;
                self.root.release_request = None;
                self.root.nightly_source = Some(s);
                match s {
                    NightlySource::AutoDetect => {
                        // Leaving ManualInput — drop the committed run ID.
                        self.root.run_id = None;
                        self.root.run_id_buffer.clear();
                    }
                    NightlySource::ManualInput => {
                        // Prefill from any previous commit so re-entry is painless.
                        self.root.run_id_buffer = self.root.run_id.clone().unwrap_or_default();
                        self.root.run_id_popup_open = true;
                    }
                }
                Task::none()
            }
            RootMsg::RootSelectKsuPayload(module) => {
                let spec = if module {
                    pickers::FilePickSpec::single().with_filter("Kernel module", &["ko"])
                } else {
                    pickers::FilePickSpec::single()
                };
                pickers::pick_file_for(spec, &self.recent_paths, move |path| {
                    Message::Root(RootMsg::RootKsuPayloadSelected(module, path))
                })
            }
            RootMsg::RootKsuPayloadSelected(module, path) => {
                if self.root.provider == Some(Provider::KernelSULocal)
                    && let Some(path) = path
                {
                    self.remember_recent(pickers::PickerKind::File, &path);
                    if module {
                        self.root.module_path = Some(path);
                    } else {
                        self.root.ksuinit_path = Some(path);
                    }
                }
                Task::none()
            }
            RootMsg::RootSelectFile => {
                self.picker_target = PickerTarget::RootFile;
                let spec = if self.root.is_gki() {
                    // GKI accepts an AnyKernel3 zip or a donor boot.img;
                    // `gki::patch_boot` branches on the extension.
                    pickers::FilePickSpec::single().with_filter("Kernel image", &["zip", "img"])
                } else {
                    pickers::FilePickSpec::single().with_filter("APK", &["apk"])
                };
                pickers::pick_file_for(spec, &self.recent_paths, Message::FileSelected)
            }
            RootMsg::RootSelectFolder => {
                // `folder_path` holds a single EDL loader file, not a folder.
                // Always the picker: arriving here after a remembered loader
                // would have skipped the step means the user wants to choose.
                self.pick_loader(|__v| Message::Root(RootMsg::RootLoaderChosen(__v)))
            }
            RootMsg::RootLoaderChosen(path) => {
                self.apply_loader_pick(path, |app, loader, err| {
                    app.root.folder_path = loader;
                    app.error_msg = err;
                });
                Task::none()
            }
            RootMsg::RootNext => {
                // A Next deferred behind a device poll can replay after the
                // wizard was reset; the footer only offers it when this holds.
                if !self.root.can_next() {
                    return Task::none();
                }
                if (self.root.step == RootStep::Version
                    && self.root.version == Some(VerChoice::Stable)
                    || self.root.step == RootStep::NightlySource
                        && self.root.nightly_source == Some(NightlySource::AutoDetect))
                    && !self.root.is_local()
                    && !self.root.is_gki()
                {
                    if self.root.release_request.is_some() {
                        return Task::none();
                    }
                    let Some(provider) = self.root.provider else {
                        return Task::none();
                    };
                    use ltbox_patch::root_pipeline::{RootProvider, provider_repo};
                    let provider = match provider {
                        Provider::Magisk => RootProvider::Magisk,
                        Provider::MagiskForks => RootProvider::MagiskFork,
                        Provider::KernelSULocal => RootProvider::KernelSULocal,
                        Provider::KernelSU => RootProvider::KernelSU,
                        Provider::KernelSUNext => RootProvider::KernelSUNext,
                        Provider::BakaSU => RootProvider::BakaSU,
                        Provider::APatch => RootProvider::APatch,
                    };
                    let nightly = self.root.step == RootStep::NightlySource;
                    let Some(repo) = provider_repo(provider) else {
                        return Task::none();
                    };
                    let request = std::time::Instant::now();
                    self.root.release_popup_open = true;
                    self.root.release_request = Some(request);
                    self.root.releases.clear();
                    self.root.release_selection = None;
                    self.root.release_error = None;
                    return task_heavy(
                        move || {
                            ltbox_core::github::GitHubClient::new(repo)
                                .and_then(|client| {
                                    let client = client.without_cache().with_relay();
                                    if nightly {
                                        let (workflow, branch) =
                                            ltbox_patch::root_pipeline::provider_workflow(provider)
                                                .ok_or_else(|| {
                                                    ltbox_core::LtboxError::Config(
                                                        "No nightly workflow".into(),
                                                    )
                                                })?;
                                        client.recent_available_runs_matching(
                                            workflow,
                                            branch,
                                            |artifacts| {
                                                ltbox_patch::root_pipeline::provider_has_nightly_manager(provider, artifacts)
                                            },
                                        )
                                    } else {
                                        client.recent_published_releases()
                                    }
                                })
                                .map_err(|e| e.to_string())
                        },
                        move |result| Message::Root(RootMsg::RootReleasesLoaded(request, result)),
                        |e| Err(e.to_string()),
                    );
                }
                if self.root.step == RootStep::Confirm {
                    if self.root.needs_ksu_lkm_kernel_version() {
                        // Reserve the busy op before the blocking ADB probe so other
                        // starts cannot race it and a late `RootKernelVersionProbeDone`
                        // cannot launch over a different operation. Silent (empty
                        // steps) to tell it apart from a phased Root exec.
                        if self.operation.is_running() {
                            return Task::none();
                        }
                        self.begin_silent_op(View::Root);
                        // Blocking ADB probe runs on the heavy pool so a slow device
                        // cannot freeze the UI; continues in `RootKernelVersionProbeDone`.
                        return task_heavy(
                            || {
                                ltbox_device::adb::AdbManager::new_if_connected().and_then(
                                    |mut adb| {
                                        adb.get_kernel_version().ok().flatten().and_then(|kv| {
                                            ltbox_patch::root_pipeline::ksu_kernel_summary(&kv)
                                        })
                                    },
                                )
                            },
                            |__v| Message::Root(RootMsg::RootKernelVersionProbeDone(__v)),
                            |_e| None,
                        );
                    }
                    if self.operation.is_running() {
                        return Task::none();
                    }
                    return self.update(Message::Root(RootMsg::RootExecStart));
                }
                self.root.next();
                // Skip the loader step when the model has a usable remembered
                // loader; Back still lands on it.
                if self.root.step == RootStep::Folder
                    && self.root.folder_path.is_none()
                    && let Some(path) = self.remembered_loader_for_model()
                {
                    self.root.folder_path = Some(path);
                    self.root.next();
                }
                Task::none()
            }
            RootMsg::RootBack => {
                self.root.release_request = None;
                self.root.release_popup_open = false;
                self.root.back();
                Task::none()
            }
            RootMsg::RootReleasesLoaded(request, result) => {
                if self.root.release_request != Some(request) || !self.root.release_popup_open {
                    return Task::none();
                }
                self.root.release_request = None;
                match result {
                    Ok(releases) => {
                        self.root.release_selection = (!releases.is_empty()).then_some(0);
                        self.root.releases = releases;
                    }
                    Err(error) => self.root.release_error = Some(error),
                }
                Task::none()
            }
            RootMsg::RootReleaseSelect(index) => {
                if self.root.release_popup_open && index < self.root.releases.len() {
                    self.root.release_selection = Some(index);
                }
                Task::none()
            }
            RootMsg::RootReleaseCancel => {
                self.root.release_popup_open = false;
                self.root.release_request = None;
                Task::none()
            }
            RootMsg::RootReleaseConfirm => {
                if !self.root.release_popup_open
                    || !(self.root.step == RootStep::Version
                        && self.root.version == Some(VerChoice::Stable)
                        || self.root.step == RootStep::NightlySource
                            && self.root.nightly_source == Some(NightlySource::AutoDetect))
                {
                    return Task::none();
                }
                let Some(release) = self
                    .root
                    .release_selection
                    .and_then(|i| self.root.releases.get(i))
                else {
                    return Task::none();
                };
                if let Some(run_id) = release.run_id {
                    self.root.run_id = Some(run_id.to_string());
                } else {
                    self.root.release_tag = Some(release.tag.clone());
                }
                self.root.release_popup_open = false;
                self.root.next();
                if self.root.step == RootStep::Folder
                    && self.root.folder_path.is_none()
                    && let Some(path) = self.remembered_loader_for_model()
                {
                    self.root.folder_path = Some(path);
                    self.root.next();
                }
                Task::none()
            }
            RootMsg::RootSelectKpm => {
                // Multi-select; paths merge into the list, deduplicated.
                let spec = pickers::FilePickSpec::multi().with_filter("KPM modules", &["kpm"]);
                pickers::pick_files_for(spec, &self.recent_paths, |__v| {
                    Message::Root(RootMsg::RootKpmSelected(__v))
                })
            }
            RootMsg::RootKpmSelected(paths) => {
                if let Some(paths) = paths {
                    for p in paths {
                        self.remember_recent(pickers::PickerKind::File, &p);
                        if !self.root.kpm_paths.iter().any(|existing| existing == &p) {
                            self.root.kpm_paths.push(p);
                        }
                    }
                }
                Task::none()
            }
            RootMsg::RootKpmRemove(path) => {
                self.root.kpm_paths.retain(|p| p != &path);
                Task::none()
            }
            RootMsg::RootRunIdInput(text) => {
                // GH Actions run IDs are 10 digits; cap at 12 for headroom.
                let filtered: String = text
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .take(12)
                    .collect();
                self.root.run_id_buffer = filtered;
                Task::none()
            }
            RootMsg::RootRunIdConfirm => {
                let id = self.root.run_id_buffer.trim().to_string();
                if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
                    self.error_msg = Some(self.t("nightly_manual_invalid").to_string());
                    return Task::none();
                }
                self.root.run_id = Some(id);
                self.root.run_id_popup_open = false;
                self.error_msg = None;
                Task::none()
            }
            RootMsg::RootRunIdCancel => {
                self.root.run_id_buffer.clear();
                self.root.run_id_popup_open = false;
                // Roll back NightlySource so the step gate forces a re-pick.
                if self.root.run_id.is_none() {
                    self.root.nightly_source = None;
                }
                Task::none()
            }
            RootMsg::RootKernelVersionInput(text) => {
                let filtered: String = text
                    .chars()
                    // A full release (`6.18.32-android17-5`) is accepted: a KMI split by
                    // generation cannot be matched from `6.18` alone.
                    .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
                    .take(64)
                    .collect();
                self.root.kernel_version_buffer = filtered;
                Task::none()
            }
            RootMsg::RootKernelVersionConfirm => {
                let input = self.root.kernel_version_buffer.trim();
                let Some(kv) = ltbox_patch::root_pipeline::ksu_kernel_summary(input) else {
                    self.error_msg = Some(self.t("root_kernel_version_invalid").to_string());
                    return Task::none();
                };
                self.root.kernel_version = Some(kv);
                self.root.kernel_version_manual = true;
                self.root.kernel_version_buffer.clear();
                self.root.kernel_version_popup_open = false;
                self.error_msg = None;
                // Stay on Confirm so the summary shows the typed value; the next
                // Start skips the probe because the version is now set.
                Task::none()
            }
            RootMsg::RootKernelVersionCancel => {
                self.root.kernel_version_buffer.clear();
                self.root.kernel_version_popup_open = false;
                Task::none()
            }
            RootMsg::RootKernelVersionProbeDone(detected) => {
                // Continue only while this probe still owns the silent Root busy
                // reservation; a phased Root exec, cleared busy flag or different
                // view means the result is stale.
                let probe_still_ours = self.operation.is_running()
                    && self.operation.view() == Some(View::Root)
                    && self.operation.steps.is_empty();
                if !probe_still_ours {
                    return Task::none();
                }
                // The user may have gone Back off step 6; release the reservation
                // and drop the result if the gate no longer applies.
                if self.root.step != RootStep::Confirm || !self.root.needs_ksu_lkm_kernel_version()
                {
                    self.end_silent_op();
                    return Task::none();
                }
                if let Some(kv) = detected {
                    self.root.kernel_version = Some(kv);
                    self.root.kernel_version_manual = false;
                    // Release before the start's begin_phased_op so busy
                    // ownership does not nest.
                    self.end_silent_op();
                    return self.update(Message::Root(RootMsg::RootExecStart));
                }
                self.end_silent_op();
                self.root.kernel_version_buffer =
                    self.root.kernel_version.clone().unwrap_or_default();
                self.root.kernel_version_popup_open = true;
                Task::none()
            }
            RootMsg::RootExecStart => self.start_root_exec(),
            RootMsg::CopySkrootKey => self
                .root
                .skroot_root_key
                .clone()
                .map(iced::clipboard::write)
                .unwrap_or_else(Task::none),
            RootMsg::RootExecDone(result) => {
                self.root.skroot_root_key = result.skroot_root_key;
                self.flush_exec_done_log();
                self.end_op();
                Task::none()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::*;

    #[test]
    fn apatch_family_advances_without_superkey() {
        for version in [VerChoice::Stable, VerChoice::Nightly] {
            let mut app = App {
                root: RootWizard {
                    step: RootStep::Kpm,
                    family: Some(Family::APatch),
                    version: Some(version),
                    folder_path: Some("selected-loader".into()),
                    ..RootWizard::default()
                },
                ..App::default()
            };
            for provider in [Provider::APatch, Provider::APatch] {
                let _ = app.update_root(RootMsg::RootProvider(provider));
                app.root.step = RootStep::Kpm;
                let _ = app.update_root(RootMsg::RootNext);
                assert_eq!(app.root.step, RootStep::Folder);
                let _ = app.update_root(RootMsg::RootBack);
                assert_eq!(app.root.step, RootStep::Kpm);
                let _ = app.update_root(RootMsg::RootNext);
                assert_eq!(app.root.step, RootStep::Folder);
            }
        }
    }

    #[test]
    fn apatch_family_goes_straight_to_the_release_channel() {
        let mut app = App::default();
        let _ = app.update_root(RootMsg::RootFamily(Family::APatch));
        assert_eq!(app.root.provider, Some(Provider::APatch));
        assert!(!app.root.steps().contains(&RootStep::Provider));
        let _ = app.update_root(RootMsg::RootNext);
        assert_eq!(app.root.step, RootStep::Version);
        let _ = app.update_root(RootMsg::RootBack);
        assert_eq!(app.root.step, RootStep::Family);
        // Families with a real choice still leave it to the Provider step.
        let _ = app.update_root(RootMsg::RootFamily(Family::Magisk));
        assert_eq!(app.root.provider, None);
        let _ = app.update_root(RootMsg::RootNext);
        assert_eq!(app.root.step, RootStep::Provider);
    }

    #[test]
    fn bakasu_keeps_release_channel_when_switching_provider() {
        let mut app = App::default();
        app.root.version = Some(VerChoice::Stable);
        let _ = app.update_root(RootMsg::RootProvider(Provider::BakaSU));
        assert_eq!(app.root.version, Some(VerChoice::Stable));
    }

    #[test]
    fn nightly_auto_opens_picker_and_pins_selected_run() {
        let mut app = App {
            root: RootWizard {
                step: RootStep::NightlySource,
                family: Some(Family::KernelSU),
                mode: Some(RootMode::Lkm),
                provider: Some(Provider::KernelSUNext),
                version: Some(VerChoice::Nightly),
                nightly_source: Some(NightlySource::AutoDetect),
                ..RootWizard::default()
            },
            ..App::default()
        };
        let _ = app.update_root(RootMsg::RootNext);
        let request = app.root.release_request.unwrap();
        assert_eq!(app.root.step, RootStep::NightlySource);
        // A transport/API error must remain distinct from a successful empty response.
        let _ = app.update_root(RootMsg::RootReleasesLoaded(
            request,
            Err("GitHub API 503".into()),
        ));
        assert_eq!(app.root.release_error.as_deref(), Some("GitHub API 503"));
        assert!(app.root.release_selection.is_none());
        let _ = app.update_root(RootMsg::RootReleaseConfirm);
        assert_eq!(app.root.step, RootStep::NightlySource);
        let _ = app.update_root(RootMsg::RootNext);
        assert!(app.root.release_error.is_none());
        let retry_request = app.root.release_request.unwrap();
        let _ = app.update_root(RootMsg::RootNext);
        assert_eq!(app.root.release_request, Some(retry_request));
        // An old worker cannot overwrite the retry result.
        let _ = app.update_root(RootMsg::RootReleasesLoaded(request, Err("stale".into())));
        assert!(app.root.release_error.is_none());
        let _ = app.update_root(RootMsg::RootReleasesLoaded(retry_request, Ok(Vec::new())));
        assert!(app.root.release_error.is_none());
        let _ = app.update_root(RootMsg::RootReleaseConfirm);
        assert_eq!(app.root.step, RootStep::NightlySource);
        let _ = app.update_root(RootMsg::RootNext);
        let request = app.root.release_request.unwrap();
        let _ = app.update_root(RootMsg::RootReleasesLoaded(
            request,
            Ok(vec![ltbox_core::github::PublishedRelease {
                tag: "123".into(),
                run_id: Some(123),
                prerelease: false,
                published_at: "2026-09-14T00:00:00Z".into(),
            }]),
        ));
        let _ = app.update_root(RootMsg::RootReleaseConfirm);
        assert_eq!(app.root.run_id.as_deref(), Some("123"));
        assert_eq!(app.root.step, RootStep::Folder);
        let _ = app.update_root(RootMsg::RootProvider(Provider::KernelSULocal));
        assert!(app.root.run_id.is_none());
        assert!(!app.root.needs_ksu_lkm_kernel_version());
        app.root.step = RootStep::Version;
        app.root.file_path = Some("manager.apk".into());
        assert!(!app.root.can_next());
        app.root.ksuinit_path = Some("ksuinit".into());
        app.root.module_path = Some("kernelsu.ko".into());
        assert!(app.root.can_next());
        app.root.next();
        assert_eq!(app.root.step, RootStep::Folder);
        app.root.back();
        assert_eq!(app.root.step, RootStep::Version);
    }

    #[test]
    fn stable_next_requires_a_published_release_and_pins_the_selection() {
        let mut app = App {
            root: RootWizard {
                step: RootStep::Version,
                family: Some(Family::Magisk),
                mode: Some(RootMode::Lkm),
                provider: Some(Provider::Magisk),
                version: Some(VerChoice::Stable),
                ..RootWizard::default()
            },
            ..App::default()
        };

        let _ = app.update_root(RootMsg::RootNext);
        let request = app.root.release_request.expect("release request");
        assert!(app.root.release_popup_open);
        assert_eq!(app.root.step, RootStep::Version);

        let _ = app.update_root(RootMsg::RootReleasesLoaded(
            request,
            Ok(vec![
                ltbox_core::github::PublishedRelease {
                    run_id: None,
                    tag: "v2.0.0-rc1".into(),
                    prerelease: true,
                    published_at: "2026-09-01T00:00:00Z".into(),
                },
                ltbox_core::github::PublishedRelease {
                    run_id: None,
                    tag: "v1.9.0".into(),
                    prerelease: false,
                    published_at: "2026-08-01T00:00:00Z".into(),
                },
            ]),
        ));
        assert_eq!(app.root.release_selection, Some(0));

        let _ = app.update_root(RootMsg::RootReleaseSelect(1));
        let _ = app.update_root(RootMsg::RootReleaseConfirm);
        assert_eq!(app.root.release_tag.as_deref(), Some("v1.9.0"));
        assert_eq!(app.root.step, RootStep::Folder);
        assert!(!app.root.release_popup_open);
    }

    #[test]
    fn unsupported_model_messages_cannot_start_operations() {
        for model in ["TB376FC", "TB390FU", "TB391FC"] {
            let mut app = App::default();
            app.device.model = model.into();
            let _ = app.update_root(RootMsg::RootFamily(Family::Magisk));
            assert!(app.root.family.is_none());
            let _ = app.update_root(RootMsg::RootExecStart);
            assert!(!app.operation.is_running());
            assert_eq!(
                app.error_msg,
                Some(tr_args!("model_unsupported", model = model))
            );
            app.error_msg = None;
            let _ = app.update_unroot(UnrootMsg::UnrootExecStart);
            assert!(!app.operation.is_running());
            assert!(app.error_msg.is_some());
            app.error_msg = None;
            let _ = app.update_konabess(KonaBessMsg::KonaBessNext);
            assert!(!app.operation.is_running());
            assert_eq!(app.konabess.step, KonaBessStep::Loader);
            assert!(app.error_msg.is_some());
        }
        for model in ["TB323FU", "TB324ZC"] {
            let mut app = App::default();
            app.device.model = model.into();
            let _ = app.update_root(RootMsg::RootMode(RootMode::Gki));
            assert_eq!(app.root.mode, Some(RootMode::Gki));
        }
    }

    fn ksu_lkm_confirm_wizard() -> RootWizard {
        RootWizard {
            family: Some(Family::KernelSU),
            mode: Some(RootMode::Lkm),
            provider: Some(Provider::KernelSU),
            version: Some(VerChoice::Stable),
            step: RootStep::Confirm,
            ..RootWizard::default()
        }
    }

    #[test]
    fn root_next_reserves_silent_busy_before_ksu_probe() {
        let mut app = App {
            root: ksu_lkm_confirm_wizard(),
            ..App::default()
        };
        assert!(!app.operation.is_running());
        let _task = app.update_root(RootMsg::RootNext);
        assert!(
            app.operation.is_running(),
            "probe must reserve busy before blocking ADB work"
        );
        assert_eq!(app.operation.view(), Some(View::Root));
        assert!(
            app.operation.steps.is_empty(),
            "probe uses silent busy so it stays distinct from phased root"
        );
    }

    #[test]
    fn root_next_skips_ksu_probe_when_already_busy() {
        let mut app = App {
            operation: OperationExecution::fixture(true, Some(View::Flash), Vec::new(), 0, None),
            root: ksu_lkm_confirm_wizard(),
            ..App::default()
        };
        let _task = app.update_root(RootMsg::RootNext);
        assert!(app.operation.is_running());
        assert_eq!(
            app.operation.view(),
            Some(View::Flash),
            "must not steal another op's busy reservation for the probe"
        );
    }

    #[test]
    fn ksu_probe_done_ignores_when_busy_reservation_lost() {
        let mut app = App {
            operation: OperationExecution::fixture(false, None, Vec::new(), 0, None),
            root: ksu_lkm_confirm_wizard(),
            ..App::default()
        };
        let _task = app.update_root(RootMsg::RootKernelVersionProbeDone(Some("6.1".to_string())));
        assert!(!app.operation.is_running());
        assert!(app.root.kernel_version.is_none());
        assert_eq!(app.root.step, RootStep::Confirm);
        assert!(!app.root.kernel_version_popup_open);
    }

    #[test]
    fn ksu_probe_done_ignores_phased_root_busy_overlap() {
        // A late probe callback must not clear or hijack a live phased root.
        let mut app = App {
            operation: OperationExecution::fixture(
                true,
                Some(View::Root),
                vec![
                    OpStep {
                        label: "Patch".to_string(),
                    },
                    OpStep {
                        label: "Flash".to_string(),
                    },
                ],
                0,
                None,
            ),
            root: {
                let mut w = ksu_lkm_confirm_wizard();
                w.step = RootStep::Flash;
                w.kernel_version = Some("6.1".to_string());
                w
            },
            ..App::default()
        };
        let _task = app.update_root(RootMsg::RootKernelVersionProbeDone(Some("6.6".to_string())));
        assert!(app.operation.is_running());
        assert_eq!(app.operation.view(), Some(View::Root));
        assert_eq!(app.operation.steps.len(), 2);
        assert_eq!(app.root.kernel_version.as_deref(), Some("6.1"));
        assert_eq!(app.root.step, RootStep::Flash);
    }

    #[test]
    fn ksu_probe_done_releases_busy_when_wizard_left_gate() {
        let mut app = App {
            operation: OperationExecution::fixture(true, Some(View::Root), Vec::new(), 0, None),
            root: {
                let mut w = ksu_lkm_confirm_wizard();
                w.step = RootStep::Folder; // user backed out during probe
                w
            },
            ..App::default()
        };
        let _task = app.update_root(RootMsg::RootKernelVersionProbeDone(Some("6.1".to_string())));
        assert!(!app.operation.is_running());
        assert_eq!(app.operation.view(), None);
        assert!(app.root.kernel_version.is_none());
        assert_eq!(app.root.step, RootStep::Folder);
    }

    #[test]
    fn ksu_probe_done_opens_manual_popup_and_releases_busy() {
        let mut app = App {
            operation: OperationExecution::fixture(true, Some(View::Root), Vec::new(), 0, None),
            root: ksu_lkm_confirm_wizard(),
            ..App::default()
        };
        let _task = app.update_root(RootMsg::RootKernelVersionProbeDone(None));
        assert!(!app.operation.is_running());
        assert_eq!(app.operation.view(), None);
        assert!(app.root.kernel_version_popup_open);
        assert!(app.root.kernel_version.is_none());
        assert_eq!(app.root.step, RootStep::Confirm);
    }

    #[test]
    fn a_typed_full_kernel_release_keeps_its_kmi_generation() {
        let mut app = App {
            root: ksu_lkm_confirm_wizard(),
            ..App::default()
        };
        let _task = app.update_root(RootMsg::RootKernelVersionInput(
            " 6.18.32-android17-5-g0123456789ab ".to_string(),
        ));
        let _task = app.update_root(RootMsg::RootKernelVersionConfirm);
        assert_eq!(app.root.kernel_version.as_deref(), Some("6.18-android17-5"));
        let _task = app.update_root(RootMsg::RootKernelVersionInput("6.1".to_string()));
        let _task = app.update_root(RootMsg::RootKernelVersionConfirm);
        assert_eq!(app.root.kernel_version.as_deref(), Some("6.1"));
    }

    #[test]
    fn ksu_probe_done_detected_releases_probe_busy_before_exec() {
        // A missing loader makes RootExecStart fail before begin_phased_op,
        // proving the probe reservation was released.
        let mut app = App {
            operation: OperationExecution::fixture(true, Some(View::Root), Vec::new(), 0, None),
            root: {
                let mut w = ksu_lkm_confirm_wizard();
                w.folder_path = None;
                w
            },
            ..App::default()
        };
        let _task = app.update_root(RootMsg::RootKernelVersionProbeDone(Some("6.1".to_string())));
        assert_eq!(app.root.kernel_version.as_deref(), Some("6.1"));
        // The rejected start must not leave the Exec screen showing.
        assert_eq!(app.root.step, RootStep::Confirm);
        assert!(!app.operation.is_running());
        assert_eq!(app.operation.view(), None);
        assert!(app.error_msg.is_some());
    }

    #[test]
    fn rejected_root_start_stays_on_confirm() {
        // A missing loader rejects the start; Confirm must stay on screen.
        let mut app = App {
            root: {
                let mut w = ksu_lkm_confirm_wizard();
                w.kernel_version = Some("6.1".to_string());
                w.folder_path = None;
                w
            },
            ..App::default()
        };
        let _task = app.update_root(RootMsg::RootNext);
        assert_eq!(app.root.step, RootStep::Confirm);
        assert!(!app.operation.is_running());
        assert!(app.error_msg.is_some());
    }

    #[test]
    fn accepted_root_start_moves_to_exec() {
        let dir = tempfile::tempdir().unwrap();
        let loader = dir.path().join("xbl_s_devprg_ns.melf");
        std::fs::write(&loader, b"loader").unwrap();
        let mut app = App {
            root: {
                let mut w = ksu_lkm_confirm_wizard();
                w.kernel_version = Some("6.1".to_string());
                w.folder_path = Some(loader.to_string_lossy().into_owned());
                w
            },
            ..App::default()
        };
        let _task = app.update_root(RootMsg::RootNext);
        assert_eq!(app.root.step, RootStep::Flash);
        assert!(app.operation.is_running());
    }

    #[test]
    fn root_exec_start_refuses_while_busy() {
        let mut app = App {
            operation: OperationExecution::fixture(true, Some(View::Flash), Vec::new(), 0, None),
            root: {
                let mut w = ksu_lkm_confirm_wizard();
                w.kernel_version = Some("6.1".to_string());
                w.folder_path = Some("C:/no/such/loader.melf".to_string());
                w.step = RootStep::Flash;
                w
            },
            ..App::default()
        };
        let _task = app.update_root(RootMsg::RootExecStart);
        assert!(app.operation.is_running());
        assert_eq!(app.operation.view(), Some(View::Flash));
        // Must not have started a root op or clobbered the foreign reservation.
        assert!(app.operation.steps.is_empty());
    }

    #[test]
    fn root_route_label_separates_the_two_magisk_routes() {
        let label = |provider| {
            App {
                root: RootWizard {
                    family: Some(Family::Magisk),
                    provider,
                    ..RootWizard::default()
                },
                ..App::default()
            }
            .root_route_label()
        };
        // Magisk and Magisk Forks must label differently so a log report
        // identifies the route.
        assert_ne!(
            label(Some(Provider::Magisk)),
            label(Some(Provider::MagiskForks))
        );
        assert!(
            label(Some(Provider::MagiskForks))
                .contains(ltbox_core::i18n::tr("provider_magisk_forks").as_str())
        );
        // With no provider (as on GKI / SKRoot) the family stands alone.
        assert_eq!(label(None), ltbox_core::i18n::tr("family_magisk"));
    }
}
