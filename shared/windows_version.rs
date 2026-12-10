use std::{env, io, path::PathBuf, process::Command};

/// Application icon shared by eef, eefn, the tray and the installers.
pub const APP_ICON: &str = "eve-app.ico";

pub fn embed(product: &str, description: &str) -> io::Result<()> {
    embed_with_icons(product, description, &[("1", APP_ICON)])
}

/// Icon files in `assets/icons` that exist, as absolute paths. A missing file
/// leaves the build unchanged, so logo files can be added later as drop-ins.
pub fn icon_files(icons: &[(&str, &str)]) -> Vec<(String, String)> {
    let manifest = env::var_os("CARGO_MANIFEST_DIR").expect("Cargo supplies it");
    let directory = PathBuf::from(manifest).join("../../assets/icons");
    println!("cargo:rerun-if-changed={}", directory.display());
    let mut found = Vec::new();
    for (id, name) in icons {
        let path = directory.join(name);
        if path.is_file() {
            let path = path.canonicalize().unwrap_or(path);
            // Resource scripts accept forward slashes without escaping.
            let text = path.to_string_lossy();
            let text = text.trim_start_matches(r"\\?\").replace('\\', "/");
            found.push((id.to_string(), text));
        }
    }
    found
}

pub fn embed_with_icons(
    product: &str,
    description: &str,
    icons: &[(&str, &str)],
) -> io::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../shared/windows_version.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }

    let mut resource = winresource::WindowsResource::new();
    resource
        .set("ProductName", product)
        .set("FileDescription", description)
        .set("OriginalFilename", &format!("{product}.exe"))
        .set("CompanyName", "eef contributors")
        .set("LegalCopyright", "eef contributors. MIT licensed.");
    for (id, path) in icon_files(icons) {
        resource.set_icon_with_id(&path, &id);
    }
    match env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => resource.compile(),
        Ok("gnu") => {
            let directory = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo supplies OUT_DIR"));
            let script = directory.join("version.rc");
            let object = directory.join("version.o");
            resource.write_resource_file(&script)?;

            println!("cargo:rerun-if-env-changed=WINDRES");
            let compiler = env::var_os("WINDRES").unwrap_or_else(|| "windres".into());
            let mut command = Command::new(compiler);
            let target = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
                Ok("x86_64") => Some("pe-x86-64"),
                Ok("x86") => Some("pe-i386"),
                _ => None,
            };
            if let Some(target) = target {
                command.args(["--target", target]);
            }
            let status = command
                .args(["-O", "coff"])
                .arg(script)
                .arg(&object)
                .status()?;
            if !status.success() {
                return Err(io::Error::other(
                    "Could not compile Windows version metadata",
                ));
            }
            // Linking a resource library would also put the node's metadata in
            // the coordinator, which uses the node crate as a library.
            println!("cargo:rustc-link-arg-bin={product}={}", object.display());
            Ok(())
        }
        _ => Err(io::Error::other(
            "Unsupported Windows resource compiler target",
        )),
    }
}
