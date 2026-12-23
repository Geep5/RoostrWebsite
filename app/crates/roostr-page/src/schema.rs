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
        let looks = |id: &str| {
            json!({
                id: own(json!("")),
                "align": kept(null.clone()),
                "background": kept(null.clone()),
                "fields": own(null.clone()),
            })
        };
        // A cell knows its column; its own id is the row's and the column's joined.
        let (block, cell) = (looks("id"), looks("column"));
        let spec = json!({
            "nodes": [
                ["doc", { "content": "(block | row)+" }],
                ["block", {
                    // A sealed block and a table hold what is under them themselves: nothing
                    // can be put beside it.
                    "content": "((line | code) (block | row)*) | sealed | table",
                    "group": "blocks",
                    "defining": true,
                    "attrs": block,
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
                        // A numbered line's number, for the copy of it other apps get.
                        "number": own(null.clone()),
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
                // Columns side by side. One left alone or empty is taken away (`columns::tidy`).
                ["row", { "content": "column*", "group": "blocks", "attrs": block }],
                ["column", { "content": "(block | row)*", "isolating": true, "attrs": block }],
                // The names of `tableRole` are NSH's: its table keys, drags and drawing follow them.
                ["table", {
                    "content": "tr+",
                    "isolating": true,
                    "tableRole": "table",
                    "fullWidth": true,
                    "resizable": false,
                    "cellMinWidth": 60,
                    // The ids of the two lists a stored table is made of.
                    "attrs": { "columns": own(json!("")), "rows": own(json!("")) },
                }],
                ["tr", {
                    "content": "(cell | head)*",
                    "tableRole": "row",
                    "attrs": { "id": own(json!("")), "header": kept(null.clone()) },
                }],
                ["cell", { "content": "line", "isolating": true, "tableRole": "cell", "attrs": cell }],
                ["head", { "content": "line", "isolating": true, "tableRole": "header_cell", "attrs": cell }],
                ["text", {}],
            ],
            "marks": marks,
        });
        let mut spec = SchemaSpec::parse_json(&spec).expect("the page schema is valid");
        crate::clip::write_html(&mut spec);
        Schema::new(spec).expect("the page schema is valid")
    });
    &SCHEMA
}
