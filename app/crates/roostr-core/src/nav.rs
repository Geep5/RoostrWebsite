//! Navigation: routes, the per-space tab strip and one global back/forward
//! history.
//!
//! Navigating replaces the active tab's route (browser model). Which tabs
//! each space has, in order, is shared by this person's devices: the strips
//! live in the private preferences object's [`OPEN_TABS_FIELD`], written
//! [`TABS_WRITE_DELAY`] after the last change (when they differ from what is
//! stored) and read back at every refresh, where another device's change
//! replaces the strip in place. Which tab is selected is this device's own:
//! it persists, with a copy of the strips, in [`UiState`] under
//! `roostr.tabs.spaces`. A tab whose object is binned or vanishes closes.
//!
//! On a phone ([`Navigator::set_phone`]) moving around does not touch the
//! tabs: a screen opened from a list shows outside them, and only opening
//! or closing a tab changes the strip.
//!
//! The navigator is [`crate::State::nav`]; methods that persist take the
//! state's [`crate::State::ui`] (`s.nav.back(&mut s.ui)`), and a change of
//! route, space or tabs reaches the [`crate::State::on_nav`] listeners at the
//! next [`crate::State::poll`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use roostr_rt::Task;
use serde::{Deserialize, Serialize};

use crate::State;
use crate::types::Value;
use crate::ui_state::UiState;

const TABS_KEY: &str = "roostr.tabs.spaces";
const ACTIVE_SPACE_KEY: &str = "glon.channel";
/// The space home's path: a strip of only this tab has nothing open.
const HOME_PATH: &str = "/app";
/// The browsing tab: the strip's first. Going somewhere (a sidebar click, a link, Back) shows
/// the page there, unless another tab shows it; the other tabs keep the pages they were opened
/// on ([`Navigator::open_tab`]).
pub const BROWSING: usize = 0;

/// The preferences field holding the open tabs ([`OpenTabs`]).
pub const OPEN_TABS_FIELD: &str = "open_tabs";
/// A change to the tabs is written this long after the last one.
pub const TABS_WRITE_DELAY: Duration = Duration::from_secs(2);

/// The open tabs this person's devices share: space id -> its strip's route
/// paths ([`Route::path`]), in order. A space with nothing open has no entry.
pub type OpenTabs = BTreeMap<String, Vec<String>>;

/// `open_tabs` as the preferences store it: a map of string lists.
pub fn open_tabs_value(tabs: &OpenTabs) -> Value {
    Value::map(
        tabs.iter()
            .map(|(space, paths)| {
                let paths = paths.iter().map(Value::string).collect();
                (space.clone(), Value::values(paths))
            })
            .collect(),
    )
}

/// The open tabs a stored `open_tabs` holds; strips with nothing open drop out.
pub fn open_tabs_from(value: &Value) -> OpenTabs {
    let Some(entries) = value.entries() else {
        return OpenTabs::new();
    };
    entries
        .iter()
        .map(|(space, paths)| {
            let paths: Vec<String> = paths
                .items()
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            (space.clone(), paths)
        })
        .filter(|(_, paths)| !is_empty_strip(paths))
        .collect()
}

/// A strip with nothing open: no tabs, or the one space-home tab.
fn is_empty_strip(paths: &[String]) -> bool {
    paths.is_empty() || paths == [HOME_PATH]
}

/// One screen of the app (`/app/...` routes) or the website (`/`, `/guide`,
/// `/privacy`, `/office`, `/j#<blob>`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Route {
    /// `/app`: the space home.
    Home,
    /// `/app/object/:id`: any object; the object page dispatches on its type.
    Object(String),
    /// `/app/graph?focus=<id>`.
    Graph { focus: Option<String> },
    /// `/app/chat/:id`: full-screen discussion.
    Chat(String),
    /// Website pages, shown inside the app window.
    Site(SitePage),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SitePage {
    /// `/`: the landing page.
    Landing,
    /// `/guide`.
    Guide,
    /// `/privacy`.
    Privacy,
    /// `/office`: the isometric Roostr office, one floor per role.
    Office,
    /// `/j#<blob>`: a space join request (`r2.` + base64url JSON).
    Join(String),
}

impl Route {
    /// The web path, which is what tabs persist (the focus query is dropped,
    /// like `pathname`).
    pub fn path(&self) -> String {
        match self {
            Self::Home => "/app".into(),
            Self::Object(id) => format!("/app/object/{id}"),
            Self::Graph { .. } => "/app/graph".into(),
            Self::Chat(id) => format!("/app/chat/{id}"),
            Self::Site(SitePage::Landing) => "/".into(),
            Self::Site(SitePage::Guide) => "/guide".into(),
            Self::Site(SitePage::Privacy) => "/privacy".into(),
            Self::Site(SitePage::Office) => "/office".into(),
            Self::Site(SitePage::Join(blob)) => format!("/j#{blob}"),
        }
    }

    /// The route for a web path. The join page takes its blob from the
    /// fragment (`location.hash`), whatever the query.
    pub fn parse(path: &str) -> Self {
        let (path, hash) = path.split_once('#').unwrap_or((path, ""));
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        match path {
            "/" => return Self::Site(SitePage::Landing),
            "/guide" => return Self::Site(SitePage::Guide),
            "/privacy" => return Self::Site(SitePage::Privacy),
            "/office" => return Self::Site(SitePage::Office),
            "/j" => return Self::Site(SitePage::Join(hash.to_string())),
            _ => {}
        }
        if let Some(id) = path.strip_prefix("/app/object/").filter(|s| !s.is_empty()) {
            return Self::Object(id.to_string());
        }
        if let Some(id) = path.strip_prefix("/app/chat/").filter(|s| !s.is_empty()) {
            return Self::Chat(id.to_string());
        }
        if path == "/app/graph" {
            let focus = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("focus="))
                .map(str::to_string);
            return Self::Graph { focus };
        }
        Self::Home
    }

    /// The object this route shows, if any.
    pub fn object_id(&self) -> Option<&str> {
        match self {
            Self::Object(id) | Self::Chat(id) => Some(id),
            Self::Graph { focus } => focus.as_deref(),
            Self::Home | Self::Site(_) => None,
        }
    }

    /// A page of a space's workspace (an object, a chat, the graph): not
    /// the space home or a website page.
    pub fn is_workspace_page(&self) -> bool {
        matches!(self, Self::Object(_) | Self::Chat(_) | Self::Graph { .. })
    }

    /// Whether the address bar's `url` already names this route: the same
    /// pathname, parsing to the same web path. Its query and any parameter
    /// [`Self::path`] drops stay in the address (`/j?utm=x#r2.…`,
    /// `/app/graph?focus=<id>`).
    pub fn shown_by(&self, url: &str) -> bool {
        fn pathname(url: &str) -> &str {
            url.split(['?', '#']).next().unwrap_or_default()
        }
        let path = self.path();
        pathname(url) == pathname(&path) && Self::parse(url).path() == path
    }

    /// The browser tab's title. An object page
    /// names its object (`object_name`: `None` until it has loaded); pages
    /// that set none (the space home, a chat) show the app shell's `Roostr`.
    pub fn title(&self, object_name: Option<&str>) -> String {
        match self {
            Self::Object(_) => {
                let name = match object_name {
                    None => "Loading…",
                    Some("") => "Untitled",
                    Some(name) => name,
                };
                format!("{name} — glon")
            }
            Self::Graph { .. } => "Graph — Roostr".into(),
            Self::Home | Self::Chat(_) => "Roostr".into(),
            Self::Site(SitePage::Landing) => {
                "Roostr — the workspace people and agents share".into()
            }
            Self::Site(SitePage::Guide) => "Guide — Roostr".into(),
            Self::Site(SitePage::Privacy) => "Privacy — Roostr".into(),
            Self::Site(SitePage::Office) => "Office — Roostr".into(),
            Self::Site(SitePage::Join(_)) => "Join a space — Roostr".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    /// Process-local identity (survives reordering).
    pub uid: u64,
    pub route: Route,
}

/// A space's strip as this device keeps it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// The strip's route paths: this device's copy of the shared list.
    paths: Vec<String>,
    /// The selected tab (this device's own; never shared).
    active: usize,
    /// The selected tab's path: the selection by route, where the strip
    /// changed since.
    active_path: String,
    /// `paths` follows the shared list. A strip saved before tabs synced (or
    /// changed before this launch first read them) merges into the shared
    /// list once, at the first read.
    synced: bool,
}

/// Where Back and Forward go: the routes shown, and which of them is shown now.
#[derive(Clone, Debug)]
struct History {
    routes: Vec<Route>,
    at: usize,
}

impl History {
    fn new(route: Route) -> Self {
        Self { routes: vec![route], at: 0 }
    }

    /// `route` shows now, after what showed until now; what Forward led to goes.
    fn push(&mut self, route: Route) {
        if self.routes[self.at] == route {
            return;
        }
        self.routes.truncate(self.at + 1);
        self.routes.push(route);
        self.at = self.routes.len() - 1;
    }

    /// Neither Back nor Forward leads to `route` any more; what shows now stays.
    fn forget(&mut self, route: &Route) {
        let shown = self.at;
        self.at -= self.routes[..shown].iter().filter(|r| *r == route).count();
        let mut ix = 0..;
        self.routes.retain(|r| ix.next() == Some(shown) || r != route);
    }
}

pub struct Navigator {
    tabs: Vec<Tab>,
    active: usize,
    /// Active space id; "" until the store knows the spaces.
    space: String,
    saved: HashMap<String, Saved>,
    /// The shown space's.
    history: History,
    /// The other spaces', as they were left: Back stays in its space.
    histories: HashMap<String, History>,
    next_uid: u64,
    /// What the preferences hold, as last read or written; `None` until the
    /// first read of this vault.
    pub(crate) stored: Option<OpenTabs>,
    /// A strip changed since the write was last scheduled.
    pub(crate) changed: bool,
    /// The debounced write ([`TABS_WRITE_DELAY`]); dropping it cancels.
    pub(crate) write: Option<Task<()>>,
    /// Objects found binned or vanished this session: a stale list from
    /// another device does not bring their tabs back.
    binned: HashSet<String>,
    /// The phone shell shows: moving around leaves the tabs alone.
    phone: bool,
    /// On a phone, the route shown outside the tabs (a screen opened from a
    /// list, the space home); `None` while a tab shows.
    loose: Option<Route>,
    /// The route, the space or the tabs changed since the listeners were last
    /// told ([`State::poll`]).
    pub(crate) moved: bool,
    /// Roostr Ext's side panel frames one page ([`Self::set_alone`]): no space's tabs are
    /// restored over it and none are saved from it.
    alone: bool,
}

impl Navigator {
    /// A navigator at the space home with the tab strips `ui` saved. The
    /// [`State`] makes its own; a browser tab that shows a website page
    /// before its vault opens makes one first and moves it into the state
    /// (`s.nav = nav`) so the page's history stays.
    pub fn new(ui: &UiState) -> Self {
        Self {
            tabs: vec![Tab {
                uid: 1,
                route: Route::Home,
            }],
            active: 0,
            space: String::new(),
            saved: ui.get(TABS_KEY).unwrap_or_default(),
            history: History::new(Route::Home),
            histories: HashMap::new(),
            next_uid: 2,
            stored: None,
            changed: false,
            write: None,
            binned: HashSet::new(),
            phone: false,
            loose: None,
            moved: false,
            alone: false,
        }
    }

    /// The side panel's page stays put: switching space (the app does at start, once it knows
    /// the spaces) and tabs arriving from another device leave it showing, and nothing this
    /// frame does is written to the shared tab lists.
    pub fn set_alone(&mut self) {
        self.alone = true;
    }

    /// The space the app last had open (`glon.channel`).
    pub fn remembered_space(ui: &UiState) -> Option<String> {
        ui.get(ACTIVE_SPACE_KEY)
    }

    /// The route shown: the active tab's, or on a phone the screen opened
    /// outside the tabs.
    pub fn route(&self) -> &Route {
        self.loose.as_ref().unwrap_or(&self.tabs[self.active].route)
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn space(&self) -> &str {
        &self.space
    }

    pub fn can_go_back(&self) -> bool {
        self.history.at > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.history.at + 1 < self.history.routes.len()
    }

    fn uid(&mut self) -> u64 {
        self.next_uid += 1;
        self.next_uid
    }

    /// Go to `route` in the active tab (`goto` + `tabs.sync`); on a phone,
    /// outside the tabs.
    pub fn navigate(&mut self, route: Route, ui: &mut UiState) {
        if *self.route() == route {
            return;
        }
        self.history.push(route.clone());
        self.show(route, false, ui);
    }

    /// Show `route`: in the tab already showing it, else in the browsing tab ([`BROWSING`]),
    /// or with `in_place` (a redirect) in the active tab.
    fn show(&mut self, route: Route, in_place: bool, ui: &mut UiState) {
        self.reopened(&route);
        if self.phone {
            self.loose = Some(route);
        } else if let Some(open) = self.tab_showing(&route) {
            // Already open in another tab: go there rather than open it twice.
            self.active = open;
            self.save(ui);
        } else {
            self.put(route, in_place);
            self.save(ui);
        }
        self.moved = true;
    }

    /// Put `route` in the browsing tab and show it there; with `in_place`, in the active tab.
    /// The other tabs keep their pages.
    fn put(&mut self, route: Route, in_place: bool) {
        if !in_place {
            self.active = BROWSING;
        }
        self.tabs[self.active].route = route;
    }

    /// The tab other than the active one that already shows `route`, for a route that gets
    /// at most one tab ([`one_tab`]).
    fn tab_showing(&self, route: &Route) -> Option<usize> {
        if !one_tab(route) {
            return None;
        }
        self.tabs
            .iter()
            .enumerate()
            .find(|(i, t)| *i != self.active && t.route == *route)
            .map(|(i, _)| i)
    }

    /// Show `route` in the active tab in place of the current route, in
    /// history too: Back does not return to what it replaced.
    pub fn replace(&mut self, route: Route, ui: &mut UiState) {
        if *self.route() == route {
            return;
        }
        self.history.routes[self.history.at] = route.clone();
        self.show(route, true, ui);
    }

    pub fn back(&mut self, ui: &mut UiState) {
        if self.can_go_back() {
            self.history.at -= 1;
            self.show(self.history.routes[self.history.at].clone(), false, ui);
        }
    }

    pub fn forward(&mut self, ui: &mut UiState) {
        if self.can_go_forward() {
            self.history.at += 1;
            self.show(self.history.routes[self.history.at].clone(), false, ui);
        }
    }

    /// `tabs.open(path, background)`: a tab of its own for `route`, at the end of the strip. A
    /// page already open isn't opened twice: its tab shows, or, when it's the browsing tab's,
    /// it moves to a tab of its own and the browsing tab goes back to the space home.
    pub fn open_tab(&mut self, route: Route, background: bool, ui: &mut UiState) {
        self.reopened(&route);
        if one_tab(&route)
            && let Some(open) = self.tabs.iter().position(|t| t.route == route)
        {
            if open != BROWSING || self.phone {
                self.activate(open, ui);
                return;
            }
            let following = self.active == BROWSING && self.loose.is_none() && !self.phone;
            let uid = self.uid();
            self.tabs[BROWSING].route = Route::Home;
            self.tabs.push(Tab { uid, route });
            if following || background {
                if following {
                    self.active = self.tabs.len() - 1;
                }
                self.save(ui);
                self.moved = true;
            } else {
                self.activate(self.tabs.len() - 1, ui);
            }
            return;
        }
        let uid = self.uid();
        self.tabs.push(Tab {
            uid,
            route: route.clone(),
        });
        if background {
            self.save(ui);
            self.moved = true;
        } else {
            self.active = self.tabs.len() - 1;
            self.loose = None;
            self.history.push(route);
            self.save(ui);
            self.moved = true;
        }
    }

    /// Show tab `index` (on a phone, also when it is the selected tab while
    /// a screen outside the tabs shows).
    pub fn activate(&mut self, index: usize, ui: &mut UiState) {
        if index >= self.tabs.len() || (index == self.active && self.loose.is_none()) {
            return;
        }
        self.active = index;
        self.loose = None;
        self.history.push(self.route().clone());
        self.save(ui);
        self.moved = true;
    }

    /// Reorder: `to` is the index in the list without the moved tab. The browsing tab stays
    /// first.
    pub fn move_tab(&mut self, from: usize, to: usize, ui: &mut UiState) {
        if from >= self.tabs.len() || from == BROWSING {
            return;
        }
        let active_uid = self.tabs[self.active].uid;
        let tab = self.tabs.remove(from);
        let to = to.clamp(BROWSING + 1, self.tabs.len());
        self.tabs.insert(to, tab);
        self.active = self
            .tabs
            .iter()
            .position(|t| t.uid == active_uid)
            .unwrap_or(0);
        self.save(ui);
    }

    /// Close tab `index`. The selection moves to its right neighbour, else
    /// its left; closing the last tab leaves the space home. The browsing tab
    /// stays, back at the space home. On a phone the screen stays.
    pub fn close(&mut self, index: usize, ui: &mut UiState) {
        if index >= self.tabs.len() {
            return;
        }
        let before = self.route().clone();
        if index == BROWSING && self.tabs.len() > 1 && !self.phone {
            self.tabs[BROWSING].route = Route::Home;
            self.save(ui);
            self.strip_changed(before);
            return;
        }
        if self.phone && index == self.active && self.loose.is_none() {
            self.loose = Some(before.clone());
        }
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            let uid = self.uid();
            self.tabs.push(Tab {
                uid,
                route: Route::Home,
            });
            self.active = 0;
        } else if index < self.active {
            self.active -= 1;
        } else if index == self.active {
            self.active = self.active.min(self.tabs.len() - 1);
        }
        self.save(ui);
        self.strip_changed(before);
    }

    /// Switch to `space`, restoring its saved tab strip (`tabs.use`) and
    /// this device's selection in it. When it has none, the strip starts at
    /// the space home. A workspace page opened before any space was picked
    /// (a click in the sidebar the shell shows meanwhile) stays open, in the
    /// restored strip's active tab. Back and Forward go where they did when the
    /// space was left.
    pub fn use_space(&mut self, space: &str, ui: &mut UiState) {
        if self.space == space {
            return;
        }
        if self.alone {
            self.space = space.to_string();
            self.moved = true;
            return;
        }
        let opened = (self.space.is_empty() && self.route().is_workspace_page())
            .then(|| self.route().clone());
        self.save(ui);
        let left = std::mem::replace(&mut self.space, space.to_string());
        ui.set(ACTIVE_SPACE_KEY, &space);
        let saved = self.saved.get(space).cloned().unwrap_or_default();
        let paths = unique_paths(&saved.paths);
        let mut tabs: Vec<Tab> = Vec::with_capacity(paths.len());
        for path in &paths {
            let uid = self.uid();
            tabs.push(Tab {
                uid,
                route: Route::parse(path),
            });
        }
        if tabs.is_empty() {
            let uid = self.uid();
            tabs.push(Tab {
                uid,
                route: Route::Home,
            });
        }
        self.active = tabs
            .iter()
            .position(|t| !saved.active_path.is_empty() && t.route.path() == saved.active_path)
            .unwrap_or(saved.active.min(tabs.len() - 1));
        self.tabs = tabs;
        self.loose = None;
        if let Some(route) = opened {
            match self.tab_showing(&route) {
                Some(open) => self.active = open,
                None => self.put(route, false),
            }
            self.save(ui);
        }
        let shown = self.route().clone();
        // What showed before any space was picked leads into the first.
        if !left.is_empty() {
            let kept = self.histories.remove(space).unwrap_or_else(|| History::new(shown.clone()));
            self.histories.insert(left, std::mem::replace(&mut self.history, kept));
        }
        self.history.push(shown);
        self.moved = true;
    }

    /// Drop a space's saved strip and its history (space deleted or left).
    pub fn forget(&mut self, space: &str, ui: &mut UiState) {
        self.histories.remove(space);
        if self.saved.remove(space).is_some() {
            self.changed = true;
            ui.set(TABS_KEY, &self.saved);
        }
    }

    /// The phone shell shows (`true`) or the desktop's does. Back on the
    /// desktop, a screen a phone showed outside the tabs shows in them: in
    /// the tab showing its route, else in the active tab (the space home
    /// leaves the active tab as it was).
    pub fn set_phone(&mut self, phone: bool, ui: &mut UiState) {
        if self.phone == phone {
            return;
        }
        self.phone = phone;
        let Some(route) = self.loose.take() else {
            return;
        };
        if let Some(index) = self.tabs.iter().position(|t| t.route == route) {
            self.active = index;
        } else if route.is_workspace_page() {
            self.put(route.clone(), false);
        }
        self.save(ui);
        self.strip_changed(route);
    }

    /// The shared tab lists as this device knows them.
    pub fn open_tabs(&self) -> OpenTabs {
        self.saved
            .iter()
            .filter(|(_, saved)| saved.synced && !is_empty_strip(&saved.paths))
            .map(|(space, saved)| (space.clone(), saved.paths.clone()))
            .collect()
    }

    /// Another account: neither the tabs of the one before nor the space it was in stay, here or
    /// on this device.
    pub(crate) fn start_over(&mut self, ui: &mut UiState) {
        ui.remove(TABS_KEY);
        ui.remove(ACTIVE_SPACE_KEY);
        let uid = self.uid();
        *self = Self {
            next_uid: uid,
            phone: self.phone,
            alone: self.alone,
            ..Self::new(ui)
        };
        self.tabs[0].uid = uid;
        self.moved = true;
    }

    /// A new vault opened: its preferences are unread.
    pub(crate) fn vault_opened(&mut self) {
        self.stored = None;
        self.changed = false;
        self.write = None;
        self.binned.clear();
    }

    /// The preferences' open tabs as a refresh read them (`None`: they could
    /// not be read). The first read merges in, once, the strips this device
    /// saved before tabs synced; later, another device's change replaces
    /// the strips in place - except the shown one while a change of this
    /// device waits for its write.
    pub(crate) fn landed(&mut self, remote: Option<OpenTabs>, ui: &mut UiState) {
        let mut remote = match (remote, &self.stored) {
            (Some(remote), _) => remote,
            // No preferences yet: nothing is shared so far.
            (None, None) => OpenTabs::new(),
            // A failed read changes nothing.
            (None, Some(_)) => return,
        };
        if !self.binned.is_empty() {
            for paths in remote.values_mut() {
                paths.retain(|p| !shows_any(p, &self.binned));
            }
            remote.retain(|_, paths| !is_empty_strip(paths));
        }
        match &self.stored {
            Some(stored) if *stored == remote => return,
            Some(_) => {
                let keep = self.write.is_some().then(|| self.space.clone());
                let spaces: HashSet<String> =
                    self.saved.keys().chain(remote.keys()).cloned().collect();
                for space in spaces {
                    if keep.as_ref() == Some(&space) {
                        continue;
                    }
                    let paths = remote.get(&space).cloned().unwrap_or_default();
                    let saved = self.saved.entry(space).or_default();
                    saved.paths = paths;
                    saved.synced = true;
                }
            }
            None => {
                for (space, saved) in &mut self.saved {
                    let mut paths = remote.get(space).cloned().unwrap_or_default();
                    if !saved.synced {
                        for path in &saved.paths {
                            if path != HOME_PATH && !paths.contains(path) {
                                paths.push(path.clone());
                            }
                        }
                    }
                    saved.paths = paths;
                    saved.synced = true;
                }
                for (space, paths) in &remote {
                    self.saved.entry(space.clone()).or_insert_with(|| Saved {
                        paths: paths.clone(),
                        synced: true,
                        ..Saved::default()
                    });
                }
            }
        }
        if self.open_tabs() != remote {
            self.changed = true;
        }
        self.stored = Some(remote);
        self.restore_strip();
        ui.set(TABS_KEY, &self.saved);
    }

    /// Whether a tab of any space shows object `id`.
    pub(crate) fn has_object_tab(&self, id: &str) -> bool {
        let ids = HashSet::from([id.to_string()]);
        self.tabs.iter().any(|t| shows_any(&t.route.path(), &ids))
            || self
                .saved
                .values()
                .any(|saved| saved.paths.iter().any(|p| shows_any(p, &ids)))
    }

    /// Objects `ids` were binned or vanished: their tabs close, in every space.
    pub(crate) fn close_objects(&mut self, ids: &[String], ui: &mut UiState) {
        let ids: HashSet<String> = ids.iter().cloned().collect();
        self.binned.extend(ids.iter().cloned());
        let mut closed = false;
        for saved in self.saved.values_mut() {
            let before = saved.paths.len();
            saved.paths.retain(|p| !shows_any(p, &ids));
            closed |= saved.paths.len() != before;
        }
        if !closed {
            return;
        }
        self.changed = true;
        self.restore_strip();
        ui.set(TABS_KEY, &self.saved);
    }

    /// An object opened again is no longer held closed.
    fn reopened(&mut self, route: &Route) {
        if let Route::Object(id) | Route::Chat(id) = route {
            self.binned.remove(id);
        }
    }

    /// Show the active space's saved strip, keeping each tab still in it
    /// (by route) and the selection: the selected tab, else its nearest
    /// neighbour still open (right first), else the same place. On a phone
    /// the screen stays.
    fn restore_strip(&mut self) {
        if self.space.is_empty() || self.alone {
            return;
        }
        let paths: Vec<String> = match self.saved.get(&self.space) {
            Some(saved) if !saved.paths.is_empty() => unique_paths(&saved.paths),
            _ => vec![HOME_PATH.to_string()],
        };
        let old: Vec<String> = self.tabs.iter().map(|t| t.route.path()).collect();
        if old == paths {
            return;
        }
        let before = self.route().clone();
        // Each old tab claims its route's first free place, the selected tab first.
        let mut slots: Vec<Option<Tab>> = vec![None; paths.len()];
        let mut kept_at: Vec<Option<usize>> = vec![None; old.len()];
        let others = (0..old.len()).filter(|i| *i != self.active);
        for i in std::iter::once(self.active).chain(others) {
            let free = (0..paths.len()).find(|j| slots[*j].is_none() && paths[*j] == old[i]);
            if let Some(j) = free {
                slots[j] = Some(self.tabs[i].clone());
                kept_at[i] = Some(j);
            }
        }
        let a = self.active;
        let active = (0..old.len())
            .flat_map(|d| [a.checked_add(d), a.checked_sub(d)])
            .flatten()
            .find_map(|i| kept_at.get(i).copied().flatten())
            .unwrap_or(a.min(paths.len() - 1));
        let mut tabs = Vec::with_capacity(paths.len());
        for (slot, path) in slots.into_iter().zip(&paths) {
            let tab = match slot {
                Some(tab) => tab,
                None => Tab {
                    uid: self.uid(),
                    route: Route::parse(path),
                },
            };
            tabs.push(tab);
        }
        if self.phone && kept_at[a].is_none() && self.loose.is_none() {
            self.loose = Some(before.clone());
        }
        self.tabs = tabs;
        self.active = active;
        if let Some(saved) = self.saved.get_mut(&self.space) {
            saved.active = active;
            saved.active_path = self.tabs[active].route.path();
        }
        self.strip_changed(before);
    }

    /// The strip changed; `before` is the route shown until now.
    fn strip_changed(&mut self, before: Route) {
        if *self.route() != before {
            self.history.push(self.route().clone());
        }
        self.moved = true;
    }

    /// Keep the shown strip and its selection. A changed strip is shared
    /// ([`Self::changed`]); changed before this launch read the shared
    /// lists, it merges into them at the first read.
    fn save(&mut self, ui: &mut UiState) {
        if self.space.is_empty() || self.alone {
            return;
        }
        let paths: Vec<String> = self.tabs.iter().map(|t| t.route.path()).collect();
        let read = self.stored.is_some();
        let saved = self.saved.entry(self.space.clone()).or_default();
        if saved.paths != paths {
            saved.paths = paths;
            saved.synced = read;
            self.changed = true;
        }
        saved.active = self.active;
        saved.active_path = self.tabs[self.active].route.path();
        ui.set(TABS_KEY, &self.saved);
    }
}

/// Whether `path` shows one of the objects `ids` (an object page or its chat).
fn shows_any(path: &str, ids: &HashSet<String>) -> bool {
    matches!(Route::parse(path), Route::Object(id) | Route::Chat(id) if ids.contains(&id))
}

/// Hand the navigator what the store learned - the preferences' open tabs,
/// objects gone from the collections or found binned - and (re)start the
/// debounced write of changed strips. [`State::poll`] runs it.
pub(crate) fn sync_tabs(s: &mut State) {
    if let Some(remote) = s.store.open_tabs.take() {
        s.nav.landed(remote, &mut s.ui);
    }
    for id in std::mem::take(&mut s.store.missing) {
        if !s.nav.has_object_tab(&id) {
            continue;
        }
        // Gone from the collections: binned, or vanished for good.
        let fetch = s.store.fetch_object(&id);
        s.rt.spawn(async move |cx| {
            if fetch.await.map_or(true, |object| object.deleted) {
                cx.update(|s| s.store.binned.push(id));
            }
        })
        .detach();
    }
    let binned = std::mem::take(&mut s.store.binned);
    if !binned.is_empty() {
        s.nav.close_objects(&binned, &mut s.ui);
    }
    if std::mem::take(&mut s.nav.changed) && s.nav.stored.is_some() {
        // Timed from now, not from when the task first runs.
        let timer = s.rt.timer(TABS_WRITE_DELAY);
        s.nav.write = Some(s.rt.spawn(async move |cx| {
            timer.await;
            cx.update(write_tabs);
        }));
    }
}

/// Write the shared tab lists, unless the preferences hold them already.
fn write_tabs(s: &mut State) {
    s.nav.write = None;
    let tabs = s.nav.open_tabs();
    if s.nav.stored.as_ref() == Some(&tabs) {
        return;
    }
    let previous = s.nav.stored.replace(tabs.clone());
    s.store.prefs_epoch += 1;
    let task = crate::api::user_prefs::set_open_tabs(&tabs, s);
    s.rt.spawn(async move |cx| {
        let result = task.await;
        cx.update(|s| {
            s.store.prefs_epoch += 1;
            if let Err(error) = result {
                log::warn!("saving the open tabs failed: {error:#}");
                // The next change writes them again; a read meanwhile keeps the strips.
                if s.nav.stored.as_ref() == Some(&tabs) {
                    s.nav.stored = previous;
                }
            }
        });
    })
    .detach();
}

/// Navigate the active tab from anywhere (`goto`). An object of another space (a link
/// across spaces, Roostr Ext opening a site's Website object) opens in its own space: that
/// space and its tabs first, so one space's pages never land among another's tabs.
pub fn navigate(route: Route, s: &mut State) {
    if let Some(space) = object_space(&route, s)
        && space != s.nav.space()
    {
        s.nav.use_space(&space, &mut s.ui);
    }
    s.slot::<Opened>().0 = Some(route.clone());
    s.nav.navigate(route, &mut s.ui);
}

/// The route [`navigate`] opened last. The space switch it made (or the launch's first space
/// pick, with a page asked for at launch) reports SpaceChanged only after it: a phone, which
/// otherwise shows the new space's home then, keeps this page.
#[derive(Default)]
pub struct Opened(pub Option<Route>);

/// The space an object's page or chat page is in (a space's own page: that space), when known.
fn object_space(route: &Route, s: &State) -> Option<String> {
    let (Route::Object(id) | Route::Chat(id)) = route else {
        return None;
    };
    if s.store.space(id).is_some() {
        return Some(id.clone());
    }
    let space = &s.store.summary(id)?.channel_id;
    (!space.is_empty() && s.store.space(space).is_some()).then(|| space.clone())
}

/// Close the shown space's tabs of objects that belong to another space (left there before
/// opening one switched spaces). True when it closed or moved any. Objects not known yet stay.
/// The tab being shown is moved, not closed: a page opened before its object arrived (Roostr
/// Ext's just-made Website, over remote mode) goes on in its own space.
pub fn close_foreign_tabs(s: &mut State) -> bool {
    let here = s.nav.space().to_string();
    if here.is_empty() {
        return false;
    }
    let shown = s.nav.tabs()[s.nav.active_index()].route.clone();
    if object_space(&shown, s).is_some_and(|space| space != here) {
        s.nav.close(s.nav.active_index(), &mut s.ui);
        s.nav.history.forget(&shown);
        navigate(shown, s);
        close_foreign_tabs(s);
        return true;
    }
    let foreign: Vec<usize> = (0..s.nav.tabs().len())
        .filter(|&i| object_space(&s.nav.tabs()[i].route, s).is_some_and(|space| space != here))
        .collect();
    for &i in foreign.iter().rev() {
        s.nav.close(i, &mut s.ui);
    }
    !foreign.is_empty()
}

/// Open `route` in a new tab (`tabs.open`).
pub fn open_tab(route: Route, background: bool, s: &mut State) {
    s.nav.open_tab(route, background, &mut s.ui);
}

/// A space's top pinned object, as its sidebar lists them: what it shows
/// when nothing is open. Pins with no object here (a section such as All
/// Objects, or one not synced yet) are skipped, as the sidebar skips them.
pub fn top_pin(space: &str, s: &State) -> Option<String> {
    let store = &s.store;
    store
        .space(space)?
        .pinned_ids
        .iter()
        .find(|id| store.summary(id).is_some())
        .cloned()
}

/// `paths` with a repeated page's later tabs dropped (a list saved before tabs were one per
/// page may repeat one).
fn unique_paths(paths: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    paths
        .iter()
        .filter(|p| !one_tab(&Route::parse(p)) || seen.insert(p.as_str()))
        .cloned()
        .collect()
}

/// Whether `route` gets at most one tab: an object, a chat or the graph. The space home and
/// the website pages can repeat (New tab opens a home).
fn one_tab(route: &Route) -> bool {
    !matches!(route, Route::Home | Route::Site(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A navigator over in-memory UI state (nothing on disk), showing space `sp`.
    fn navigator() -> (Navigator, crate::UiState) {
        let mut ui = crate::UiState::load_from(None);
        let mut nav = Navigator::new(&ui);
        nav.use_space("sp", &mut ui);
        (nav, ui)
    }

    fn routes(nav: &Navigator) -> Vec<String> {
        nav.tabs().iter().map(|t| t.route.path()).collect()
    }

    /// Roostr Ext's side panel opens a site's chat: the app picking its remembered space at
    /// start, or another device's tab lists arriving, leave the chat showing, and the panel
    /// writes nothing into the shared lists. Field report: the first open of a space showed the
    /// space's home (its saved tabs) instead of the chat.
    #[test]
    fn the_side_panels_page_stays_when_spaces_and_tabs_arrive() {
        let mut ui = crate::UiState::load_from(None);
        // Saved tabs of the space the app will pick.
        let mut before = Navigator::new(&ui);
        before.use_space("sp", &mut ui);
        before.navigate(Route::Object("saved".into()), &mut ui);
        let mut nav = Navigator::new(&ui);
        nav.set_alone();
        let chat = Route::Chat("site".into());
        nav.navigate(chat.clone(), &mut ui);
        nav.use_space("sp", &mut ui);
        assert_eq!(nav.route(), &chat, "picking the space keeps the chat");
        nav.landed(
            Some(OpenTabs::from([(
                "sp".to_string(),
                vec!["/app/object/other".to_string()],
            )])),
            &mut ui,
        );
        assert_eq!(nav.route(), &chat, "another device's tabs keep it too");
        assert!(
            nav.open_tabs()
                .get("sp")
                .is_none_or(|p| !p.iter().any(|p| p.contains("/chat/"))),
            "the chat is not written into the shared lists"
        );
    }

    /// Field report: Back in one space replayed the pages of the one before it.
    #[test]
    fn back_and_forward_stay_in_their_space() {
        let (mut nav, mut ui) = navigator();
        let obj = |id: &str| Route::Object(id.into());
        nav.navigate(obj("a1"), &mut ui);
        nav.navigate(obj("a2"), &mut ui);
        nav.use_space("other", &mut ui);
        assert!(!nav.can_go_back() && !nav.can_go_forward(), "a space just entered has nothing behind it");
        nav.navigate(obj("b1"), &mut ui);
        nav.back(&mut ui);
        assert_eq!((nav.space(), nav.route()), ("other", &Route::Home));
        assert!(!nav.can_go_back(), "not into the space before");

        // Each goes on where it was left, Forward too.
        nav.use_space("sp", &mut ui);
        assert_eq!(nav.route(), &obj("a2"));
        nav.back(&mut ui);
        assert_eq!(nav.route(), &obj("a1"));
        nav.use_space("other", &mut ui);
        nav.forward(&mut ui);
        assert_eq!(nav.route(), &obj("b1"));
        nav.use_space("sp", &mut ui);
        nav.forward(&mut ui);
        assert_eq!(nav.route(), &obj("a2"));

        // A space left for good is not remembered.
        nav.forget("other", &mut ui);
        nav.use_space("other", &mut ui);
        assert!(!nav.can_go_back());
    }

    #[test]
    fn a_route_forgotten_leaves_what_shows() {
        let obj = |id: &str| Route::Object(id.into());
        let mut history = History::new(obj("x"));
        for id in ["a", "x", "b", "x"] {
            history.push(obj(id));
        }
        history.at = 3;
        history.forget(&obj("x"));
        assert_eq!((history.routes, history.at), (vec![obj("a"), obj("b")], 1));
    }

    #[test]
    fn a_page_already_open_in_a_tab_is_shown_there_not_opened_twice() {
        let (mut nav, mut ui) = navigator();
        let a = Route::Object("a".into());
        let b = Route::Object("b".into());
        nav.navigate(a.clone(), &mut ui);
        nav.open_tab(b.clone(), false, &mut ui);
        assert_eq!(routes(&nav), ["/app/object/a", "/app/object/b"]);
        // Following a link to `a` from `b`'s tab goes to `a`'s tab; `b`'s tab stays `b`.
        nav.navigate(a.clone(), &mut ui);
        assert_eq!(routes(&nav), ["/app/object/a", "/app/object/b"]);
        assert_eq!(nav.active_index(), 0);
        // Opening an open page in a new tab shows its tab.
        nav.open_tab(b.clone(), false, &mut ui);
        assert_eq!((routes(&nav).len(), nav.active_index()), (2, 1));
        // Back returns to `a`'s tab rather than turning `b`'s tab into a second `a`.
        nav.back(&mut ui);
        assert_eq!(routes(&nav), ["/app/object/a", "/app/object/b"]);
        assert_eq!(nav.active_index(), 0);
        // The space home can repeat: New tab opens another.
        nav.open_tab(Route::Home, false, &mut ui);
        nav.open_tab(Route::Home, false, &mut ui);
        assert_eq!(routes(&nav).iter().filter(|p| *p == "/app").count(), 2);
    }

    #[test]
    fn going_somewhere_shows_it_in_the_browsing_tab_and_the_other_tabs_keep_their_pages() {
        let (mut nav, mut ui) = navigator();
        let obj = |id: &str| Route::Object(id.into());
        // The browsing tab (first) moves on in place.
        nav.navigate(obj("c"), &mut ui);
        assert_eq!(routes(&nav), ["/app/object/c"]);
        // "Respond to PayPal" opened in a tab of its own; from there the sidebar opens `b`:
        // it shows in the browsing tab, which becomes the active one.
        nav.open_tab(obj("paypal"), false, &mut ui);
        assert_eq!(nav.active_index(), 1);
        nav.navigate(obj("b"), &mut ui);
        assert_eq!(routes(&nav), ["/app/object/b", "/app/object/paypal"]);
        assert_eq!(nav.active_index(), BROWSING);
        // A page another tab shows switches to that tab, which keeps its page.
        nav.navigate(obj("paypal"), &mut ui);
        assert_eq!(nav.active_index(), 1);
        assert_eq!(routes(&nav), ["/app/object/b", "/app/object/paypal"]);
        // Back from there goes to the browsing tab's page.
        nav.back(&mut ui);
        assert_eq!(nav.active_index(), BROWSING);
        assert_eq!(routes(&nav), ["/app/object/b", "/app/object/paypal"]);
        // A redirect (`replace`) stays in the tab it's in.
        nav.activate(1, &mut ui);
        nav.replace(obj("paypal2"), &mut ui);
        assert_eq!(routes(&nav), ["/app/object/b", "/app/object/paypal2"]);
    }

    #[test]
    fn opening_the_browsing_tabs_page_in_a_new_tab_moves_it_to_one() {
        let (mut nav, mut ui) = navigator();
        let a = Route::Object("a".into());
        nav.navigate(a.clone(), &mut ui);
        nav.open_tab(a.clone(), true, &mut ui);
        // `a` has a tab of its own, shown; the browsing tab is back at the space home.
        assert_eq!(routes(&nav), ["/app", "/app/object/a"]);
        assert_eq!(nav.active_index(), 1);
        assert_eq!(*nav.route(), a);
        // Again: it's in a tab of its own already, so nothing changes.
        nav.open_tab(a.clone(), true, &mut ui);
        assert_eq!(routes(&nav), ["/app", "/app/object/a"]);
    }

    #[test]
    fn the_browsing_tab_stays_first_and_closing_it_only_empties_it() {
        let (mut nav, mut ui) = navigator();
        nav.navigate(Route::Object("a".into()), &mut ui);
        nav.open_tab(Route::Object("b".into()), true, &mut ui);
        nav.open_tab(Route::Object("c".into()), true, &mut ui);
        // Neither dragged away nor passed.
        nav.move_tab(0, 2, &mut ui);
        nav.move_tab(2, 0, &mut ui);
        assert_eq!(
            routes(&nav),
            ["/app/object/a", "/app/object/c", "/app/object/b"]
        );
        nav.close(0, &mut ui);
        assert_eq!(routes(&nav), ["/app", "/app/object/c", "/app/object/b"]);
    }

    #[test]
    fn a_saved_list_with_a_repeated_page_keeps_its_first() {
        let mut ui = crate::UiState::load_from(None);
        ui.set(
            TABS_KEY,
            &serde_json::json!({ "sp": { "paths": ["/app/object/a", "/app/object/b", "/app/object/a", "/app", "/app"], "active": 2 } }),
        );
        let mut nav = Navigator::new(&ui);
        nav.use_space("sp", &mut ui);
        assert_eq!(
            routes(&nav),
            ["/app/object/a", "/app/object/b", "/app", "/app"]
        );
    }

    #[test]
    fn routes_round_trip_through_paths() {
        for route in [
            Route::Home,
            Route::Object("a-b".into()),
            Route::Chat("c".into()),
            Route::Graph { focus: None },
        ] {
            assert_eq!(Route::parse(&route.path()), route);
        }
        assert_eq!(
            Route::parse("/app/graph?focus=x"),
            Route::Graph {
                focus: Some("x".into())
            }
        );
        assert_eq!(Route::parse("/somewhere"), Route::Home);
    }

    #[test]
    fn site_pages_parse_from_their_web_paths() {
        for route in [
            Route::Site(SitePage::Landing),
            Route::Site(SitePage::Guide),
            Route::Site(SitePage::Privacy),
            Route::Site(SitePage::Office),
            Route::Site(SitePage::Join("r2.abc".into())),
        ] {
            assert_eq!(Route::parse(&route.path()), route);
        }
        // An invite link keeps its fragment past any query; a bare /j is an
        // invalid link, not the workspace.
        assert_eq!(
            Route::parse("/j?utm=x#r2.abc"),
            Route::Site(SitePage::Join("r2.abc".into()))
        );
        assert_eq!(
            Route::parse("/j"),
            Route::Site(SitePage::Join(String::new()))
        );
        assert_eq!(Route::parse("/guide?x=1"), Route::Site(SitePage::Guide));
        assert_eq!(Route::parse("/office?x=1"), Route::Site(SitePage::Office));
    }

    #[test]
    fn the_address_bar_keeps_a_query_naming_the_same_route() {
        // The join link's query survives the app settling on its route.
        let url = "/j?x=1#r2.test";
        let route = Route::parse(url);
        assert_eq!(route, Route::Site(SitePage::Join("r2.test".into())));
        assert_eq!(route.path(), "/j#r2.test");
        assert!(route.shown_by(url));
        assert!(route.shown_by(&route.path()));
        assert!(!Route::Site(SitePage::Join("r2.other".into())).shown_by(url));
        // The graph keeps its focus; any other route replaces the URL.
        let graph = Route::parse("/app/graph?focus=x");
        assert!(graph.shown_by("/app/graph?focus=x"));
        assert!(graph.shown_by("/app/graph"));
        assert!(!Route::Home.shown_by("/app/graph?focus=x"));
        assert!(Route::Site(SitePage::Guide).shown_by("/guide?x=1"));
        // An unknown path parses to the space home but is still rewritten.
        assert!(!Route::Home.shown_by("/somewhere"));
        assert!(Route::Home.shown_by("/app"));
    }

    #[test]
    fn every_page_has_its_title() {
        let site = |page| Route::Site(page).title(None);
        assert_eq!(
            site(SitePage::Landing),
            "Roostr — the workspace people and agents share"
        );
        assert_eq!(site(SitePage::Guide), "Guide — Roostr");
        assert_eq!(site(SitePage::Privacy), "Privacy — Roostr");
        assert_eq!(site(SitePage::Office), "Office — Roostr");
        assert_eq!(site(SitePage::Join("r2.x".into())), "Join a space — Roostr");
        assert_eq!(Route::Graph { focus: None }.title(None), "Graph — Roostr");
        assert_eq!(Route::Home.title(None), "Roostr");
        assert_eq!(Route::Chat("c".into()).title(Some("Plans")), "Roostr");
        let object = Route::Object("o".into());
        assert_eq!(object.title(None), "Loading… — glon");
        assert_eq!(object.title(Some("")), "Untitled — glon");
        assert_eq!(object.title(Some("Plans")), "Plans — glon");
    }
}
