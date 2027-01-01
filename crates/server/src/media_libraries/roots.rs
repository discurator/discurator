//! Media library roots: where on its Agent's machine a library is, and the
//! server's checks of it against the roots the Agent allows.
//!
//! The server compares paths as text, as the Agent configured and reported
//! them: it can't see the Agent's filesystem, so it can't follow a symlink
//! or know that two paths are one directory. Its checks are there to refuse
//! mistakes early, with a useful message. The Agent checks again, on the
//! real filesystem, before it touches anything (`crates/agent`'s
//! `library_roots`), and that check is the one that keeps it inside its
//! allowlist.

/// The longest root path, in bytes: Linux's `PATH_MAX`.
pub const ROOT_MAX_BYTES: usize = 4096;

/// `input` as a root path: absolute (POSIX, as the Agents' machines are),
/// with repeated and trailing `/` and `.` levels removed. `Err` saying why
/// for a relative path, a `..` level (whose meaning depends on symlinks the
/// server can't see), or control characters.
pub fn normalise(input: &str) -> Result<String, String> {
    if !input.starts_with('/') {
        return Err(format!("`{input}` isn't an absolute path"));
    }
    if input.len() > ROOT_MAX_BYTES {
        return Err(format!("the path is longer than {ROOT_MAX_BYTES} bytes"));
    }
    if input.chars().any(char::is_control) {
        return Err("the path has control characters".to_owned());
    }
    let mut levels = Vec::new();
    for level in input.split('/') {
        match level {
            "" | "." => {}
            ".." => return Err(format!("`{input}` has a `..` in it")),
            level => levels.push(level),
        }
    }
    Ok(format!("/{}", levels.join("/")))
}

/// Whether `path` is `root` or inside it. Both are [`normalise`]d.
pub fn is_within(path: &str, root: &str) -> bool {
    root == "/"
        || path == root
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether two library roots overlap: one is the other, or inside it.
pub fn overlap(a: &str, b: &str) -> bool {
    is_within(a, b) || is_within(b, a)
}

/// The allowed root that `path` is within, if any. `allowed` is what the
/// Agent reported; anything in it that isn't a usable root is skipped.
pub fn allowing<'a>(path: &str, allowed: &'a [String]) -> Option<&'a str> {
    allowed
        .iter()
        .map(String::as_str)
        .find(|root| normalise(root).is_ok_and(|root| is_within(path, &root)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_are_normalised() {
        for (input, root) in [
            ("/srv/music", "/srv/music"),
            ("/srv/music/", "/srv/music"),
            ("//srv///music//", "/srv/music"),
            ("/srv/./music/.", "/srv/music"),
            ("/", "/"),
            ("///", "/"),
            ("/srv/Musik – Ä", "/srv/Musik – Ä"),
            ("/srv/with space", "/srv/with space"),
            ("/srv/...", "/srv/..."),
        ] {
            assert_eq!(normalise(input).as_deref(), Ok(root), "{input:?}");
        }
    }

    #[test]
    fn relative_parent_and_control_paths_are_refused() {
        for input in [
            "",
            "srv/music",
            "./music",
            "~/music",
            "/srv/../etc",
            "/srv/music/..",
            "/..",
            "/srv/a\nb",
            "/srv/a\0b",
        ] {
            assert!(normalise(input).is_err(), "{input:?}");
        }
        assert!(normalise(&format!("/{}", "a".repeat(ROOT_MAX_BYTES))).is_err());
    }

    #[test]
    fn within_means_the_root_or_below_it_by_whole_levels() {
        assert!(is_within("/srv/music", "/srv/music"));
        assert!(is_within("/srv/music/flac", "/srv/music"));
        assert!(is_within("/srv/music/a/b/c", "/srv/music"));
        assert!(is_within("/anything", "/"));
        assert!(!is_within("/srv/musicals", "/srv/music"));
        assert!(!is_within("/srv", "/srv/music"));
        assert!(
            !is_within("/srv/Music", "/srv/music"),
            "Linux paths have case"
        );
    }

    #[test]
    fn nested_roots_overlap() {
        assert!(overlap("/srv/music", "/srv/music"));
        assert!(overlap("/srv/music", "/srv/music/flac"));
        assert!(overlap("/srv/music/flac", "/srv/music"));
        assert!(!overlap("/srv/music", "/srv/musicals"));
        assert!(!overlap("/srv/music/a", "/srv/music/b"));
    }

    #[test]
    fn the_allowing_root_is_found_among_the_reported_ones() {
        let allowed = vec![
            "/srv/music/".to_owned(),
            "relative".to_owned(),
            "/mnt/usb".to_owned(),
        ];
        assert_eq!(allowing("/srv/music/flac", &allowed), Some("/srv/music/"));
        assert_eq!(allowing("/mnt/usb", &allowed), Some("/mnt/usb"));
        assert_eq!(allowing("/home/kim", &allowed), None);
        assert_eq!(allowing("/srv/music", &[]), None);
    }
}
