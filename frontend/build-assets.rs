// Shared build helper, included by both Cargo build scripts.
// Compilation embeds a prebuilt, finite asset set. Cargo does not download
// npm packages, launch an installer, or search for assets at runtime.
use std::{env, fs, path::{Path, PathBuf}};

fn regular(path: &Path) {
    let meta = fs::symlink_metadata(path).unwrap_or_else(|e|
        panic!("Missing frontend asset {}: {e}. Run npm run prepare:ui in frontend first (requires committed package-lock.json).", path.display()));
    assert!(meta.is_file() && !meta.file_type().is_symlink(), "Invalid frontend asset: {}", path.display());
}

fn literal(path: &Path) -> String {
    format!("{:?}", path.to_str().expect("Frontend paths must be Unicode"))
}

pub fn embed() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../frontend");
    let dist = root.join("dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    println!("cargo:rerun-if-changed={}", root.join("build-assets.rs").display());
    let index = dist.join("index.html");
    let client = dist.join("client.html");
    regular(&index);
    regular(&client);
    for html in [&index,&client] {
        assert!(fs::read_to_string(html).expect("Read frontend HTML").contains("__LYRA_UI_REVISION__"), "Frontend {} is missing its UI revision marker", html.display());
    }
    let assets = dist.join("ui-assets");
    let metadata = fs::symlink_metadata(&assets).expect("Missing compiled frontend assets; run npm run build in frontend");
    assert!(metadata.is_dir() && !metadata.file_type().is_symlink(), "Invalid frontend asset directory");

    let mut files = fs::read_dir(&assets).expect("Read frontend assets")
        .map(|entry| entry.expect("Read frontend asset entry").path()).collect::<Vec<_>>();
    files.sort();
    assert!(!files.is_empty(), "Frontend build produced no assets");
    let mut entries = String::new();
    let mut script_count = 0;
    let mut css_count = 0;
    for path in files {
        regular(&path);
        let name = path.file_name().and_then(|v| v.to_str()).expect("Invalid frontend asset name");
        assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')), "Unsafe asset name");
        let mime = match path.extension().and_then(|v| v.to_str()) {
            Some("js") => { script_count += 1; "text/javascript; charset=utf-8" },
            Some("css") => { css_count += 1; "text/css; charset=utf-8" },
            Some("svg") => "image/svg+xml",
            Some("woff2") => "font/woff2",
            Some("png") => "image/png",
            Some("webp") => "image/webp",
            _ => panic!("Unexpected frontend asset: {name}"),
        };
        entries.push_str(&format!("    ({:?}, {:?}, include_bytes!({})),\n", format!("/ui-assets/{name}"), mime, literal(&path)));
    }
    assert!(script_count >= 2 && css_count >= 1, "Incomplete multi-entry frontend build");
    let generated = format!(
        "#[allow(dead_code)]\npub const DASHBOARD_HTML: &str = include_str!({});\n#[allow(dead_code)]\npub const CLIENT_HTML: &str = include_str!({});\npub const ASSETS: &[(&str, &str, &[u8])] = &[\n{}];\n",
        literal(&index), literal(&client), entries);
    fs::write(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("embedded-ui.rs"), generated)
        .expect("Write embedded frontend asset table");
}
