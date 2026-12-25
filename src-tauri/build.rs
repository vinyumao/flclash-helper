use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-env-changed=FH_EXTENSION_ID_FILE");
    let path = env::var("FH_EXTENSION_ID_FILE").unwrap_or_else(|_| "../extension-id.txt".into());
    println!("cargo:rerun-if-changed={path}");
    let id = fs::read_to_string(path).expect("missing extension-id.txt");
    let id = id.trim();
    assert!(id.len() == 32 && id.bytes().all(|c| (b'a'..=b'p').contains(&c)));
    println!("cargo:rustc-env=FH_EXTENSION_ID={id}");
    println!("cargo:rerun-if-changed=../extension/manifest.json");
    let manifest: serde_json::Value =
        serde_json::from_slice(include_bytes!("../extension/manifest.json")).unwrap();
    let version = manifest["version"]
        .as_str()
        .expect("missing extension version");
    assert!(
        version.split('.').count() == 3 && version.split('.').all(|s| s.parse::<u16>().is_ok())
    );
    println!("cargo:rustc-env=FH_EXTENSION_VERSION={version}");
    tauri_build::build()
}
