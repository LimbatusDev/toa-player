mod adapters;

use adapters::{
    inbound::desktop,
    outbound::{
        audio::RodioOutput,
        filesystem::{FORMATS, LocalFiles},
        metadata::Tags,
        storage::Database,
    },
};
use std::{error::Error, fs, sync::Arc};
use toa_core::{application::Playback, ports::outbound::MusicStore};

fn main() -> Result<(), Box<dyn Error>> {
    let data = dirs::data_local_dir()
        .ok_or("No local data directory")?
        .join("toa");
    fs::create_dir_all(&data)?;
    let store = Database::open(&data.join("music.sqlite3"))?;
    let (library, session) = store.load()?;
    let source = LocalFiles(Tags(data.join("covers")));
    let playback = Playback::restore(RodioOutput::default(), session);
    desktop::run(playback, library, Arc::new(source), store, FORMATS)?;
    Ok(())
}
