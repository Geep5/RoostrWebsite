use std::sync::LazyLock;

use nsh_base::rich_editor::model::{Schema, SchemaSpec};
use roostr_core::types::mark;
use serde_json::json;

/// Mark names by their stored kind.
pub(crate) const MARKS: [(&str, u32); 10] = [
    ("link", mark::LINK),
    ("mention", mark::MENTION),
    ("object", mark::OBJECT_MARK),
    ("bold", mark::BOLD),
    ("italic", mark::ITALIC),
    ("strike", mark::STRIKETHROUGH),
    ("underline", mark::UNDERLINE),
    ("color", mark::TEXT_COLOR),
    ("background", mark::BACKGROUND_COLOR),
    ("inline_code", mark::INLINE_CODE),
];

/// The schema of every page.
pub fn schema() -> &'static Schema {
    static SCHEMA: LazyLock<Schema> = LazyLock::new(|| {
        // The half a split makes is a new block: it takes no id and starts unticked.
        let own = |default: serde_json::Value| json!({ "default": default, "keepOnSplit": false });
        let kept = |default: serde_json::Value| json!({ "default": default });
        let null = serde_json::Value::Null;
        let mut marks: Vec<serde_json::Value> = MARKS
            .iter()
            .map(|(name, _)| {
                let grows = !matches!(*name, "link" | "mention" | "object");
                json!([name, { "attrs": { "param": kept(null.clone()) }, "inclusive": grows }])
            })
            .collect();
        // A mark kind a newer Roostr writes: kept, any number of them on one text.
        marks.push(json!(["other", {
            "attrs": { "kind": kept(json!(0)), "param": kept(null.clone()) },
            "inclusive": false,
            "excludes": "",
        }]));
        let spec = json!({
            "nodes": [
                ["doc", { "content": "block+" }],
                ["block", {
                    // A sealed block holds its children itself: none can be put beside it.
                    "content": "((line | code) block*) | sealed",
                    "group": "blocks",
                    "defining": true,
                    "attrs": {
                        "id": own(json!("")),
                        "align": kept(null.clone()),
                        "background": kept(null.clone()),
                        "fields": own(null.clone()),
                    },
                }],
                ["line", {
                    "content": "text*",
                    "marks": "_",
                    "whitespace": "pre",
                    "defining": true,
                    "attrs": {
                        "style": kept(json!(0)),
                        "checked": own(null.clone()),
                        "color": kept(null.clone()),
                    },
                }],
                ["code", {
                    "content": "text*",
                    "marks": "_",
                    "code": true,
                    "defining": true,
                    "attrs": { "checked": kept(null.clone()), "color": kept(null.clone()) },
                }],
                ["sealed", { "atom": true, "attrs": { "blocks": kept(json!([])) } }],
                ["text", {}],
            ],
            "marks": marks,
        });
        SchemaSpec::from_json(&spec).expect("the page schema is valid")
    });
    &SCHEMA
}
