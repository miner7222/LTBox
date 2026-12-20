use crate::*;
use iced::Task;
use ltbox_core::tr_args;

impl App {
    pub(crate) fn update_simple_flash(&mut self, msg: SimpleFlashMsg) -> Task<Message> {
        match msg {
            SimpleFlashMsg::SimpleFlashNext => {
                match self.simple_flash.step {
                    // Source → Confirm once a firmware folder is selected.
                    SimpleFlashStep::Source if self.simple_flash.firmware_folder.is_some() => {
                        self.simple_flash.next();
                    }
                    // Confirm → start the flash.
                    SimpleFlashStep::Confirm => {
                        return self
                            .update(Message::SimpleFlash(SimpleFlashMsg::SimpleFlashExecStart));
                    }
                    _ => {}
                };
                Task::none()
            }
            SimpleFlashMsg::SimpleFlashBack => {
                self.simple_flash.back();
                Task::none()
            }
            SimpleFlashMsg::SimpleFlashClose => {
                self.set_advanced_wizard_open(AdvancedWizardOpen::None);
                self.simple_flash.reset();
                Task::none()
            }
            SimpleFlashMsg::SimpleFlashSelectFolder => pickers::pick_folder_for(
                pickers::PickerKind::QfilFirmwareFolder,
                &self.recent_paths,
                |__v| Message::SimpleFlash(SimpleFlashMsg::SimpleFlashFolderChosen(__v)),
            )
            .map(self.picker_reply()),
            SimpleFlashMsg::SimpleFlashFolderChosen(path) => {
                if let Some(folder) = path {
                    self.remember_recent(pickers::PickerKind::QfilFirmwareFolder, &folder);
                    // Mirror the Flash wizard: retarget an extracted-root pick
                    // to its flashable `image/` child.
                    let folder = crate::loader::redirect_str(folder);
                    self.simple_flash.firmware_folder = Some(folder);
                }
                Task::none()
            }
            SimpleFlashMsg::SimpleFlashExecStart => {
                self.simple_flash.next(); // → Exec screen
                let phases = self.begin_phased_op(View::Advanced, OperationPhaseKind::SimpleFlash);
                self.error_msg = None;
                let conn = self.device.connection;
                let fw_folder = self
                    .simple_flash
                    .firmware_folder
                    .clone()
                    .unwrap_or_default();
                self.log_push(format!(
                    "[SimpleFlash] {}",
                    tr_args!("live_flash_firmware_folder", path = fw_folder.clone())
                ));
                task_operation(move || simple_flash_worker(conn, fw_folder, phases), Err)
            }
        }
    }
}
