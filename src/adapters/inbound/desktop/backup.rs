use std::{cell::RefCell, path::PathBuf, rc::Rc};

use rfd::FileDialog;
use slint::ComponentHandle;
use toa_core::{application::BackupSummary, domain::StorageError};

use super::{AppWindow, Backup, BackupInfo, BackupStep, Controller, Job, Nav, Screen, SettingsTab};

pub(super) enum Outcome {
    Saved,
    Preview(BackupSummary),
    Restored,
    Reconnected(PathBuf, PathBuf),
}

fn dialog(title: &str) -> FileDialog {
    FileDialog::new()
        .set_title(title)
        .add_filter("Toa", &["toa-backup"])
}

impl Controller {
    pub(super) fn bind_backup(self: &Rc<Self>, ui: &AppWindow) {
        let backup = ui.global::<Backup>();
        let c = self.clone();
        backup.on_save(move || {
            let ui = c.ui();
            let backup = ui.global::<Backup>();
            if !backup.get_busy()
                && let Some(path) = dialog(&backup.get_save_label())
                    .set_file_name(format!(
                        "Toa-{}.toa-backup",
                        chrono::Local::now().format("%Y-%m-%d")
                    ))
                    .save_file()
            {
                backup.set_step(BackupStep::Saving);
                c.submit(Job::BackUp(path));
            }
        });
        let c = self.clone();
        backup.on_open(move || {
            let ui = c.ui();
            let backup = ui.global::<Backup>();
            if !backup.get_busy()
                && let Some(path) = dialog(&backup.get_restore_label()).pick_file()
            {
                backup.set_step(BackupStep::Checking);
                c.submit(Job::PreviewRestore(path));
            }
        });
        // Keep the native paths; the display strings may be lossy.
        let reconnect = Rc::new(RefCell::new(None));
        let pending = reconnect.clone();
        let c = self.clone();
        backup.on_confirm(move |confirmed| {
            let ui = c.ui();
            let backup = ui.global::<Backup>();
            match backup.get_step() {
                BackupStep::Confirming => {
                    backup.set_step(if confirmed {
                        BackupStep::Restoring
                    } else {
                        BackupStep::Idle
                    });
                    c.submit(Job::ConfirmRestore(confirmed));
                }
                BackupStep::ConfirmReconnect => {
                    let paths = pending.take();
                    if confirmed && let Some((old, new)) = paths {
                        backup.set_step(BackupStep::Reconnecting);
                        c.submit(Job::Reconnect(old, new));
                    } else {
                        backup.set_step(BackupStep::Idle);
                    }
                }
                BackupStep::Failed => backup.set_step(BackupStep::Idle),
                _ => {}
            }
        });
        let c = self.clone();
        backup.on_reconnect(move |index| {
            let ui = c.ui();
            let backup = ui.global::<Backup>();
            let Some(old) = c.catalog.borrow().folder_path(index) else {
                return;
            };
            if backup.get_busy() {
                return;
            }
            let title = backup.get_reconnect_label();
            let Some(new) = FileDialog::new().set_title(title.as_str()).pick_folder() else {
                return;
            };
            if new != old {
                backup.set_old_folder(old.to_string_lossy().as_ref().into());
                backup.set_new_folder(new.to_string_lossy().as_ref().into());
                reconnect.replace(Some((old, new)));
                backup.set_step(BackupStep::ConfirmReconnect);
            }
        });
    }

    pub(super) fn backup_result(&self, result: Result<Outcome, StorageError>) {
        let ui = self.ui();
        let backup = ui.global::<Backup>();
        match result {
            Ok(Outcome::Preview(info)) => {
                backup.set_info(BackupInfo {
                    tracks: info.tracks as i32,
                    folders: info.folders as i32,
                    playlists: info.playlists as i32,
                    favorites: info.favorites as i32,
                    following: info.following as i32,
                    listens: info.listens as i32,
                });
                backup.set_step(BackupStep::Confirming);
            }
            Ok(Outcome::Saved) => backup.set_step(BackupStep::Saved),
            Ok(Outcome::Reconnected(old, new)) => {
                self.podcasts
                    .borrow_mut()
                    .reconnect_downloads(&ui, &old, &new);
                backup.set_step(BackupStep::Reconnected);
            }
            Ok(Outcome::Restored) => {
                backup.set_step(BackupStep::Restored);
                let nav = ui.global::<Nav>();
                if nav.get_onboarding_step() >= 0 {
                    nav.invoke_finish_onboarding();
                }
                nav.set_settings_tab(SettingsTab::Sources);
                nav.invoke_go(Screen::Settings);
            }
            Err(error) => {
                let message = match backup.get_step() {
                    BackupStep::Checking => backup.get_invalid(),
                    BackupStep::Reconnecting => backup.get_reconnect_error(),
                    BackupStep::Saving => backup.invoke_save_error(error.to_string().into()),
                    _ => backup.invoke_restore_error(error.to_string().into()),
                };
                backup.set_error(message);
                backup.set_step(BackupStep::Failed);
            }
        }
    }
}
