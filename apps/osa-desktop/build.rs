//! Gives the programs their icon, and what Windows shows about them.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/osa.ico");
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    for (program, name) in [
        ("osa-controller", "OSA Controller"),
        ("osa-soundcard", "OSA Virtual Soundcard"),
    ] {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("../../assets/osa.ico")
            .set("FileDescription", name)
            .set("ProductName", "OpenStage Audio");
        resource.compile_for(program).expect("the icon");
    }
}
