//! `cargo run`: the app on this Mac.

#[cfg(target_os = "macos")]
fn main() -> impl std::process::Termination {
    use nsh_platform_macos::{AppOptions, AppSource, Root, run_app};
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let theme = nsh_base::Theme::from_json(include_str!("../theme.json")).expect("a valid theme");
    run_app(
        AppSource::Rust(Root::of::<roostr::App>().tokens(theme.into_tokens()).app_id("space.roostr.next")),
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
