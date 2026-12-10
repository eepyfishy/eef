#[path = "../../shared/windows_version.rs"]
mod windows_version;

fn main() -> std::io::Result<()> {
    // The logo pair lets the tray match the taskbar theme; resource IDs are
    // read back in src/platform.rs.
    let icons = [
        ("1", windows_version::APP_ICON),
        ("101", "eve-tray-light-on-dark.ico"),
        ("102", "eve-tray-dark-on-light.ico"),
    ];
    windows_version::embed_with_icons("eef-tray", "eef tray", &icons)
}
