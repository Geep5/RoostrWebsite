//! The Mac's menu bar: what the app adds to the system's own menus. Their keys are the
//! window's shortcuts too, so a field with the caret can't keep them.

use nsh_core::desktop::MenuRole;
use nsh_core::element::desktop::{MenuItem, set_application_menu};

use crate::live::act;
use crate::palette::{self, Palette};
use crate::tips::keys_of;
use crate::{find, settings};

/// Sets the menu bar; phones and the web have none.
pub(crate) fn menu() {
    if cfg!(any(target_os = "ios", target_family = "wasm")) {
        return;
    }
    let item = |label: &str, does: &str, run: fn()| MenuItem::new(label).shortcut(keys_of(does)).on_select(run);
    set_application_menu(vec![
        MenuItem::submenu(
            "Roostr",
            [
                MenuItem::role(MenuRole::About),
                MenuItem::separator(),
                item("Settings…", "Settings", settings::open),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Hide),
                MenuItem::role(MenuRole::HideOthers),
                MenuItem::role(MenuRole::ShowAll),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Quit),
            ],
        ),
        MenuItem::submenu(
            "File",
            [
                item("New…", "Create", || palette::open(Palette::Make)),
                item("Search", "Search", || palette::open(Palette::Find)),
                item("Find in page", "Find in page", find::open),
                MenuItem::separator(),
                item("Close tab", "Close tab", || {
                    act(|s| {
                        let at = s.nav.active_index();
                        s.nav.close(at, &mut s.ui);
                    });
                }),
            ],
        ),
        MenuItem::submenu(
            "View",
            [
                item("Sidebar", "Hide sidebar", crate::shell::flip_sidebar),
                item("Chat and properties", "Hide chat and properties", crate::shell::flip_columns),
            ],
        ),
    ]);
}
