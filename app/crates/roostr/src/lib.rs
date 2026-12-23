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
mod gate;
mod graph;
mod handle;
pub mod live;
mod more;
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

/// When this app was built.
pub(crate) const BUILT: &str = env!("ROOSTR_BUILT");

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
