mod adapters;
mod integrations;
mod preferences;
#[cfg(test)]
mod tests;

use adapters::{
    FileActions,
    inbound::{SystemCommand, desktop},
    outbound::{
        audio::{RodioOutput, output_devices},
        filesystem::{FORMATS, LocalFiles, lrc, m3u, reveal, watch::LibraryWatcher},
        integrations::Integrations,
        metadata::Tags,
        storage::Database,
    },
};
use std::{error::Error, fs, sync::Arc};
use toa_core::{
    application::{Player, SourceRegistry},
    ports::outbound::{AudioOutput, LyricsChain, MetadataChain},
};

fn file_actions() -> FileActions {
    FileActions {
        playlist_format: "M3U",
        playlist_extensions: &["m3u8", "m3u"],
        import: m3u::read,
        export: m3u::write,
        reveal,
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let output = RodioOutput::default();
    let desktop = desktop::Desktop::new(output_devices(), output.capabilities())?;
    let data = dirs::data_local_dir()
        .ok_or("No local data directory")?
        .join("toa");
    fs::create_dir_all(&data)?;
    let store = Database::open(&data.join("music.sqlite3"))?;
    let readers = MetadataChain::default().local(Tags(data.join("covers")));
    let sources = SourceRegistry::new(LocalFiles(readers));
    let lyrics = LyricsChain::default().local(lrc::Sidecar);
    let output = output.with_device(desktop.audio_output());
    let spectrum = output.spectrum();
    desktop.bind_spectrum(move |visible| spectrum.frame(visible));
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
    let mut watcher = LibraryWatcher::new(move || send(SystemCommand::RefreshLibrary));
    desktop.run(
        player,
        FORMATS,
        move |folders| watcher.set_folders(folders),
        file_actions(),
        Arc::new(lyrics),
    )?;
    Ok(())
}
