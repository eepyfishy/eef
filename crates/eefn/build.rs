#[path = "../../shared/windows_version.rs"]
mod windows_version;

fn main() -> std::io::Result<()> {
    dashboard()?;
    windows_version::embed("eefn", "eef node")
}

/// The dashboard's files, compressed so that eefn stays small
/// (src/dashboard.rs opens them).
fn dashboard() -> std::io::Result<()> {
    use std::{env, fs, io::Write, path::PathBuf};
    let from = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"))
        .join("../../modules/eef.dashboard");
    let to = PathBuf::from(env::var("OUT_DIR").expect("cargo sets it")).join("dashboard.zip");
    let mut kept = zip::ZipWriter::new(fs::File::create(to)?);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(9));
    for name in ["index.html", "app.js", "app.css", "icon.svg"] {
        let file = from.join(name);
        println!("cargo:rerun-if-changed={}", file.display());
        kept.start_file(name, options)?;
        kept.write_all(&fs::read(file)?)?;
    }
    kept.finish()?;
    Ok(())
}
