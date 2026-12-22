//! Shared pieces of the data views: the record query each view runs, the
//! space's relation defs, collection membership, cell text, and the small
//! styled primitives (menus, rows, tag pills) every view draws with.

use roostr_core::State;
use roostr_core::lite_ui::Notice;
use roostr_core::nav::{self, Route};
use roostr_core::objects::object_icon;
use roostr_ui::tags::{object_pill_paint, tag_colors, unknown_tag_paint};
use roostr_ui::{Button, Empty, Images, Theme, icon_text, outline_button, ty};
use rune::{Color, Cursor, El, TextStyle, col, el, row, text};

pub(crate) use roostr_views::query::*;

pub(crate) fn open_object(id: &str, s: &mut State) {
    nav::navigate(Route::Object(id.to_string()), s);
}

pub(crate) fn open_object_tab(id: &str, s: &mut State) {
    nav::open_tab(Route::Object(id.to_string()), true, s);
}







/// An emoji, glyph or image icon drawn inline with text of `style`: emoji as
/// text, a URL / data URL as a `style.size` image (Roostr's `icon_text`).
pub(crate) fn icon(s: &State, icon: &str, style: TextStyle) -> El {
    match s.get::<Images>() {
        Some(images) => icon_text(icon, style.size, style, images),
        None => roostr_ui::emoji_text(icon, style),
    }
}

/// A linked object as a filled pill: its emoji (else its type's) and name.
/// Option tags are outlines ([`tag_pill`]), so the two read apart.
pub(crate) fn object_pill(s: &State, t: &Theme, id: &str, space: &str) -> El {
    let (glyph, type_key) = s
        .store
        .summary(id)
        .map(|o| (o.icon.clone(), o.type_key.clone()))
        .unwrap_or_default();
    let glyph = object_icon(&s.store, &glyph, &type_key, space);
    let paint = object_pill_paint(t, t.fg);
    let mut pill = roostr_ui::tag(paint, 20.0, 12.0).gap(4.0);
    if !glyph.is_empty() {
        pill = pill.child(icon(s, &glyph, ty::ui(11.0).lh(18.0)));
    }
    pill.child(
        text(link_name(&s.store, id))
            .font(ty::ui(12.0).lh(18.0))
            .color(paint.fg)
            .truncate()
            .shrink(),
    )
    .build(t)
}



// ── Styled primitives ────────────────────────────────────────────

/// A tag/status option: an outline pill in the option's own colour. An
/// unknown colour gets a neutral outline and `ink`, the text colour around it.
pub(crate) fn tag_pill(t: &Theme, label: &str, color: &str, small: bool, ink: Color) -> El {
    let paint = tag_colors(t, color).unwrap_or_else(|| unknown_tag_paint(ink));
    let (height, size) = if small { (18.0, 11.0) } else { (20.0, 12.0) };
    roostr_ui::tag(paint, height, size)
        .label(label.to_string())
        .build(t)
}

/// The popover/menu surface (`.vmenu`, `.plist`, `.ctx-menu`): panel fill,
/// border, menu radius, padding 6, rows 2 apart, the `0 12 32 /.5` shadow.
pub(crate) fn menu_surface(t: &Theme) -> El {
    col()
        .items_stretch()
        .fill(t.panel)
        .border(1.0, t.border)
        .radius(roostr_ui::radius::MENU)
        .padding(6.0)
        .gap(2.0)
        .box_shadow(roostr_ui::shadow::gpui(12.0, 32.0, 0.0, 0.5))
}

/// A `.vrow` menu row, the kit list row: gap 12, radius 6, padding 6 × 8,
/// 13px, the kit list hover and active fills. Add its content and handler.
pub(crate) fn vrow(t: &Theme, key: &str, active: bool) -> El {
    let e = row()
        .key(key.to_string())
        .center_y()
        .gap(12.0)
        .radius(6.0)
        .px(8.0)
        .py(6.0)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .no_focus_ring()
        .focus_highlight(t.kit.list_hover);
    let e = if active {
        e.fill(t.kit.list_active)
    } else {
        e.hover(t.kit.list_hover)
    };
    // A menu row like the kit's: it shrinks while held.
    roostr_ui::motion::pressable(e)
}

/// A [`vrow`]'s content: `label` left, `trailer` right.
pub(crate) fn vrow_content(label: El, trailer: Option<El>) -> El {
    row()
        .grow(1.0)
        .min_w(0.0)
        .center_y()
        .justify_between()
        .gap(12.0)
        .child(label)
        .children(trailer)
}

/// 13px fg text, one line (menu and row labels).
pub(crate) fn label(t: &Theme, s: impl Into<String>) -> El {
    text(s.into()).font(ty::ui(13.0)).color(t.fg).truncate()
}

/// The uppercase title of a menu (`.ptitle`, `.more-title`).
pub(crate) fn menu_title(t: &Theme, s: &str) -> El {
    el().px(8.0)
        .pt(2.0)
        .pb(4.0)
        .child(text(s.to_uppercase()).font(ty::ui(11.0)).color(t.muted))
}

/// A 1px separator (`.sort-div`), the kit separator.
pub(crate) fn separator(t: &Theme) -> El {
    el().h(1.0).w_full().my(4.0).fill(t.border).a11y_hidden()
}

/// The kit empty state with one muted line of `size` px (`.empty`, e.g. "No
/// objects match."); callers set the padding.
pub(crate) fn empty_state(t: &Theme, line: &str, size: f32) -> El {
    Empty::new()
        .text(line.to_string(), size, None)
        .build(t)
        .items_start()
        .gap(0.0)
        .padding(0.0)
}

/// The accent "New" button (`.new-btn`), the kit primary button; `disabled`
/// while a create runs.
pub(crate) fn new_button(key: &str, disabled: bool) -> Button {
    roostr_ui::disabled(roostr_ui::primary_button(key.to_string(), "New"), disabled)
}

/// A lite notice row as roostr-core's `notice_row` drew it: wrapping, gap 10,
/// py 6, 12px muted text, its action an outline button keyed `{key}-action`.
pub(crate) fn notice_row(t: &Theme, key: &str, notice: Notice) -> El {
    let mut out = row()
        .key(key.to_string())
        .flex_wrap()
        .center_y()
        .gap(10.0)
        .py(6.0)
        .child(text(notice.text).font(ty::ui(12.0)).color(t.muted));
    if let Some(action) = notice.action {
        out = out.child(
            outline_button(format!("{key}-action"), action.label())
                .on_press(move |s: &mut State| action.run(s))
                .build(t),
        );
    }
    out
}

/// A window point's rectangle test.
pub(crate) fn inside(r: [f32; 4], x: f32, y: f32) -> bool {
    x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3]
}
