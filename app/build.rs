fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");

    // Give the Windows exe its icon (shortcuts, taskbar, installed-apps list).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../packaging/windows/yappatone.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../packaging/windows/yappatone.ico");
        res.set("ProductName", "Yappatone");
        res.set("FileDescription", "Yappatone");
        if let Err(e) = res.compile() {
            // Cross-builds without a resource compiler still work, just without the icon.
            println!("cargo:warning=couldn't embed the Windows icon: {e}");
        }
    }
}
