//! Which page an object opens as.

use crate::types::{Object, is_locked_tool};

/// What an object's page shows, by its type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Space,
    Chat,
    File,
    Type,
    Relation,
    Query,
    Collection,
    Document { read_only: bool },
}

pub fn kind_of(object: &Object) -> Kind {
    match object.type_key.as_str() {
        "channel" => Kind::Space,
        "chat" => Kind::Chat,
        "file" => Kind::File,
        "type" => Kind::Type,
        "relation" => Kind::Relation,
        "query" | "set" => Kind::Query,
        "collection" => Kind::Collection,
        _ => Kind::Document { read_only: is_locked_tool(&object.fields) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_follow_the_type() {
        let kind = |type_key: &str| kind_of(&Object { type_key: type_key.into(), ..Object::default() });
        assert_eq!(kind("channel"), Kind::Space);
        assert_eq!(kind("set"), Kind::Query);
        assert_eq!(kind("query"), Kind::Query);
        assert_eq!(kind("page"), Kind::Document { read_only: false });
    }
}
