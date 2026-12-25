//! Paths as text, on this computer and on hosts. Those of Windows begin with a drive or with the name of
//! another computer, and have a `\` between the folders. It takes a `/` there as well.

const SLASHES: [char; 2] = ['/', '\\'];

/// `C:` and nothing else.
pub(crate) fn is_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic())
}

/// Whether `path` says where it leads from the start, the way it is done on Windows.
pub fn is_windows_path(path: &str) -> bool {
    let has_drive = path.get(..2).is_some_and(is_drive);
    (has_drive && (path.len() == 2 || path[2..].starts_with(SLASHES))) || path.starts_with(r"\\")
}

/// What can stand between the folders of `path`.
fn separators(path: &str) -> &'static [char] {
    if is_windows_path(path) {
        &SLASHES
    } else {
        &SLASHES[..1]
    }
}

/// What is usual between the folders of `path`.
pub fn separator_of(path: &str) -> char {
    if is_windows_path(path) { '\\' } else { '/' }
}

/// Where the way to `path` begins, and the rest of it: `/` and `srv/app`, `C:\` and `Users\me`,
/// `\\nas\share\` and `photos`. Nothing and all of it for one that does not say where it begins.
pub fn split_root(path: &str) -> (String, &str) {
    if !is_windows_path(path) {
        let rest = path.trim_start_matches('/');
        let root = if rest.len() < path.len() { "/" } else { "" };
        return (root.into(), rest);
    }
    let (root, rest) = match path.strip_prefix(r"\\") {
        // The name of the computer and that of what it shares belong together.
        Some(shared) => {
            let mut ends = shared.match_indices(SLASHES).map(|(at, _)| at + 2);
            path.split_at(ends.nth(1).unwrap_or(path.len()))
        }
        None => path.split_at(2),
    };
    let root = root.trim_end_matches(SLASHES).to_string() + "\\";
    (root, rest.trim_start_matches(SLASHES))
}

/// What is called `name` in the folder `dir`. It may be some folders further down.
pub fn join_path(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        return name.to_string();
    }
    let above = dir.trim_end_matches(separators(dir));
    if is_windows_path(dir) {
        format!("{above}\\{}", name.replace('/', "\\"))
    } else {
        format!("{above}/{name}")
    }
}

/// The folder that `path` is in.
pub fn parent_path(path: &str) -> Option<String> {
    let slashes = separators(path);
    let (root, rest) = split_root(path);
    let rest = rest.trim_end_matches(slashes);
    match rest.rfind(slashes) {
        Some(end) => Some(root + rest[..end].trim_end_matches(slashes)),
        None if root.is_empty() || rest.is_empty() => None,
        None => Some(root),
    }
}

/// What is left of `path` behind the folder `dir`, which is nothing for that itself. `None` if it leads
/// somewhere else. Windows does not care about capital letters.
pub fn path_below<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
    let slashes = separators(dir);
    let dir = dir.trim_end_matches(slashes);
    let (start, rest) = path.split_at_checked(dir.len())?;
    let is_same = start == dir
        || (is_windows_path(dir)
            && start
                .replace('/', "\\")
                .eq_ignore_ascii_case(&dir.replace('/', "\\")));
    let is_below = is_same && (rest.is_empty() || rest.starts_with(slashes));
    is_below.then(|| rest.trim_start_matches(slashes))
}

/// `path` with `~` for `home`, wherever that is.
pub fn short_path(path: &str, home: &str) -> String {
    match path_below(path, home) {
        _ if home.is_empty() => path.to_string(),
        Some("") => "~".to_string(),
        // Where the root is home, `~` would say nothing.
        Some(rest) if !split_root(home).1.is_empty() => format!("~{}{rest}", separator_of(home)),
        _ => path.to_string(),
    }
}

/// What the shells that come from Unix call `path` on Windows. Git Bash knows its own names and those of
/// Windows with a `/`, WSL has the drives in `/mnt`.
pub(crate) fn drive_in_unix(path: &str, is_wsl: bool) -> String {
    let path = path.replace('\\', "/");
    match path.split_at_checked(2) {
        Some((drive, rest)) if is_wsl && is_drive(drive) => {
            format!("/mnt/{}{rest}", drive[..1].to_ascii_lowercase())
        }
        _ => path,
    }
}

/// What Windows calls a path of Git Bash. The drives are folders there, such as `/c`, and the rest is in
/// `git`, the folder that Git is installed in.
pub(crate) fn from_git_bash(path: &str, git: &str) -> String {
    let Some(rest) = path.strip_prefix('/') else {
        return path.to_string();
    };
    let (first, below) = rest.split_once('/').unwrap_or((rest, ""));
    if let [letter] = first.as_bytes()
        && letter.is_ascii_alphabetic()
    {
        return format!("{}:/{below}", first.to_ascii_uppercase());
    }
    join_path(git, rest)
}

/// The folder that Git is installed in on Windows, going by its `bash.exe`.
pub(crate) fn folder_of_git(bash: &str) -> String {
    let above = |path: String| parent_path(&path).unwrap_or(path);
    let folder = above(above(bash.to_string()));
    let has_usr = folder.rsplit(SLASHES).next() == Some("usr");
    if has_usr { above(folder) } else { folder }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_of_windows_begin_with_a_drive_or_a_computer() {
        for path in ["C:", r"C:\", "d:/", r"C:\Users", r"\\nas\share"] {
            assert!(is_windows_path(path), "{path}");
        }
        for path in [
            "", "/", "/c/Users", "~", r"~\a", "C", "C:a", "ab:/srv", "中:/", "a/C:/",
        ] {
            assert!(!is_windows_path(path), "{path}");
        }
    }

    #[test]
    fn paths_are_taken_apart_and_put_together() {
        for (path, root, rest) in [
            ("/srv/app", "/", "srv/app"),
            ("/", "/", ""),
            ("~/a", "", "~/a"),
            ("a/b", "", "a/b"),
            (r"C:\Users\me", r"C:\", r"Users\me"),
            ("C:/Users", r"C:\", "Users"),
            ("C:", r"C:\", ""),
            (r"\\nas\share\a\b", r"\\nas\share\", r"a\b"),
            (r"\\nas\share", r"\\nas\share\", ""),
        ] {
            assert_eq!(split_root(path), (root.to_string(), rest), "{path}");
        }
        for (path, parent) in [
            ("/", None),
            ("/a", Some("/")),
            ("/a/b/", Some("/a")),
            ("~/a", Some("~")),
            ("~", None),
            (r"C:\", None),
            (r"C:\Users", Some(r"C:\")),
            (r"C:\Users\me\", Some(r"C:\Users")),
            (r"\\nas\share\a", Some(r"\\nas\share\")),
            (r"\\nas\share", None),
        ] {
            assert_eq!(parent_path(path).as_deref(), parent, "{path}");
        }
        assert_eq!(join_path("/", "a"), "/a");
        assert_eq!(join_path("/a/", r"b\c"), r"/a/b\c");
        assert_eq!(join_path("~", "a"), "~/a");
        assert_eq!(join_path("", "a"), "a");
        assert_eq!(join_path(r"C:\", "a/b"), r"C:\a\b");
        assert_eq!(join_path(r"C:\Users", "me"), r"C:\Users\me");
    }

    #[test]
    fn home_is_short() {
        let short = |path| short_path(path, "/Users/me");
        assert_eq!(short("/Users/me"), "~");
        assert_eq!(short("/Users/me/a"), "~/a");
        assert_eq!(short("/Users/mean/a"), "/Users/mean/a");
        assert_eq!(short("/Users/ME/a"), "/Users/ME/a");
        assert_eq!(short("/etc"), "/etc");
        assert_eq!(short_path("/etc", "/"), "/etc");
        assert_eq!(short_path("/", "/"), "~");
        assert_eq!(short_path("/etc", ""), "/etc");
        assert_eq!(short_path("", ""), "");
        let short = |path| short_path(path, r"C:\Users\me");
        assert_eq!(short(r"C:\Users\me"), "~");
        assert_eq!(short(r"c:\users\Me\src\a"), r"~\src\a");
        assert_eq!(short("C:/Users/me/src"), r"~\src");
        assert_eq!(short(r"C:\Users\mean"), r"C:\Users\mean");
        assert_eq!(short(r"D:\src"), r"D:\src");
    }

    #[test]
    fn shells_from_unix_have_names_of_their_own() {
        assert_eq!(drive_in_unix(r"C:\a b\c", false), "C:/a b/c");
        assert_eq!(drive_in_unix(r"C:\a b\c", true), "/mnt/c/a b/c");
        assert_eq!(drive_in_unix(r"\\nas\share", true), "//nas/share");
        let windows = |path| from_git_bash(path, r"C:\Program Files\Git");
        assert_eq!(windows("/c/Users/me/"), "C:/Users/me/");
        assert_eq!(windows("/d"), "D:/");
        assert_eq!(windows("/usr/bin"), r"C:\Program Files\Git\usr\bin");
        assert_eq!(windows("/"), "C:\\Program Files\\Git\\");
        assert_eq!(windows("C:/Users"), "C:/Users");
        for bash in [r"D:\Git\bin\bash.exe", r"D:\Git\usr\bin\bash.exe"] {
            assert_eq!(folder_of_git(bash), r"D:\Git");
        }
    }
}
