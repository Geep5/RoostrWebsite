//! Finder's panel ([`roostr_finder`] does the rest).
//!
//! Desktop: the 🧭 tile in the rail opens a chat panel beside it. Phone: the 🧭 button by Search
//! opens the same chat as a sheet from the bottom.

use roostr_core::State;
use roostr_discussion::DiscussionOptions;
use roostr_finder::{Kind, Stage};
use roostr_shell::FinderOpen;
use roostr_ui::ty::{self, Weights as _};
use roostr_ui::{Theme, motion};
use rune::{Color, Cursor, Cx, El, Shadow, col, row, text};

const PANEL_W: f32 = 380.;
const PANEL_H: f32 = 540.;

/// Finder opens and closes with its tile.
pub(crate) fn register(s: &mut State) {
    s.on_poll(|s| {
        let open = s.get::<FinderOpen>().is_some_and(|o| o.0);
        roostr_finder::set_open(s, open);
        false
    });
    roostr_finder::register(s);
}

/// Hold to talk: the voice hears you while it's down.
fn talk_button(shown: &roostr_finder::Shown, t: &Theme) -> El {
    motion::pressable(row())
        .key("finder-talk")
        .role("button")
        .label("Hold to talk to Finder")
        .size(30., 30.)
        .radius(15.)
        .center()
        .fill(if shown.held {
            t.accent
        } else if !shown.voice.is_empty() {
            t.hover
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .cursor(Cursor::Pointer)
        .child(text("🎙").font(ty::ui(15.)))
        .on_drag(
            |s: &mut State, d: &mut rune::Drag, _: &mut rune::Tx| match d.phase {
                rune::Phase::Down => roostr_finder::voice::hold(s),
                rune::Phase::Up => roostr_finder::voice::let_go(s),
                rune::Phase::Move => {}
            },
        )
}

/// Finder's buttons, drawn between its messages and the composer: page cards (icon, name, type)
/// and the confirm's buttons, under what the voice hears and says.
fn choices(s: &State, t: &Theme, _: &str) -> El {
    let Some(shown) = roostr_finder::shown(s) else {
        return col();
    };
    let line = |key: &'static str, words: String, color: Color| {
        col()
            .key(key)
            .px(14.)
            .py(4.)
            .child(text(words).font(ty::ui(13.)).color(color).wrap())
    };
    let mut out = col().key("finder-choices");
    if !shown.trouble.is_empty() {
        out = out.child(line("finder-trouble", shown.trouble, t.red));
    }
    if !shown.voice.is_empty() {
        out = out.child(line("finder-voice", format!("🎙 {}", shown.voice), t.fg));
    }
    if shown.thinking {
        out = out.child(line("finder-thinking", "🧭 Finding…".into(), t.muted));
    }
    if shown.choices.is_empty() {
        return out;
    }
    let mut buttons = col().gap(6.).px(14.).pt(4.).pb(8.);
    for c in shown.choices {
        let choice = c.clone();
        let button = motion::pressable(row())
            .key(format!("finder-choice-{}", c.id))
            .role("button")
            .label(c.name.clone())
            .items_center()
            .gap(8.)
            .radius(10.)
            .cursor(Cursor::Pointer)
            .hover(t.hover)
            .on_press(move |s: &mut State| roostr_finder::choose(s, &choice));
        let kind = c.type_name();
        let el = match c.kind {
            Kind::Page | Kind::New | Kind::Open => {
                let icon = match c.kind {
                    _ if !c.icon.is_empty() => c.icon,
                    Kind::New => "＋".to_string(),
                    _ => "📄".to_string(),
                };
                button
                    .px(12.)
                    .py(9.)
                    .fill(t.panel)
                    .border(1., t.border)
                    .border_layout()
                    .child(text(icon).font(ty::ui(16.)))
                    .child(
                        text(c.name)
                            .font(ty::ui(14.).semibold())
                            .color(t.fg)
                            .truncate()
                            .grow(1.)
                            .min_w(0.),
                    )
                    .child(text(kind).font(ty::ui(12.)).color(t.muted))
            }
            Kind::Do => button.self_start().px(16.).py(8.).fill(t.accent).child(
                text(c.name)
                    .font(ty::ui(14.).semibold())
                    .color(Color::BLACK),
            ),
            _ => button
                .self_start()
                .px(14.)
                .py(8.)
                .fill(t.panel)
                .border(1., t.border)
                .border_layout()
                .child(if c.icon.is_empty() {
                    text("")
                } else {
                    text(c.icon).font(ty::ui(14.))
                })
                .child(text(c.name).font(ty::ui(14.)).color(t.fg)),
        };
        buttons = buttons.child(el);
    }
    out.child(buttons)
}

/// While open, the Finder chat: on the desktop beside its 🧭 tile in the rail (roostr-shell
/// draws the tile), its bottom level with the tile's; on the phone a sheet from the bottom.
pub(crate) fn view(s: &State, cx: &mut Cx<State>, t: &Theme, layer: &mut Vec<El>) {
    let [w, h] = crate::object_page::window_size(s);
    if w <= 0. {
        return;
    };
    let mobile = roostr_shell::is_mobile(s);

    let Some(shown) = roostr_finder::shown(s) else {
        return;
    };
    let (px, py, pw, ph) = if mobile {
        let ph = (h * 0.72).min(h - 40.);
        (0., h - ph, w, ph)
    } else {
        let ph = PANEL_H.min(h - 24.);
        // The tile's box [x, y, w, h]; before the rail is laid out, the bottom-left corner.
        let tile = cx
            .layout_with("rail-finder", |r| r)
            .unwrap_or([12., h - 56., 44., 44.]);
        let x = (tile[0] + tile[2] + 10.).min(w - PANEL_W - 12.).max(12.);
        let y = (tile[1] + tile[3] - ph).max(12.);
        (x, y, PANEL_W, ph)
    };
    let header = row()
        .key("finder-head")
        .items_center()
        .gap(8.)
        .px(14.)
        .py(10.)
        .border_sides([0., 0., 1., 0.], t.border)
        .border_layout()
        .child(text("🧭").font(ty::ui(16.)))
        .child(
            text(shown.title.clone())
                .font(ty::ui(14.).semibold())
                .color(t.fg)
                .truncate()
                .grow(1.)
                .min_w(0.),
        )
        .child(talk_button(&shown, t))
        .child(
            motion::pressable(row())
                .key("finder-new")
                .role("button")
                .label("New Finder chat")
                .px(8.)
                .py(4.)
                .radius(6.)
                .hover(t.hover)
                .cursor(Cursor::Pointer)
                .child(text("New").font(ty::ui(13.)).color(t.muted))
                .on_press(roostr_finder::new_chat),
        )
        .child(
            motion::pressable(row())
                .key("finder-close")
                .role("button")
                .label("Close Finder")
                .size(28., 28.)
                .radius(14.)
                .center()
                .hover(t.hover)
                .cursor(Cursor::Pointer)
                .child(text("✕").font(ty::ui(14.)).color(t.muted))
                .on_press(roostr_shell::toggle_finder),
        );
    let mut body = col().key("finder-body").grow(1.).min_h(0.);
    match shown.stage {
        Stage::Open(id) => {
            let opts = DiscussionOptions {
                full: true,
                embedded: true,
                above_composer: Some(choices),
                ..DiscussionOptions::default()
            };
            body = body.child(
                col()
                    .key(format!("finder-chat-{id}"))
                    .grow(1.)
                    .min_h(0.)
                    .child(roostr_discussion::discussion(
                        s,
                        cx,
                        t,
                        layer,
                        &id,
                        &opts,
                        [pw, ph],
                    )),
            );
        }
        // The session couldn't be made: say why, and offer another go.
        Stage::Failed(error) => {
            body = body.child(
                col()
                    .key("finder-start-error")
                    .gap(10.)
                    .px(14.)
                    .py(12.)
                    .child(
                        text(format!("Finder couldn't start: {error}"))
                            .font(ty::ui(13.))
                            .color(t.orange)
                            .wrap(),
                    )
                    .child(
                        motion::pressable(row())
                            .key("finder-retry")
                            .role("button")
                            .label("Try again")
                            .px(10.)
                            .py(6.)
                            .radius(6.)
                            .border(1., t.border)
                            .hover(t.hover)
                            .cursor(Cursor::Pointer)
                            .child(text("Try again").font(ty::ui(13.)).color(t.fg))
                            .on_press(roostr_finder::new_chat),
                    ),
            )
        }
        Stage::Starting => {
            body = body.child(
                text("Starting…")
                    .font(ty::ui(13.))
                    .color(t.muted)
                    .px(14.)
                    .py(12.),
            )
        }
    }
    layer.push(
        col()
            .key("finder-panel")
            .absolute(px, py)
            .size(pw, ph)
            .fill(t.bg)
            .border(1., t.border)
            .border_layout()
            .radius(if mobile { 14. } else { 12. })
            .clip_rounded(if mobile { 14. } else { 12. })
            .box_shadow(Shadow {
                x: 0.,
                y: 8.,
                blur: 32.,
                spread: 0.,
                color: Color::BLACK.alpha(0.3),
                inset: false,
            })
            .child(header)
            .child(body),
    );
}
