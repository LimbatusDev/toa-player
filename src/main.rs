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
        filesystem::{FORMATS, LocalFiles, lrc, m3u, reveal, trash, watch::LibraryWatcher},
        integrations::Integrations,
        lrclib,
        metadata::{EmbeddedArtwork, Tags},
        storage::Database,
    },
};
use std::{error::Error, fs, sync::Arc};
use toa_core::{
    application::{Player, SourceRegistry},
    ports::{
        inbound::{Command, PlayerControls},
        outbound::{ArtworkChain, AudioOutput, LyricsChain, MetadataChain},
    },
};

fn file_actions() -> FileActions {
    FileActions {
        audio_extensions: FORMATS,
        playlist_format: "M3U",
        playlist_extensions: &["m3u8", "m3u"],
        import: m3u::read,
        export: m3u::write,
        reveal,
        trash,
    }
}

// Hold the OS lock for the lifetime of the profile, including worker shutdown.
// Leave the file in place: unlinking it would allow two different locks.
fn lock_profile(data: &std::path::Path) -> std::io::Result<fs::File> {
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(data.join("profile.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(fs::TryLockError::WouldBlock) => Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "Toa is already using this profile",
        )),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

#[test]
fn profile_is_exclusive_until_the_owner_exits() {
    let dir = tempfile::tempdir().unwrap();
    let owner = lock_profile(dir.path()).unwrap();
    assert_eq!(
        lock_profile(dir.path()).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(owner);
    lock_profile(dir.path()).unwrap();
}

fn main() -> Result<(), Box<dyn Error>> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--spotify-probe")
    {
        return desktop::spotify_probe();
    }
    let output = RodioOutput::default();
    let capabilities = output.capabilities();
    let Some(desktop) = desktop::Desktop::new(output_devices, capabilities)? else {
        return Ok(());
    };
    let data = dirs::data_local_dir()
        .ok_or("No local data directory")?
        .join("toa");
    fs::create_dir_all(&data)?;
    let _profile = lock_profile(&data)?;
    let store = Database::open(&data.join("music.sqlite3"))?;
    let artwork = ArtworkChain::default().local(EmbeddedArtwork(data.join("covers")));
    let readers = MetadataChain::default().local(Tags(artwork));
    let sources = SourceRegistry::new(LocalFiles(readers));
    let lyrics = LyricsChain::default().local(lrc::Sidecar);
    let output = output.with_device(desktop.audio_output());
    let spectrum = output.spectrum();
    desktop.bind_spectrum(move |visible| spectrum.frame(visible));
    let mut player = Player::load_with_sources(output, sources, store)?;
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if let Some(device) = desktop.spotify_output() {
        player.attach_stream(adapters::outbound::spotify::source(), device);
    }
    if capabilities.crossfade {
        player.execute(Command::SetCrossfade(desktop.crossfade()))?;
    }
    if capabilities.normalization {
        player.execute(Command::SetNormalization(desktop.normalize_volume()))?;
    }
    if capabilities.equalizer {
        player.execute(Command::SetEqualizer(desktop.equalizer()))?;
    }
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
        move |folders| watcher.set_folders(folders),
        file_actions(),
        Arc::new(lyrics),
        lrclib::lookup,
        data,
    )?;
    Ok(())
}
