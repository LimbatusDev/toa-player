use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

use rodio::{Player, Source};

use super::{RodioOutput, replaygain};

pub(super) struct Queued {
    pub(super) path: PathBuf,
    pub(super) gain: replaygain::Gain,
    pub(super) duration: Option<Duration>,
    state: Arc<AtomicU8>,
}

// The audio callback and the worker compete for a single transition out of
// PENDING. Once a sample has started, cancellation preserves its signal.
const PENDING: u8 = 0;
const STARTED: u8 = 1;
const CANCELLED: u8 = 2;

impl Queued {
    pub(super) fn cancel_pending(&self) -> bool {
        self.state
            .compare_exchange(PENDING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub(super) fn started(&self) -> bool {
        self.state.load(Ordering::Acquire) == STARTED
    }
}

// Apply the fade to the source, leaving both players' master volumes under
// the user's control. No background writer can undo a mute during a fade.
fn with_fade_out(source: impl Source, signal: Arc<OnceLock<Duration>>) -> impl Source {
    const STEP: Duration = Duration::from_millis(5);
    let mut elapsed = Duration::ZERO;
    source
        .amplify(1.0)
        .stoppable()
        .periodic_access(STEP, move |source| {
            if let Some(duration) = signal.get() {
                if elapsed >= *duration {
                    source.stop();
                } else {
                    source
                        .inner_mut()
                        .set_factor(1.0 - elapsed.div_duration_f32(*duration));
                    elapsed += STEP;
                }
            }
        })
}

impl RodioOutput {
    pub(super) fn attach(
        &mut self,
        player: Player,
        source: impl Source + Send + 'static,
        fade: Duration,
    ) {
        self.fading = None;
        if !fade.is_zero() {
            let _ = self.fade_out.set(fade);
            self.fading = self.player.take();
        }
        self.fade_out = Arc::default();
        let source = with_fade_out(source, self.fade_out.clone());
        if fade.is_zero() {
            player.append(source);
        } else {
            player.append(source.fade_in(fade));
        }
        self.player = Some(player);
    }

    // Keep a single player and mixer connection across the boundary. The gate
    // runs on the first sample, so obsolete entries consume no output frames.
    pub(super) fn append_successor(
        &mut self,
        path: &Path,
        source: impl Source + Send + 'static,
        gain: replaygain::Gain,
    ) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        let state = Arc::new(AtomicU8::new(PENDING));
        self.queued = Some(Queued {
            path: path.into(),
            gain,
            duration: source.total_duration(),
            state: state.clone(),
        });
        let source = with_fade_out(source, self.fade_out.clone());
        let mut first = true;
        player.append(source.stoppable().periodic_access(
            Duration::from_millis(5),
            move |source| {
                if first {
                    first = false;
                    if state
                        .compare_exchange(PENDING, STARTED, Ordering::AcqRel, Ordering::Acquire)
                        .is_err()
                    {
                        source.stop();
                    }
                }
            },
        ));
    }

    // An explicit stop or a successful replacement retires the entire player,
    // including any boundary that belonged to its old stream.
    pub(super) fn discard_successor(&mut self) {
        if let Some(queued) = self.queued.take() {
            queued.cancel_pending();
        }
    }
}
