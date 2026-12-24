use std::{env, fs, path::PathBuf};

fn main() {
    google_desktop_client();
    let config =
        slint_build::CompilerConfiguration::new().with_bundled_translations("ui/translations");
    slint_build::compile_with_config("ui/slint-project.json", config)
        .expect("failed to compile Toa's UI");
}

// Only opt in at packaging time. Desktop client identifiers are public once
// shipped. Never copy a web client, tokens, or the entire source JSON.
fn google_desktop_client() {
    println!("cargo:rerun-if-env-changed=TOA_GOOGLE_OAUTH_FILE");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("google-desktop.json");
    let Some(path) = env::var_os("TOA_GOOGLE_OAUTH_FILE") else {
        fs::write(output, "").expect("could not reset Google desktop configuration");
        return;
    };
    let path = PathBuf::from(path);
    println!("cargo:rerun-if-changed={}", path.display());
    let bytes = fs::read(path).expect("could not read TOA_GOOGLE_OAUTH_FILE");
    let data: serde_json::Value = serde_json::from_slice(&bytes)
        .expect("TOA_GOOGLE_OAUTH_FILE must be a Google Desktop app JSON file");
    let desktop = &data["installed"];
    let id = desktop["client_id"].as_str().unwrap_or_default();
    let secret = desktop["client_secret"].as_str().unwrap_or_default();
    assert!(
        id.ends_with(".apps.googleusercontent.com") && !secret.trim().is_empty(),
        "TOA_GOOGLE_OAUTH_FILE must contain a Desktop app client ID and client secret"
    );
    let client = serde_json::json!({"client_id": id, "client_secret": secret});
    fs::write(output, client.to_string()).expect("could not write Google desktop configuration");
}
