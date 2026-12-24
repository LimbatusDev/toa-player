use super::{Controller, Nav, Selection, catalog::Catalog, worker::QueueChange};
use slint::{ComponentHandle, Model};
use std::sync::Arc;
use toa_core::domain::Track;

impl Controller {
    pub(super) fn update_queue(
        &self,
        catalog: &Catalog,
        upcoming: &[Arc<Track>],
        change: QueueChange,
    ) {
        let ui = self.ui();
        if ui.global::<Nav>().get_player_open() {
            ui.global::<Selection>().invoke_clear();
        }
        let rows = &self.upcoming;
        let count = rows.row_count();
        match change {
            QueueChange::Cursor if upcoming.len() + 1 == count => {
                rows.remove(0);
            }
            QueueChange::Cursor if upcoming.len() == count => {}
            QueueChange::Cursor if upcoming.len() == count + 1 => {
                if let Some(song) = catalog.song(&upcoming[0]) {
                    rows.insert(0, song);
                }
            }
            QueueChange::Add(next) if upcoming.len() == count + 1 => {
                let index = if next { 0 } else { count };
                if let Some(song) = catalog.song(&upcoming[index]) {
                    rows.insert(index, song);
                }
            }
            QueueChange::Edit(from, None) if from < count => {
                rows.remove(from);
            }
            QueueChange::Edit(from, Some(to)) if from < count && to < count => {
                let row = rows.remove(from);
                rows.insert(to, row);
            }
            _ => rows.set_vec(
                upcoming
                    .iter()
                    .filter_map(|t| catalog.song(t))
                    .collect::<Vec<_>>(),
            ),
        }
    }
}
