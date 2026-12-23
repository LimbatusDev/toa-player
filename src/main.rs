mod adapters;
#[cfg(test)]
mod tests;

use adapters::{
    inbound::{SystemCommand, desktop},
    outbound::{
        audio::RodioOutput,
        filesystem::{FORMATS, LocalFiles, watch::LibraryWatcher},
        integrations::Integrations,
        metadata::Tags,
        storage::Database,
    },
};
use std::{error::Error, fs};
use toa_core::application::{Player, SourceRegistry};

fn main() -> Result<(), Box<dyn Error>> {
    let desktop = desktop::Desktop::new()?;
    let data = dirs::data_local_dir()
        .ok_or("No local data directory")?
        .join("toa");
    fs::create_dir_all(&data)?;
    let store = Database::open(&data.join("music.sqlite3"))?;
    let sources = SourceRegistry::new(LocalFiles(Tags(data.join("covers"))));
    let output = RodioOutput::with_device(desktop.audio_output());
    desktop.bind_spectrum(output.spectrum());
    let mut player = Player::load_with_sources(output, sources, store)?;
    player.set_crossfade(desktop.crossfade());
    player.set_normalization(desktop.normalize_volume());
    player.set_equalizer(desktop.equalizer());
    if !desktop.resume_on_start() {
        player.clear_restored_session();
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    player.add_now_playing(adapters::inbound::media::Media::connect(
        desktop.system_commands(),
    ));
    let integrations = Integrations::start(&data, desktop.integration_updates());
    desktop.bind_integrations(integrations.controls.clone());
    player.add_now_playing(integrations.publisher());
    let send = desktop.system_commands();
    let watcher = LibraryWatcher::new(move || send(SystemCommand::RefreshLibrary));
    desktop.run(player, FORMATS, watcher)?;
    Ok(())
}
