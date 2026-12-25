use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-env-changed=FH_EXTENSION_ID_FILE");
    let path = env::var("FH_EXTENSION_ID_FILE").unwrap_or_else(|_| "../extension-id.txt".into());
    println!("cargo:rerun-if-changed={path}");
    let id = fs::read_to_string(path).expect("missing extension-id.txt");
    let id = id.trim();
    assert!(id.len() == 32 && id.bytes().all(|c| (b'a'..=b'p').contains(&c)));
    println!("cargo:rustc-env=FH_EXTENSION_ID={id}");
    tauri_build::build()
}
