mod adapters;
#[cfg(test)]
mod tests;

use adapters::{
    inbound::desktop,
    outbound::{
        audio::RodioOutput,
        filesystem::{FORMATS, LocalFiles},
        metadata::Tags,
        storage::Database,
    },
};
use std::{error::Error, fs};
use toa_core::application::Player;

fn main() -> Result<(), Box<dyn Error>> {
    let data = dirs::data_local_dir()
        .ok_or("No local data directory")?
        .join("toa");
    fs::create_dir_all(&data)?;
    let store = Database::open(&data.join("music.sqlite3"))?;
    let source = LocalFiles(Tags(data.join("covers")));
    let desktop = desktop::Desktop::new()?;
    let mut player = Player::load(RodioOutput::default(), source, store)?;
    player.set_crossfade(desktop.crossfade());
    player.set_equalizer(desktop.equalizer());
    if let Some(device) = desktop.audio_output() {
        player.set_output_device(Some(device));
    }
    if !desktop.resume_on_start() {
        player.clear_restored_session();
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    player.set_now_playing(adapters::inbound::media::Media::connect(
        desktop.system_commands(),
    ));
    desktop.run(player, FORMATS)?;
    Ok(())
}
