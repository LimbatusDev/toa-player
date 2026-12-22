mod adapters;

use adapters::{inbound::desktop, outbound::audio::RodioOutput};
use toa_core::application::Playback;

fn main() -> Result<(), slint::PlatformError> {
    let playback = Playback::new(RodioOutput::default());
    desktop::run(playback)
}
