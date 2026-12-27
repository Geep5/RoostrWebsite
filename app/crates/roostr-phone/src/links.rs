//! Links that open the app: `roostr://app/<web path>`, and the site's own
//! `https://roostr.space/<web path>`.

/// The web path a link names: `roostr://app/app/object/<id>` (the Swift app
/// served the site at `roostr://app/`) and `https://roostr.space/app/object/<id>`
/// are both `/app/object/<id>`.
pub fn link_path(url: &str) -> Option<&str> {
    let path = match url.strip_prefix("https://roostr.space") {
        Some(path) => path,
        None => {
            let rest = url.strip_prefix("roostr://")?;
            rest.strip_prefix("app").unwrap_or(rest)
        }
    };
    path.starts_with('/').then_some(path)
}

#[cfg(test)]
mod tests {
    use super::link_path;

    #[test]
    fn deep_links_name_web_paths() {
        assert_eq!(
            link_path("roostr://app/app/object/abc"),
            Some("/app/object/abc")
        );
        assert_eq!(link_path("roostr:///app/graph"), Some("/app/graph"));
    }

    #[test]
    fn the_sites_links_keep_their_fragment_and_other_sites_are_refused() {
        assert_eq!(
            link_path("https://roostr.space/j#r2.abc"),
            Some("/j#r2.abc")
        );
        assert_eq!(link_path("https://roostr.space.example.com/app"), None);
        assert_eq!(link_path("https://example.com/app"), None);
    }
}
