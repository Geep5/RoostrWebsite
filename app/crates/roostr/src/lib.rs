//! Roostr on NSH. `roostr-core`'s state is the app's; [`live`] runs it on NSH's engine thread
//! and tells the views when it changed.

mod about;
mod blocks;
pub mod boot;
mod cards;
mod chat;
mod color;
mod composer;
mod controls;
mod cover;
mod files;
mod gate;
mod graph;
mod handle;
mod linked;
pub mod live;
mod more;
mod page;
mod palette;
mod phone;
mod property;
mod props;
mod repeat;
mod rows;
mod settings;
mod shell;
mod sidebar;
mod slash;
mod space;
mod status;
mod table;
mod tabs;

use nsh_core::{element::desktop::window as app_window, prelude::*};

#[native_module("roostr/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

#[component]
pub fn App() -> impl IntoElement {
    live::start(boot::state());
    settings::apply_theme();
    app_window().id("main").content(shell::shell)
}
