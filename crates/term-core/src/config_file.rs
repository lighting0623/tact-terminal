//! Settings files that survive a crash in the middle of saving and a slip in editing by hand.
//!
//! A file is replaced in one step, so there is never half of one. A copy of the last version that
//! was fine is kept next to it. And a file that cannot be read is moved aside, instead of being
//! taken for an empty one that the next save would write over the real one.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

use chrono::Local;

static NOTICES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What the user should know about files that could not be read. Each is returned once.
pub fn take_config_notices() -> Vec<String> {
    std::mem::take(&mut *NOTICES.lock().unwrap_or_else(|e| e.into_inner()))
}

/// What there is to say about a text that was read.
pub enum Parsed<T> {
    Fine(T),
    /// It can be used, but whether all of it is fine will only show later. Until it does, the copy
    /// is left alone.
    Unsure(T),
    Damaged,
}

impl<T> From<Option<T>> for Parsed<T> {
    fn from(value: Option<T>) -> Self {
        value.map_or(Parsed::Damaged, Parsed::Fine)
    }
}

/// Reads what is stored at `path`. `None` if nothing is, or nothing that can be made sense of.
///
/// `what` names the contents in the words of the user interface.
pub fn load_config<T, P: Into<Parsed<T>>>(
    path: &Path,
    what: &str,
    parse: impl Fn(&str) -> P,
) -> Option<T> {
    for attempt in 0..2 {
        match fs::read_to_string(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
            Ok(text) => match parse_text(&text, &parse) {
                Parsed::Fine(value) => {
                    remember_config(path, &text);
                    return Some(value);
                }
                Parsed::Unsure(value) => return Some(value),
                Parsed::Damaged => {}
            },
            Err(_) => {}
        }
        if attempt == 0 {
            // An editor may be just about to write it.
            std::thread::sleep(Duration::from_millis(60));
        }
    }
    replace_damaged(path, what, read_copy(path, &parse))
}

/// Goes back to the copy of a file, provided that `parse` gets along with the copy.
///
/// This is for damage that shows only later, as with something that is encrypted.
pub fn restore_config_if_copy_fits<T>(
    path: &Path,
    what: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    let same = fs::read(path).ok()? == fs::read(copy_of(path)).ok()?;
    if same {
        return None;
    }
    let copy = read_copy(path, &parse)?;
    replace_damaged(path, what, Some(copy))
}

fn read_copy<T, P: Into<Parsed<T>>>(path: &Path, parse: impl Fn(&str) -> P) -> Option<(T, String)> {
    let text = fs::read_to_string(copy_of(path)).ok()?;
    match parse_text(&text, parse) {
        Parsed::Fine(value) | Parsed::Unsure(value) => Some((value, text)),
        Parsed::Damaged => None,
    }
}

/// Moves a file aside, puts its copy in its place and leaves word for the user.
fn replace_damaged<T>(path: &Path, what: &str, copy: Option<(T, String)>) -> Option<T> {
    let kept = match move_aside(path) {
        Some(name) => format!("损坏的文件保留为 {}", shown(&name)),
        None => "损坏的文件没能另存".into(),
    };
    let outcome = if let Some((_, text)) = &copy {
        let _ = replace_file(path, text, false, true);
        "已恢复到上次保存的内容"
    } else {
        "暂时按空白处理"
    };
    let notice = format!("{what}的配置文件已损坏，{outcome}。{kept}");
    NOTICES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(notice);
    copy.map(|(value, _)| value)
}

/// Stores `text` at `path` on a dedicated serialized background writer thread so UI interactions
/// (toggles, theme switches, window bounds, space changes) never stall on APFS/NTFS `fsync`.
/// Consecutive writes to the same path are strictly ordered and coalesced when queued back-to-back.
pub fn save_config_async(path: PathBuf, text: String, private: bool) {
    static WRITER: OnceLock<mpsc::Sender<(PathBuf, String, bool)>> = OnceLock::new();
    let tx = WRITER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<(PathBuf, String, bool)>();
        let _ = std::thread::Builder::new()
            .name("tact-config-writer".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    // Coalesce bursty back-to-back saves to the same file, preserving order across files.
                    let mut pending = vec![first];
                    while let Ok(next) = rx.try_recv() {
                        if let Some(slot) = pending.iter_mut().find(|(p, _, _)| *p == next.0) {
                            *slot = next;
                        } else {
                            pending.push(next);
                        }
                    }
                    for (p, body, priv_flag) in pending {
                        let _ = save_config(&p, &body, priv_flag);
                    }
                }
            });
        tx
    });
    let _ = tx.send((path, text, private));
}

/// Stores `text` at `path`. If that fails, what was there before is still there.
///
/// With `private`, nobody but the user may read it. Other files keep the rights they have.
pub fn save_config(path: &Path, text: &str, private: bool) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    replace_file(path, text, private, true)?;
    // An outdated copy must not stay behind: it could be of passwords from before they were
    // protected by a better one.
    let copy = copy_of(path);
    replace_file(&copy, text, private, false).or_else(|_| match fs::remove_file(&copy) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    })
}

fn shown(path: &Path) -> String {
    let in_home = dirs::home_dir().and_then(|home| {
        let rest = path.strip_prefix(home).ok()?;
        Some(format!("~/{}", rest.display()))
    });
    in_home.unwrap_or_else(|| path.display().to_string())
}

/// An empty file is not an empty list, but what is left of one.
fn parse_text<T, P: Into<Parsed<T>>>(text: &str, parse: impl Fn(&str) -> P) -> Parsed<T> {
    if text.trim().is_empty() {
        Parsed::Damaged
    } else {
        parse(text).into()
    }
}

fn copy_of(path: &Path) -> PathBuf {
    with_suffix(path, ".bak")
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// The file itself if `path` is a link, so that settings that are kept elsewhere stay there.
fn behind_links(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Remembers a version that turned out to be fine, for example after it was edited by hand.
pub fn remember_config(path: &Path, text: &str) {
    let copy = copy_of(path);
    if fs::read_to_string(&copy).is_ok_and(|old| old == text) {
        return;
    }
    let rights = fs::metadata(path).map(|m| m.permissions());
    if replace_file(&copy, text, false, false).is_ok()
        && let Ok(rights) = rights
    {
        let _ = fs::set_permissions(&copy, rights);
    }
}

fn move_aside(path: &Path) -> Option<PathBuf> {
    let file = behind_links(path);
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let aside = (0..100)
        .map(|n| match n {
            0 => format!(".broken-{stamp}"),
            _ => format!(".broken-{stamp}-{n}"),
        })
        .map(|suffix| with_suffix(&file, &suffix))
        .find(|name| !name.exists())?;
    fs::rename(&file, &aside).ok()?;
    Some(aside)
}

/// With `lasting`, the text is on the disk before it takes the place of the old one, so that not
/// even a power failure can leave something incomplete.
fn replace_file(path: &Path, text: &str, private: bool, lasting: bool) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let path = behind_links(path);
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let new = with_suffix(&path, &format!(".{}-{unique}.tmp", std::process::id()));
    let write = || {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&new)?;
        if let (false, Ok(old)) = (private, fs::metadata(&path)) {
            file.set_permissions(old.permissions())?;
        }
        file.write_all(text.as_bytes())?;
        if lasting {
            file.sync_all()?;
        }
        drop(file);
        fs::rename(&new, &path)
    };
    let result = write();
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = format!("tact-config-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(dir);
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("list.txt")
        }

        /// The texts of the files that were moved aside.
        fn broken(&self) -> Vec<String> {
            fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.to_string_lossy().contains(".broken-"))
                .map(|p| fs::read_to_string(p).unwrap_or_default())
                .collect()
        }

        /// How often the user is told about something in here.
        fn notices(&self) -> usize {
            let name = self.0.file_name().unwrap().to_string_lossy().into_owned();
            let notices = NOTICES.lock().unwrap();
            notices.iter().filter(|n| n.contains(&name)).count()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A list of numbers, one on each line, with `end` behind the last.
    fn numbers(text: &str) -> Option<Vec<u32>> {
        let list = text.strip_suffix("end")?;
        list.lines().map(|l| l.parse().ok()).collect()
    }

    fn load(path: &Path) -> Option<Vec<u32>> {
        load_config(path, "数字", numbers)
    }

    #[test]
    fn damaged_files_are_kept_and_the_last_good_version_comes_back() {
        for (name, damaged) in [("slip", "1\n2x\nend"), ("half", "1\n2"), ("empty", "")] {
            let dir = Folder::new(name);
            let path = dir.file();
            save_config(&path, "1\nend", false).unwrap();
            save_config(&path, "1\n2\nend", false).unwrap();
            fs::write(&path, damaged).unwrap();

            assert_eq!(load(&path), Some(vec![1, 2]), "{name}");
            assert_eq!(dir.broken(), [damaged], "{name}");
            assert_eq!(dir.notices(), 1, "{name}");
            // From then on everything is back to normal.
            assert_eq!(load(&path), Some(vec![1, 2]), "{name}");
            save_config(&path, "3\nend", false).unwrap();
            assert_eq!(load(&path), Some(vec![3]), "{name}");
            assert_eq!(dir.broken(), [damaged], "{name}");
            assert_eq!(dir.notices(), 1, "{name}");
        }
    }

    #[test]
    fn without_a_copy_nothing_is_overwritten() {
        let dir = Folder::new("no-copy");
        let path = dir.file();
        assert_eq!(load(&path), None);
        assert_eq!(dir.notices(), 0);

        fs::write(&path, "1\n2\n3").unwrap();
        assert_eq!(load(&path), None);
        assert_eq!(dir.notices(), 1);
        save_config(&path, "4\nend", false).unwrap();
        assert_eq!(dir.broken(), ["1\n2\n3"]);
        assert_eq!(load(&path), Some(vec![4]));
    }

    #[test]
    fn changes_by_hand_count_once_they_were_read() {
        let dir = Folder::new("by-hand");
        let path = dir.file();
        save_config(&path, "1\nend", false).unwrap();
        fs::write(&path, "1\n7\nend").unwrap();
        assert_eq!(load(&path), Some(vec![1, 7]));
        fs::write(&path, "oops").unwrap();
        assert_eq!(load(&path), Some(vec![1, 7]));
    }

    #[test]
    fn a_failed_save_leaves_the_old_file_alone() {
        let dir = Folder::new("failed");
        let path = dir.file();
        save_config(&path, "1\nend", false).unwrap();
        let folder = path.join("not-a-folder").join("list.txt");
        assert!(save_config(&folder, "2\nend", false).is_err());
        assert_eq!(load(&path), Some(vec![1]));
        let left: Vec<_> = fs::read_dir(&dir.0).unwrap().collect();
        assert_eq!(left.len(), 2, "{left:?}");
    }

    #[cfg(unix)]
    #[test]
    fn links_and_rights_stay_as_they_are() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let rights = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let dir = Folder::new("rights");
        let real = dir.0.join("dotfiles.txt");
        fs::write(&real, "1\nend").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        let path = dir.file();
        symlink(&real, &path).unwrap();
        save_config(&path, "2\nend", false).unwrap();
        assert_eq!(fs::read_to_string(&real).unwrap(), "2\nend");
        assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
        assert_eq!(rights(&real), 0o640);

        let private = dir.0.join("passwords.txt");
        fs::write(&private, "1\nend").unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o644)).unwrap();
        save_config(&private, "2\nend", true).unwrap();
        assert_eq!(rights(&private), 0o600);
        assert_eq!(rights(&copy_of(&private)), 0o600);
        // Also when the copy is made from what was read.
        fs::write(&private, "3\nend").unwrap();
        load(&private);
        assert_eq!(fs::read_to_string(copy_of(&private)).unwrap(), "3\nend");
        assert_eq!(rights(&copy_of(&private)), 0o600);
    }

    #[test]
    fn reading_never_meets_an_unfinished_file() {
        let dir = Folder::new("busy");
        let path = dir.file();
        save_config(&path, "0\nend", false).unwrap();
        std::thread::scope(|s| {
            for writer in 0..2 {
                let path = &path;
                s.spawn(move || {
                    for n in 0..60 {
                        let list: String =
                            (0..200).map(|i| format!("{}\n", n * writer + i)).collect();
                        save_config(path, &format!("{list}end"), false).unwrap();
                    }
                });
            }
            for _ in 0..2 {
                s.spawn(|| (0..400).for_each(|_| assert!(load(&path).is_some())));
            }
        });
        assert_eq!(dir.notices(), 0);
        assert!(dir.broken().is_empty());
        let left: Vec<_> = fs::read_dir(&dir.0).unwrap().collect();
        assert_eq!(left.len(), 2, "{left:?}");
    }
}
