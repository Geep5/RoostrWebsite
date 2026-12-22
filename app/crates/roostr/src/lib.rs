//! Roostr on NSH. `roostr-core`'s state is the app's; [`live`] runs it on NSH's engine thread
//! and tells the views when it changed.

mod blocks;
pub mod boot;
mod cards;
mod chat;
mod composer;
mod controls;
mod files;
mod gate;
mod handle;
pub mod live;
mod more;
mod page;
mod palette;
mod phone;
mod props;
mod shell;
mod sidebar;
mod slash;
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
    app_window().id("main").content(shell::shell)
}
