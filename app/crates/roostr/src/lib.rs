//! Roostr on NSH. `roostr-core`'s state is the app's; [`live`] runs it on NSH's engine thread
//! and tells the views when it changed.

mod about;
mod band;
mod blockmenu;
mod blocks;
mod board;
pub mod boot;
mod calendar;
mod cards;
mod cells;
mod chat;
mod color;
mod column;
mod composer;
mod controls;
mod cover;
mod editor;
mod emoji;
mod file;
mod files;
mod filters;
mod find;
mod finder;
mod fonts;
mod gate;
mod graph;
mod grid;
mod handle;
mod head;
mod install;
mod into;
mod join;
mod lines;
mod list;
mod links;
mod linked;
pub mod live;
mod menu;
mod more;
mod motion;
mod moves;
mod net;
mod notes;
mod page;
mod palette;
mod phone;
mod pinned;
mod pictures;
mod property;
mod props;
mod repeat;
mod rows;
mod settings;
mod shell;
mod sidebar;
mod signs;
mod slash;
mod sorts;
mod sound;
mod space;
mod status;
mod strip;
mod sync_dot;
mod table;
mod tabs;
mod tags;
mod templates;
mod timeline;
mod tips;
mod uploads;
mod view_settings;
mod views_bar;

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
    sound::load();
    tags::sounds();
    menu::menu();
    // The app's own strip stands in for the title bar (`shell`).
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(34.0));
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    app_window().id("main").attributes(move || attributes.clone()).content(shell::shell)
}
