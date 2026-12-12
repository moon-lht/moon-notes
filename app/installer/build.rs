// Embeds MoonNotes.exe (compressed) in the installer.
// By default it is taken from the app's release build; set MOONNOTES_EXE to use another one.
fn main() {
    let exe = std::env::var("MOONNOTES_EXE").unwrap_or_else(|_| "../src-tauri/target/release/MoonNotes.exe".into());
    println!("cargo:rerun-if-changed={exe}");
    println!("cargo:rerun-if-env-changed=MOONNOTES_EXE");
    let data = std::fs::read(&exe).unwrap_or_else(|e| panic!("can't find {exe} (build the app first): {e}"));
    let compressed = miniz_oxide::deflate::compress_to_vec(&data, 10);
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("payload.z");
    std::fs::write(out, compressed).unwrap();
    tauri_build::build()
}
