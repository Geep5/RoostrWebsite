//! `cargo run`: the app on this Mac.

#[cfg(target_os = "macos")]
fn main() -> impl std::process::Termination {
    use nsh_platform_macos::{AppOptions, AppSource, Root, run_app};
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    run_app(
        AppSource::Rust(Root::of::<roostr::App>()),
        AppOptions {
            title: "Roostr".to_owned(),
            size: (1440, 900),
            ..Default::default()
        },
    )
}

#[cfg(not(target_os = "macos"))]
fn main() {
    panic!("use nsh run for the iPhone and the web");
}
