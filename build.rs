fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("UI failed to compile");
    #[cfg(windows)]
    winresource::WindowsResource::new().set_icon("assets/logo.ico").compile().expect("icon failed to compile");
}
