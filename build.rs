use std::{collections::HashSet, env, fs, io, path::Path};

// Slint loads a single <language>/LC_MESSAGES/toa.po per language.
fn bundle_language(source: &Path, destination: &Path) -> io::Result<()> {
    let mut files = fs::read_dir(source)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    files.retain(|path| path.extension().is_some_and(|ext| ext == "po"));
    files.sort();

    let mut catalog = rspolib::POFile::new(Default::default());
    let mut keys = HashSet::new();
    for path in files {
        let part = rspolib::pofile(path.as_path()).unwrap_or_else(|err| panic!("{path:?}: {err}"));
        if catalog.metadata.is_empty() {
            catalog.metadata = part.metadata;
        } else {
            for key in ["Language", "Plural-Forms"] {
                assert_eq!(
                    catalog.metadata.get(key),
                    part.metadata.get(key),
                    "Inconsistent {key} in {path:?}"
                );
            }
        }
        for entry in part.entries.into_iter().filter(|e| !e.obsolete) {
            let context = entry.msgctxt.as_deref().unwrap_or_default();
            assert!(
                keys.insert((context.to_owned(), entry.msgid.clone())),
                "Duplicate translation in {path:?}: {context} / {}",
                entry.msgid
            );
            catalog.entries.push(entry);
        }
    }
    assert!(!catalog.entries.is_empty(), "No translations in {source:?}");
    fs::create_dir_all(destination)?;
    fs::write(destination.join("toa.po"), catalog.to_string())
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=ui/translations");
    let output = Path::new(&env::var_os("OUT_DIR").unwrap()).join("translations");
    // Cargo reuses OUT_DIR, including catalogs for languages that were removed.
    if output.exists() {
        fs::remove_dir_all(&output)?;
    }
    for language in fs::read_dir("ui/translations")? {
        let language = language?;
        if language.file_type()?.is_dir() {
            let destination = output.join(language.file_name()).join("LC_MESSAGES");
            bundle_language(&language.path(), &destination)?;
        }
    }
    let config = slint_build::CompilerConfiguration::new().with_bundled_translations(output);
    slint_build::compile_with_config("ui/slint-project.json", config)
        .expect("failed to compile Toa's UI");
    Ok(())
}
