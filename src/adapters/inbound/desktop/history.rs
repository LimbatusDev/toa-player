use std::{rc::Rc, sync::Arc, time::Duration};

use chrono::{Datelike, Local, Months, NaiveDate, TimeZone};
use slint::{ComponentHandle, Model};
use toa_core::{
    application::{HistoryCursor, HistoryPage, HistoryQuery, Listen},
    domain::{PlaybackStatus, StorageError, Track},
    ports::inbound::Command,
};

use super::{
    AppWindow, Controller, HistoryRow, HistoryState, Job, Music, Nav, Screen, Update,
    catalog::model, format_time, show_error,
};

#[derive(Default)]
pub(super) struct HistoryView {
    request: u64,
    // One boundary per visited page. Only the visible page keeps its plays.
    cursors: Vec<HistoryCursor>,
    plays: Vec<Listen>,
    live_seconds: u64,
    filter_timer: slint::Timer,
}

// Build the two local midnights separately: a calendar day can be 23 or
// 25 hours long, and some zones even move the clock forward at midnight.
fn day_boundary(value: &str, after: bool) -> Result<Option<i64>, ()> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let mut date = NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|_| ())?;
    if after {
        date = date.succ_opt().ok_or(())?;
    }
    local_midnight(date).map(Some).ok_or(())
}

fn local_midnight(date: NaiveDate) -> Option<i64> {
    (0..24 * 60)
        .find_map(|minute| {
            Local
                .from_local_datetime(&date.and_hms_opt(minute / 60, minute % 60, 0)?)
                .earliest()
        })
        .map(|time| time.timestamp())
}

pub(super) fn calendar_boundary(day: NaiveDate) -> i64 {
    // A zone can skip a whole date when crossing the international date line.
    local_midnight(day)
        .or_else(|| local_midnight(day.succ_opt()?))
        .unwrap()
}

pub(super) fn previous_month(today: NaiveDate) -> std::ops::Range<i64> {
    let end = today.with_day(1).unwrap();
    let start = end - Months::new(1);
    calendar_boundary(start)..calendar_boundary(end)
}

fn query(state: &HistoryState, before: Option<HistoryCursor>) -> Result<HistoryQuery, ()> {
    let start = day_boundary(&state.get_from_date(), false)?;
    let end = day_boundary(&state.get_to_date(), true)?;
    if matches!((start, end), (Some(a), Some(b)) if a >= b) {
        return Err(());
    }
    Ok(HistoryQuery {
        title: state.get_title().into(),
        artist: state.get_artist().into(),
        start,
        end,
        before,
    })
}

impl Controller {
    pub(super) fn refresh_discovery(&self, ui: &AppWindow) {
        if !ui.get_listen_visible() || ui.global::<Music>().get_recently_added().row_count() == 0 {
            return;
        }
        let day = Local::now().num_days_from_ce();
        if self.discovery_day.replace(Some(day)) != Some(day) {
            self.submit(Job::HistoryPicks(day));
        }
    }

    pub(super) fn bind_history(self: &Rc<Self>, ui: &AppWindow, recording: bool) {
        let c = self.clone();
        ui.on_refresh_discovery(move || c.refresh_discovery(&c.ui()));
        let state = ui.global::<HistoryState>();
        state.set_recording(recording);
        let c = self.clone();
        state.on_load(move |page| c.load_history(page));
        let c = self.clone();
        state.on_filter(move || {
            let weak = Rc::downgrade(&c);
            let ui = c.ui();
            let state = ui.global::<HistoryState>();
            state.set_page(0);
            state.set_loading(true);
            // Invalidate an earlier result even during the debounce interval.
            let mut history = c.history.borrow_mut();
            history.request += 1;
            history.filter_timer.start(
                slint::TimerMode::SingleShot,
                Duration::from_millis(180),
                move || {
                    if let Some(c) = weak.upgrade() {
                        c.load_history(0);
                    }
                },
            );
        });
        let c = self.clone();
        state.on_record(move |enabled| c.submit(Job::RecordHistory(enabled)));
        let c = self.clone();
        state.on_clear(move || c.submit(Job::ClearHistory));
        let c = self.clone();
        state.on_play(move |index| {
            if let Some(track) = c.history_track(index) {
                c.execute(Command::PlayAt {
                    track,
                    position: Duration::ZERO,
                });
            }
        });
        let c = self.clone();
        state.on_enqueue(move |index| {
            if let Some(track) = c.history_track(index) {
                c.execute(Command::Enqueue { track, next: false });
            }
        });
    }

    fn history_track(&self, index: i32) -> Option<Arc<Track>> {
        let history = self.history.borrow();
        let play = history.plays.get(index as usize)?;
        let catalog = self.catalog.borrow();
        if let Some(song) = catalog.playlist_song(&play.track)
            && let Some(track) = catalog.shared_track(song)
        {
            // A queue-only catalog entry may carry another occurrence's
            // one-shot podcast resume position.
            let mut track = track.with_origin(play.origin);
            if !track.queue_start.is_zero() {
                Arc::make_mut(&mut track).queue_start = Duration::ZERO;
            }
            return Some(track);
        }
        // A directly opened file may no longer be in the queue or library.
        // Historical display strings are not verified tags for sharing.
        Some(Arc::new(Track {
            origin: play.origin,
            title: play.title.clone(),
            artist: play.artist.clone(),
            ..Track::from_id(play.track.clone())
        }))
    }

    pub(super) fn load_history(&self, page: i32) {
        let ui = self.ui();
        if ui.global::<Nav>().get_screen() != Screen::History {
            return;
        }
        let state = ui.global::<HistoryState>();
        let mut history = self.history.borrow_mut();
        history.filter_timer.stop();
        history.request += 1;
        let page = page.clamp(0, history.cursors.len() as i32);
        history.cursors.truncate(page as usize);
        state.set_page(page);
        state.set_active_row(-1);
        let result = query(&state, history.cursors.last().copied());
        state.set_invalid_dates(result.is_err());
        state.set_loading(result.is_ok());
        if let Ok(query) = result {
            self.submit(Job::History(history.request, query));
        } else {
            history.plays.clear();
            state.set_rows(Default::default());
            state.set_more(false);
        }
    }

    pub(super) fn show_history(&self, request: u64, result: Result<HistoryPage, StorageError>) {
        let ui = self.ui();
        let state = ui.global::<HistoryState>();
        let mut history = self.history.borrow_mut();
        if request != history.request {
            return;
        }
        state.set_loading(false);
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                history.plays.clear();
                state.set_rows(Default::default());
                state.set_more(false);
                drop(history);
                show_error(error.to_string());
                return;
            }
        };
        let mut previous = None;
        let rows = page
            .plays
            .iter()
            .map(|play| {
                let local = Local.timestamp_opt(play.started_at, 0).single();
                let date = local.map(|t| t.date_naive());
                let day = if date == previous {
                    Default::default()
                } else {
                    previous = date;
                    date.map(|d| d.to_string()).unwrap_or_default()
                };
                HistoryRow {
                    day: day.into(),
                    time: local
                        .map(|t| t.format("%H:%M:%S").to_string())
                        .unwrap_or_default()
                        .into(),
                    title: play.title.as_str().into(),
                    artist: play.artist.as_str().into(),
                    listened: format_time(play.listened).into(),
                }
            })
            .collect();
        if let Some(index) = page.active_row {
            history.live_seconds = page.plays[index].listened.as_secs();
            state.set_live_duration(format_time(page.plays[index].listened).into());
        }
        if let Some(cursor) = page.next {
            history.cursors.push(cursor);
        }
        history.plays = page.plays;
        state.set_rows(model(rows));
        state.set_active_row(page.active_row.map_or(-1, |i| i as i32));
        state.set_more(page.next.is_some());
    }

    pub(super) fn update_history(&self, ui: &AppWindow, status: &PlaybackStatus, update: &Update) {
        let state = ui.global::<HistoryState>();
        if let Some(enabled) = update.history_recording {
            state.set_recording(enabled);
            state.set_saving(false);
        }
        if update.history_cleared {
            let mut history = self.history.borrow_mut();
            history.request += 1;
            history.filter_timer.stop();
            history.plays.clear();
            history.cursors.clear();
            state.set_title(Default::default());
            state.set_artist(Default::default());
            state.set_from_date(Default::default());
            state.set_to_date(Default::default());
            state.set_invalid_dates(false);
            state.set_active_row(-1);
            state.set_loading(false);
            state.set_rows(Default::default());
            state.set_page(0);
            state.set_more(false);
            return;
        }
        if ui.global::<Nav>().get_screen() != Screen::History {
            return;
        }
        if update.history_recording.is_some() {
            self.load_history(0);
        } else if update.tracks_changed
            || (update.play_changed && (state.get_page() == 0 || state.get_active_row() >= 0))
        {
            self.load_history(state.get_page());
        } else if state.get_active_row() >= 0 {
            let mut history = self.history.borrow_mut();
            if history.live_seconds != status.listened.as_secs() {
                history.live_seconds = status.listened.as_secs();
                state.set_live_duration(format_time(status.listened).into());
            }
        }
    }
}
