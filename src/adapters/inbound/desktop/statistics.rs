use std::{cell::Cell, time::Duration};

use chrono::{Datelike, Local, NaiveDate};
use slint::ComponentHandle;
use toa_core::{
    application::ListeningStats,
    domain::{PlaybackStatus, StorageError},
};

use super::{
    AppWindow, Controller, Job, Nav, RankingRow, Screen, StatisticsState, Update, catalog::model,
    history::calendar_boundary,
};

#[derive(Default)]
pub(super) struct StatisticsView {
    request: Cell<u64>,
    in_flight: Cell<bool>,
    // Only a recorded music play within the visible period can advance the total.
    live_base: Cell<Option<Duration>>,
}

fn reset(state: &StatisticsState) {
    state.set_artists(Default::default());
    state.set_songs(Default::default());
    state.set_plays(0);
    state.set_minutes(0);
    state.set_loading(false);
    state.set_failed(false);
}

impl Controller {
    pub(super) fn load_statistics(&self, year: i32) {
        let ui = self.ui();
        let state = ui.global::<StatisticsState>();
        let current = Local::now().year();
        let year = year.clamp(0, current);
        self.statistics
            .request
            .set(self.statistics.request.get() + 1);
        self.statistics.live_base.set(None);
        if year != state.get_year() {
            reset(&state);
        }
        state.set_current_year(current);
        state.set_year(year);
        state.set_failed(false);
        state.set_loading(true);
        self.dispatch_statistics();
    }

    pub(super) fn refresh_statistics(&self) {
        // Keep the selected recap in place when a new year becomes available.
        self.ui()
            .global::<StatisticsState>()
            .set_current_year(Local::now().year());
        self.dispatch_statistics();
    }

    // Keep only the most recent selection while a read is running or the view is hidden.
    fn dispatch_statistics(&self) {
        let ui = self.ui();
        let state = ui.global::<StatisticsState>();
        if !ui.get_statistics_visible() || !state.get_loading() || self.statistics.in_flight.get() {
            return;
        }
        let year = state.get_year();
        let period = if year == 0 {
            i64::MIN..i64::MAX
        } else {
            let start = |y| calendar_boundary(NaiveDate::from_ymd_opt(y, 1, 1).unwrap());
            start(year)..start(year + 1)
        };
        self.statistics.in_flight.set(true);
        self.submit(Job::Statistics(self.statistics.request.get(), period));
    }

    pub(super) fn show_statistics(
        &self,
        request: u64,
        result: Result<ListeningStats, StorageError>,
    ) {
        self.statistics.in_flight.set(false);
        if request != self.statistics.request.get() {
            self.dispatch_statistics();
            return;
        }
        let ui = self.ui();
        let state = ui.global::<StatisticsState>();
        state.set_loading(false);
        let stats = match result {
            Ok(stats) => stats,
            Err(error) => {
                eprintln!("Could not load listening statistics: {error}");
                reset(&state);
                state.set_failed(true);
                return;
            }
        };
        self.statistics
            .live_base
            .set(stats.active.map(|_| stats.completed));
        // Playback may have advanced or paused while the rankings were computed.
        let listened = match (stats.active, self.playback.visible()) {
            (Some(active), Some(playback)) => {
                stats.completed + active.max(playback.status().listened)
            }
            _ => stats.listened(),
        };
        state.set_minutes((listened.as_secs() / 60) as i32);
        state.set_plays(stats.plays as i32);
        state.set_artists(model(
            stats
                .artists
                .into_iter()
                .map(|artist| RankingRow {
                    name: artist.name.into(),
                    plays: artist.plays as i32,
                    ..Default::default()
                })
                .collect(),
        ));
        state.set_songs(model(
            stats
                .songs
                .into_iter()
                .map(|song| RankingRow {
                    name: song.title.into(),
                    artist: song.artist.into(),
                    plays: song.plays as i32,
                })
                .collect(),
        ));
    }

    pub(super) fn update_statistics(
        &self,
        ui: &AppWindow,
        status: &PlaybackStatus,
        update: &Update,
    ) {
        let state = ui.global::<StatisticsState>();
        // A recording revision can also signal an external clear. Invalidate
        // older responses even if the user has navigated away from this view.
        let history_changed = update.history_cleared || update.history_recording.is_some();
        if history_changed {
            self.statistics
                .request
                .set(self.statistics.request.get() + 1);
            self.statistics.live_base.set(None);
            reset(&state);
        }
        if ui.global::<Nav>().get_screen() != Screen::Statistics {
            return;
        }
        if update.play_changed || history_changed || update.tracks_changed {
            self.load_statistics(state.get_year());
        } else if let Some(base) = self.statistics.live_base.get() {
            state.set_minutes(((base + status.listened).as_secs() / 60) as i32);
        }
    }
}
