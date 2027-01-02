fn main() {
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    println!("cargo:rerun-if-changed=../../assets/osa.ico");
    // Windows must only look in its own folder for what this needs. Otherwise a file that
    // somebody put into the downloads would run with this program's rights.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("../../assets/osa.ico")
        .set("FileDescription", "OpenStage Audio Setup")
        .set("ProductName", "OpenStage Audio")
        // Without this, Windows asks for permission before people know what for.
        .set_manifest(MANIFEST);
    resource
        .compile_for("osa-setup")
        .expect("the icon and the manifest");
}

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>"#;
