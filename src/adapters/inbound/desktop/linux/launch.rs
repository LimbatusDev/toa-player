use std::{
    ffi::OsString,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    time::Duration,
};

use zbus::{blocking::Connection, fdo::RequestNameFlags};

use super::super::{Event, Sender, SystemCommand};

const NAME: &str = "io.github.LimbatusDev.Toa";
const PATH: &str = "/io/github/LimbatusDev/Toa";

struct Launcher(Sender);

#[zbus::interface(name = "io.github.LimbatusDev.Toa")]
impl Launcher {
    fn open(&self, files: Vec<Vec<u8>>) {
        self.0.send(Event::System(SystemCommand::Raise));
        let paths = files
            .into_iter()
            .map(|bytes| PathBuf::from(OsString::from_vec(bytes)))
            .filter(|path| path.is_absolute() && path.is_file())
            .collect();
        self.0.send(Event::System(SystemCommand::OpenFiles(paths)));
    }
}

pub(in super::super) enum Instance {
    Primary(Option<Connection>),
    Forwarded,
}

/// Acquire the name before opening SQLite. Subsequent launches deliver the
/// whole selection in one request, including non-UTF-8 Unix filenames.
pub(in super::super) fn register(
    sender: Sender,
    files: &[PathBuf],
    hidden: bool,
) -> zbus::Result<Instance> {
    let connection = zbus::blocking::connection::Builder::session()
        .and_then(|builder| builder.serve_at(PATH, Launcher(sender)))
        .and_then(|builder| builder.method_timeout(Duration::from_secs(5)).build());
    let connection = match connection {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("Desktop session bus unavailable: {error}");
            return Ok(Instance::Primary(None));
        }
    };
    match connection.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()) {
        Ok(_) => Ok(Instance::Primary(Some(connection))),
        Err(zbus::Error::NameTaken) => {
            if !hidden || !files.is_empty() {
                let paths: Vec<_> = files
                    .iter()
                    .map(|p| p.as_os_str().as_encoded_bytes())
                    .collect();
                connection.call_method(Some(NAME), PATH, Some(NAME), "Open", &(paths,))?;
            }
            Ok(Instance::Forwarded)
        }
        Err(error) => Err(error),
    }
}

pub(in super::super) fn arguments(args: impl Iterator<Item = OsString>) -> (bool, Vec<PathBuf>) {
    let mut options = true;
    let mut hidden = false;
    let mut files = Vec::new();
    for arg in args {
        if options && arg == "--" {
            options = false;
        } else if options && arg == "--hidden" {
            hidden = true;
        } else if !options || !arg.as_encoded_bytes().starts_with(b"-") {
            // Resolve in the caller's working directory before forwarding.
            let path = if let Some(uri) = arg.to_str().filter(|s| s.starts_with("file:")) {
                url::Url::parse(uri)
                    .ok()
                    .and_then(|url| url.to_file_path().ok())
            } else {
                std::path::absolute(Path::new(&arg)).ok()
            };
            if let Some(path) = path.filter(|p| p.is_file()) {
                files.push(path);
            }
        }
    }
    (hidden && files.is_empty(), files)
}

#[test]
fn launch_preserves_selection_order_and_native_paths() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("Río live.flac");
    let b = dir.path().join(OsString::from_vec(b"\xff.mp3".to_vec()));
    std::fs::write(&a, []).unwrap();
    std::fs::write(&b, []).unwrap();
    let args = [
        "--hidden".into(),
        "--".into(),
        url::Url::from_file_path(&a).unwrap().as_str().into(),
        "https://example.org/song.mp3".into(),
        b.clone().into_os_string(),
    ];
    assert_eq!(arguments(args.into_iter()), (false, vec![a, b]));
    assert_eq!(arguments(["--hidden".into()].into_iter()), (true, vec![]));
}
