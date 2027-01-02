//! Gives the program its icon, and what Windows shows about it, such as in OBS. The icon is red, so
//! that nobody mixes it up with the Controller in the taskbar.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/mix.ico");
    if std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("../../assets/mix.ico")
        .set("FileDescription", "OSA Mix Player")
        .set("ProductName", "OpenStage Audio");
    resource.compile_for("osa-listen").expect("the icon");
}
