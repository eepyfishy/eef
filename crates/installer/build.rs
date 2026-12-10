#[path = "../../shared/windows_version.rs"]
#[allow(dead_code)] // Setup only needs the icon lookup.
mod windows_version;

const MANIFEST: &str = r#"
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false" />
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}" />
    </application>
  </compatibility>
</assembly>
"#;

fn main() -> std::io::Result<()> {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set("ProductName", "eef")
            .set("FileDescription", "eef per-user application installer")
            .set("CompanyName", "eef contributors")
            .set("LegalCopyright", "eef contributors. MIT licensed.")
            .set_manifest(MANIFEST);
        let icons = [("1", windows_version::APP_ICON)];
        for (id, path) in windows_version::icon_files(&icons) {
            resource.set_icon_with_id(&path, &id);
        }
        resource.compile()?;
    }
    Ok(())
}
