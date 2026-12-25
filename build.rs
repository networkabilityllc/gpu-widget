fn main() {
    println!("cargo:rerun-if-changed=gpu-widget-clean.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("gpu-widget-clean.ico")
            .compile()
            .expect("Failed to compile Windows resources");
    }
}