//! Roostr on NSH. `roostr-core`'s state is the app's; [`live`] runs it on NSH's engine thread
//! and tells the views when it changed.

mod blocks;
pub mod boot;
mod cards;
mod chat;
mod composer;
mod controls;
mod cover;
mod files;
mod find;
mod fonts;
mod gate;
mod graph;
mod handle;
mod install;
mod join;
pub mod live;
mod menu;
mod more;
mod moves;
mod page;
mod palette;
mod phone;
mod props;
mod repeat;
mod rows;
mod settings;
mod shell;
mod sidebar;
mod slash;
mod space;
mod status;
mod sync_dot;
mod table;
mod tabs;
mod tips;

/// When this app was built.
pub(crate) const BUILT: &str = env!("ROOSTR_BUILT");

use nsh_core::desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::{element::desktop::window as app_window, prelude::*};

#[native_module("roostr/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

#[component]
pub fn App() -> impl IntoElement {
    live::start(boot::state());
    settings::apply_theme();
    fonts::apply();
    menu::menu();
    // The app's own strip stands in for the title bar (`shell`).
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(34.0));
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    app_window().id("main").attributes(move || attributes.clone()).content(shell::shell)
}
