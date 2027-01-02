//! Versioned, line-delimited library data. Only the fixed projection below
//! crosses the file boundary. Never execute SQL or open a database from a backup.
use std::{
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

use rusqlite::{
    Connection, Transaction, params_from_iter,
    types::{FromSql, Value, ValueRef},
};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use toa_core::{
    application::{BackupSummary, RestoredLibrary},
    domain::{StorageError, TrackId},
};

use super::{
    Database, history, library,
    mapping::{Key, StoredPath, local_key},
};

const HEADER_V1: &[u8] = b"Toa library backup 1\n";
const HEADER: &[u8] = b"Toa library backup 2\n";
const LINE_LIMIT: u64 = 8 * 1024 * 1024;
// Order matters for foreign keys. Row order matters for folders and recent.
// Omit device-specific file identities, artwork, playback and private settings.
const TABLES: &[(&str, &str)] = &[
    ("folders", "path"),
    ("catalogs", "source,name,enabled,timeout_seconds"),
    (
        "tracks",
        "path,title,artist,album,album_artist,genre,year,number,duration,title_tagged,added_at",
    ),
    ("playlists", "id,name"),
    ("playlist_entries", "playlist_id,ordinal,path,from_podcasts"),
    (
        "smart_playlists",
        "playlist_id,genre,first_year,last_year,never_played,favorites_only,last_month",
    ),
    ("favorites", "path,favorited_at"),
    ("following", "artist"),
    ("excluded", "path"),
    ("recent", "path"),
    (
        "listening_history",
        "path,from_podcasts,title,artist,started_at,listened_ms",
    ),
];

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Distinguish a local path from a provider's opaque JSON key. Preserve native
// non-Unicode filenames without ever replacing bytes with a display character.
#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Field {
    Integer(i64),
    Text(String),
    Local { path: String },
    Native { bytes: Vec<u8> },
    Null,
}

impl Field {
    fn from_sql(value: ValueRef<'_>) -> Result<Self> {
        Ok(match value {
            ValueRef::Null => Self::Null,
            ValueRef::Integer(n) => Self::Integer(n),
            ValueRef::Text(s) => Self::Text(str::from_utf8(s)?.into()),
            ValueRef::Blob(bytes) => match str::from_utf8(bytes) {
                Ok(path) => Self::Local { path: path.into() },
                Err(_) => Self::Native {
                    bytes: bytes.to_vec(),
                },
            },
            ValueRef::Real(_) => return Err("Unexpected library field".into()),
        })
    }

    fn decode(self, table: &str, column: &str, windows: bool) -> Result<Value> {
        let invalid = || format!("Invalid {table} field: {column}");
        if column == "path" {
            let path = match self {
                Self::Local { path } if windows && !cfg!(windows) => {
                    PathBuf::from(path.replace('\\', "/"))
                }
                Self::Local { path } if !windows && cfg!(windows) && path.contains('\\') => {
                    // A literal Unix backslash would become a Windows separator.
                    return Err(invalid().into());
                }
                Self::Local { path } => PathBuf::from(path),
                Self::Native { bytes } if windows == cfg!(windows) => {
                    StoredPath::column_result(ValueRef::Blob(&bytes))?.0
                }
                Self::Text(text) if table != "folders" => {
                    let key = Key::column_result(ValueRef::Text(text.as_bytes()))?.0;
                    let TrackId::Remote { source, item } = &key else {
                        return Err(invalid().into());
                    };
                    if !key.is_valid() || serde_json::to_string(&(&source.0, item))? != text {
                        return Err(invalid().into());
                    }
                    return Ok(Value::Text(text));
                }
                _ => return Err(invalid().into()),
            };
            let bytes = local_key(&path);
            if bytes.is_empty() || bytes.contains(&0) {
                return Err(invalid().into());
            }
            return Ok(Value::Blob(bytes));
        }
        match (column, self) {
            ("name" | "enabled" | "timeout_seconds", Self::Null) if table == "catalogs" => {
                Ok(Value::Null)
            }
            (
                "year" | "number" | "duration" | "added_at" | "title_tagged" | "favorited_at"
                | "first_year" | "last_year",
                Self::Null,
            ) => Ok(Value::Null),
            (
                "title" | "artist" | "album" | "album_artist" | "genre" | "name" | "source",
                Self::Text(s),
            ) => Ok(Value::Text(s)),
            (
                "enabled" | "title_tagged" | "never_played" | "favorites_only" | "last_month"
                | "from_podcasts",
                Self::Integer(n @ 0..=1),
            ) => Ok(Value::Integer(n)),
            (
                "id" | "playlist_id" | "ordinal" | "year" | "number" | "duration"
                | "timeout_seconds" | "first_year" | "last_year" | "listened_ms",
                Self::Integer(n),
            ) if n >= 0 => Ok(Value::Integer(n)),
            ("added_at" | "favorited_at" | "started_at", Self::Integer(n)) => Ok(Value::Integer(n)),
            _ => Err(invalid().into()),
        }
    }
}

pub(super) fn export(db: &Connection, path: &Path) -> std::result::Result<(), StorageError> {
    write_file(db, path).map_err(|err| StorageError(err.to_string()))
}

fn write_file(db: &Connection, path: &Path) -> Result<()> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("toa-backup"))
    {
        return Err("Save with the .toa-backup extension".into());
    }
    let file = NamedTempFile::new_in(path.parent().ok_or("Invalid backup destination")?)?;
    let mut out = BufWriter::new(file.as_file());
    out.write_all(HEADER)?;
    let mut checksum = crc32fast::Hasher::new();
    let mut write = |line: &[u8]| -> Result<()> {
        if line.len() as u64 > LINE_LIMIT {
            return Err("Library row too large to back up".into());
        }
        checksum.update(line);
        out.write_all(line)?;
        Ok(())
    };
    write(if cfg!(windows) {
        b"windows\n"
    } else {
        b"unix\n"
    })?;
    let tx = db.unchecked_transaction()?;
    let mut line = Vec::new();
    for &(table, columns) in TABLES {
        write(format!("{table}\n").as_bytes())?;
        // Older profiles may still store folder paths as SQLite TEXT.
        let columns = if table == "folders" {
            "CAST(path AS BLOB)"
        } else {
            columns
        };
        let mut select = tx.prepare(&format!("SELECT {columns} FROM {table} ORDER BY rowid"))?;
        let count = select.column_count();
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let values = (0..count)
                .map(|i| Field::from_sql(row.get_ref(i)?))
                .collect::<Result<Vec<_>>>()?;
            line.clear();
            serde_json::to_writer(&mut line, &values)?;
            line.push(b'\n');
            write(&line)?;
        }
    }
    tx.commit()?;
    writeln!(out, "end {:08x}", checksum.finalize())?;
    out.flush()?;
    drop(out);
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn insert_sql(table: &str, columns: &str) -> String {
    let placeholders = columns
        .split(',')
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");
    format!("INSERT INTO {table} ({columns}) VALUES ({placeholders})")
}

fn read_line(input: &mut impl BufRead, line: &mut Vec<u8>) -> Result<()> {
    line.clear();
    input.take(LINE_LIMIT).read_until(b'\n', line)?;
    if !line.ends_with(b"\n") {
        return Err("Incomplete or oversized backup record".into());
    }
    Ok(())
}

fn stage(path: &Path) -> Result<Connection> {
    let mut input = BufReader::new(File::open(path)?);
    let mut line = Vec::new();
    read_line(&mut input, &mut line)?;
    let legacy = line == HEADER_V1;
    if !legacy && line != HEADER {
        return Err("Unsupported Toa backup format or version".into());
    }
    read_line(&mut input, &mut line)?;
    let windows = match line.as_slice() {
        b"windows\n" => true,
        b"unix\n" => false,
        _ => return Err("Unknown path format".into()),
    };
    let mut checksum = crc32fast::Hasher::new();
    checksum.update(&line);
    // SQLite's empty filename creates a private, temporary database. The
    // selected file can change or disappear while the listener is deciding.
    let mut db = Database::open(Path::new(""))?.connection;
    let tx = db.transaction()?;
    read_line(&mut input, &mut line)?;
    for &(table, columns) in TABLES {
        // Version 1 did not record an origin. Leave the column at its
        // migration default, just as for an existing local library.
        let columns = if legacy && table == "playlist_entries" {
            "playlist_id,ordinal,path"
        } else {
            columns
        };
        if line != format!("{table}\n").as_bytes() {
            return Err("Missing or unexpected backup section".into());
        }
        checksum.update(&line);
        let mut insert = tx.prepare(&insert_sql(table, &stored_columns(table, columns)))?;
        let names: Vec<_> = columns.split(',').collect();
        loop {
            read_line(&mut input, &mut line)?;
            if !line.starts_with(b"[") {
                break;
            }
            checksum.update(&line);
            let fields: Vec<Field> = serde_json::from_slice(&line)?;
            if fields.len() != names.len() {
                return Err("Wrong number of backup fields".into());
            }
            let mut values = fields
                .into_iter()
                .zip(&names)
                .map(|(field, column)| field.decode(table, column, windows))
                .collect::<Result<Vec<_>>>()?;
            if table == "listening_history" {
                for index in [2, 3] {
                    let Value::Text(text) = &values[index] else {
                        return Err("Invalid history".into());
                    };
                    values.push(Value::Text(crate::adapters::normalize(text)));
                }
            }
            insert.execute(params_from_iter(values))?;
        }
    }
    if line != format!("end {:08x}\n", checksum.finalize()).as_bytes()
        || !input.fill_buf()?.is_empty()
    {
        return Err("Damaged library backup".into());
    }
    tx.commit()?;
    Ok(db)
}

fn stored_columns(table: &str, columns: &str) -> String {
    if table == "listening_history" {
        format!("{columns},title_search,artist_search")
    } else {
        columns.into()
    }
}

pub(super) fn preview(
    path: &Path,
) -> std::result::Result<(Connection, BackupSummary), StorageError> {
    let db = stage(path).map_err(|err| StorageError(err.to_string()))?;
    let summary = validate(&db).map_err(|err| StorageError(err.to_string()))?;
    Ok((db, summary))
}

fn validate(db: &Connection) -> Result<BackupSummary> {
    let library = library::read(db)?;
    let catalogs = library::catalogs(db)?;
    if catalogs
        .iter()
        .any(|(id, options)| !id.is_valid() || options.as_ref().is_some_and(|s| !s.valid()))
    {
        return Err("Invalid catalog settings".into());
    }
    // A playlist entry may legitimately reference offline music. Its ordinal
    // must still match the index used by differential playlist edits.
    let malformed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM playlist_entries GROUP BY playlist_id
            HAVING min(ordinal) <> 0 OR max(ordinal) <> count(*) - 1
                OR playlist_id IN (SELECT playlist_id FROM smart_playlists))
         OR EXISTS(SELECT 1 FROM smart_playlists WHERE (first_year IS NULL) <> (last_year IS NULL))",
        [], |row| row.get(0))?;
    let mut names = library
        .playlists
        .keys()
        .chain(library.smart_playlists.keys());
    if malformed
        || names.any(|name| name.trim().is_empty() || name.chars().any(char::is_control))
        || library.smart_playlists.values().any(|rules| !rules.valid())
    {
        return Err("Invalid playlist data".into());
    }
    Ok(BackupSummary {
        tracks: library.tracks.len(),
        folders: library.folders.len(),
        playlists: library.playlists.len() + library.smart_playlists.len(),
        favorites: library.favorites.len(),
        following: library.following.len(),
        listens: db.query_row("SELECT count(*) FROM listening_history", [], |row| {
            row.get::<_, i64>(0)
        })? as usize,
    })
}

pub(super) fn replace(
    tx: &Transaction<'_>,
    staged: &Connection,
) -> rusqlite::Result<(RestoredLibrary, i64)> {
    tx.execute_batch(
        "DELETE FROM queue;
         UPDATE session SET current=NULL, position=0;
         UPDATE history_settings SET revision=revision+1;",
    )?;
    for &(table, _) in TABLES.iter().rev() {
        tx.execute(&format!("DELETE FROM {table}"), [])?;
    }
    for &(table, columns) in TABLES {
        let columns = stored_columns(table, columns);
        let mut query = staged.prepare(&format!("SELECT {columns} FROM {table} ORDER BY rowid"))?;
        let count = query.column_count();
        let mut rows = query.query([])?;
        let mut insert = tx.prepare(&insert_sql(table, &columns))?;
        while let Some(row) = rows.next()? {
            insert.execute(params_from_iter((0..count).map(|i| row.get_ref_unwrap(i))))?;
        }
    }
    let (revision, recording) = history::settings(tx)?;
    Ok((
        RestoredLibrary {
            library: library::read(tx)?,
            catalogs: library::catalogs(tx)?,
            recording,
        },
        revision,
    ))
}
