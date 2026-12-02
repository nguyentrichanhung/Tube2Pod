use anyhow::Context;
use std::{
    fs::{self, Metadata},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const ALLOWLIST: &[&str] = &[
    "tube2pod.db",
    "tube2pod.db-wal",
    "tube2pod.db-shm",
    "desktop-session.json",
    "relay.json",
    FAILED_NOTE,
    "audio",
    "transcripts",
    "shows",
    "backups",
    "identity",
    "tmp",
    "tools",
    "sharing",
    // Remove locks only after all other allowlisted entries.
    "desktop.lock",
    "tube2pod.lock",
];
pub const MARKERS: &[&str] = &["tube2pod.db", "tools", "desktop-session.json"];
pub const FAILED_NOTE: &str = "uninstall-failed.txt";

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("Không thể xoá dữ liệu ở thư mục gốc.")]
    Root,
    #[error("Không thể xoá dữ liệu ở thư mục cá nhân của bạn.")]
    Home,
    #[error("Không xác nhận được đây là thư mục dữ liệu của Tube2Pod.")]
    NotTube2Pod,
}

pub struct PurgeReport {
    pub removed: Vec<PathBuf>,
    pub kept: Vec<PathBuf>,
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Include junctions and other reparse points, not just symbolic links.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn purgeable_path(dir: &Path, home: Option<&Path>) -> Result<PathBuf, Refusal> {
    let absolute = dir.canonicalize().map_err(|_| Refusal::NotTube2Pod)?;
    if absolute.parent().is_none() {
        return Err(Refusal::Root);
    }
    if home.and_then(|path| path.canonicalize().ok()).as_deref() == Some(absolute.as_path()) {
        return Err(Refusal::Home);
    }

    // Check the provided leaf without following links, even with a trailing slash or `.`.
    let leaf: PathBuf = dir.components().collect();
    let meta = leaf.symlink_metadata().map_err(|_| Refusal::NotTube2Pod)?;
    if !meta.is_dir() || is_link(&meta) {
        return Err(Refusal::NotTube2Pod);
    }
    if !MARKERS.iter().any(|name| {
        absolute.join(name).symlink_metadata().is_ok_and(|meta| {
            !is_link(&meta)
                && if *name == "tools" {
                    meta.is_dir()
                } else {
                    meta.is_file()
                }
        })
    }) {
        return Err(Refusal::NotTube2Pod);
    }
    Ok(absolute)
}

pub fn check_purgeable(dir: &Path, home: Option<&Path>) -> Result<(), Refusal> {
    purgeable_path(dir, home).map(|_| ())
}

fn remove_entry(path: &Path, meta: &Metadata) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        if is_link(meta) && meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return fs::remove_dir(path);
        }
    }
    if meta.is_dir() && !is_link(meta) {
        // The standard library's recursive removal does not follow nested symlinks.
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

pub fn purge_data(dir: &Path, home: Option<&Path>) -> anyhow::Result<PurgeReport> {
    let dir = purgeable_path(dir, home)?;
    let mut allowed = Vec::new();
    let mut kept = Vec::new();
    let read_error = "Không đọc được thư mục dữ liệu";
    for entry in fs::read_dir(&dir).context(read_error)? {
        let entry = entry.context(read_error)?;
        let name = entry.file_name();
        // Match actual entry names, even on filesystems with case-insensitive lookup.
        match ALLOWLIST.iter().position(|allowed| name == *allowed) {
            Some(index) => allowed.push((index, entry.path())),
            None => kept.push(entry.path()),
        }
    }
    allowed.sort_unstable_by_key(|(index, _)| *index);
    let mut removed = Vec::new();
    for (_, path) in allowed {
        let result = match path.symlink_metadata() {
            Ok(meta) => remove_entry(&path, &meta),
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => Err(err),
        };
        result.with_context(|| format!("Không xoá được {}", path.display()))?;
        removed.push(path);
    }

    kept.sort();
    if kept.is_empty() {
        fs::remove_dir(&dir).context("Không xoá được thư mục dữ liệu")?;
    }
    Ok(PurgeReport { removed, kept })
}

fn write_failed_note(dir: &Path, error: &anyhow::Error) -> io::Result<()> {
    // Replace the note instead of opening an existing path that may be a link.
    let tmp = dir.join(format!(".{FAILED_NOTE}-{}", uuid::Uuid::new_v4()));
    let mut file = fs::File::create_new(&tmp)?;
    let result = writeln!(
        file,
        "Không gỡ được Tube2Pod; dữ liệu vẫn còn nguyên. Lý do: {error:#}"
    );
    drop(file);
    let result = result.and_then(|_| fs::rename(&tmp, dir.join(FAILED_NOTE)));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub fn uninstall_with(
    dir: &Path,
    home: Option<&Path>,
    remove_program: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<PurgeReport> {
    let dir = purgeable_path(dir, home)?;
    if let Err(error) = remove_program() {
        let note = purgeable_path(&dir, home)
            .map_err(anyhow::Error::from)
            .and_then(|dir| write_failed_note(&dir, &error).map_err(anyhow::Error::from));
        return match note {
            Ok(()) => Err(error),
            Err(note_error) => {
                Err(error.context(format!("Không ghi được lý do gỡ thất bại: {note_error}")))
            }
        };
    }
    purge_data(&dir, home)
}

pub fn dir_size(dir: &Path) -> u64 {
    let dir: PathBuf = dir.components().collect();
    let Ok(meta) = dir.symlink_metadata() else {
        return 0;
    };
    if !meta.is_dir() || is_link(&meta) {
        return 0;
    }

    let mut total = 0u64;
    let mut dirs = vec![dir];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = path.symlink_metadata() else {
                continue;
            };
            if is_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                dirs.push(path);
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};
    use tempfile::tempdir;

    #[test]
    fn purges_only_allowlisted_entries() {
        let data = tempdir().unwrap();
        let dir = data.path();
        fs::write(dir.join("tube2pod.db"), "db").unwrap();
        fs::create_dir(dir.join("audio")).unwrap();
        fs::write(dir.join("audio/a.mp3"), "audio").unwrap();
        fs::create_dir(dir.join("tools")).unwrap();
        fs::write(dir.join("tools/ffmpeg"), "tool").unwrap();
        fs::write(dir.join("notes.txt"), "notes").unwrap();
        fs::create_dir(dir.join("Photos")).unwrap();
        fs::write(dir.join("Photos/x.jpg"), "photo").unwrap();

        let report = purge_data(dir, None).unwrap();
        let dir = dir.canonicalize().unwrap();
        assert_eq!(report.kept, [dir.join("Photos"), dir.join("notes.txt")]);
        assert_eq!(fs::read(dir.join("notes.txt")).unwrap(), b"notes");
        assert_eq!(fs::read(dir.join("Photos/x.jpg")).unwrap(), b"photo");
        for name in ["tube2pod.db", "audio", "tools"] {
            assert!(!dir.join(name).exists());
            assert!(report.removed.contains(&dir.join(name)));
        }
    }

    #[test]
    fn keeps_entries_that_only_case_insensitively_match_the_allowlist() {
        let data = tempdir().unwrap();
        let dir = data.path().canonicalize().unwrap();
        fs::write(dir.join("tube2pod.db"), "db").unwrap();
        fs::write(dir.join("Audio"), "personal file").unwrap();

        let report = purge_data(&dir, None).unwrap();
        assert_eq!(report.kept, [dir.join("Audio")]);
        assert_eq!(fs::read(dir.join("Audio")).unwrap(), b"personal file");
    }

    #[test]
    fn removes_data_dir_when_empty_afterwards() {
        let temp = tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap().join("data");
        fs::create_dir(&dir).unwrap();
        for name in ["tube2pod.db", "desktop.lock", "tube2pod.lock", "relay.json"] {
            fs::write(dir.join(name), "").unwrap();
        }

        let report = purge_data(&dir, None).unwrap();
        assert!(!dir.exists());
        assert!(report.kept.is_empty());
        let locks = &report.removed[report.removed.len() - 2..];
        assert!(locks.contains(&dir.join("desktop.lock")));
        assert!(locks.contains(&dir.join("tube2pod.lock")));
    }

    #[test]
    fn refuses_root_home_and_unmarked_dirs() {
        let data = tempdir().unwrap();
        let dir = data.path();
        #[cfg(unix)]
        let root = Path::new("/");
        #[cfg(not(unix))]
        let root = dir.ancestors().last().unwrap();
        assert_eq!(check_purgeable(root, None), Err(Refusal::Root));
        fs::write(dir.join("notes.txt"), "notes").unwrap();
        assert_eq!(check_purgeable(dir, None), Err(Refusal::NotTube2Pod));
        fs::remove_file(dir.join("notes.txt")).unwrap();
        fs::create_dir(dir.join("tools")).unwrap();
        assert_eq!(check_purgeable(dir, None), Ok(()));
        assert_eq!(
            check_purgeable(&dir.join("tools/.."), Some(dir)),
            Err(Refusal::Home)
        );
    }

    #[test]
    fn failed_program_removal_keeps_data_and_writes_note() {
        let data = tempdir().unwrap();
        let dir = data.path();
        fs::write(dir.join("tube2pod.db"), "db").unwrap();
        fs::create_dir(dir.join("audio")).unwrap();
        fs::write(dir.join("audio/a.mp3"), "audio").unwrap();

        assert!(uninstall_with(dir, None, || anyhow::bail!("đã huỷ")).is_err());
        assert_eq!(fs::read(dir.join("tube2pod.db")).unwrap(), b"db");
        assert_eq!(fs::read(dir.join("audio/a.mp3")).unwrap(), b"audio");
        assert!(fs::read_to_string(dir.join("uninstall-failed.txt"))
            .unwrap()
            .contains("đã huỷ"));
    }

    #[test]
    fn successful_removal_then_purges() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("data");
        fs::create_dir(&dir).unwrap();
        let db = dir.join("tube2pod.db");
        fs::write(&db, "db").unwrap();

        uninstall_with(&dir, None, || {
            assert!(db.exists(), "data must still exist during program removal");
            Ok(())
        })
        .unwrap();
        assert!(!db.exists());
    }

    #[test]
    fn dir_size_counts_nested_files_and_ignores_missing_dirs() {
        let data = tempdir().unwrap();
        let dir = data.path();
        fs::write(dir.join("tube2pod.db"), "db").unwrap();
        fs::create_dir(dir.join("tools")).unwrap();
        fs::write(dir.join("tools/ffmpeg"), "tool").unwrap();

        assert_eq!(dir_size(dir), 6);
        assert_eq!(dir_size(&dir.join("missing")), 0);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_removed_not_followed() {
        use std::os::unix::fs::symlink;
        let data = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let dir = data.path();
        let external_file = outside.path().join("keep.mp3");
        let other_external = outside.path().join("another");
        fs::write(&external_file, "keep").unwrap();
        fs::write(&other_external, "keep too").unwrap();
        fs::create_dir(dir.join("tools")).unwrap();
        symlink(outside.path(), dir.join("audio")).unwrap();
        symlink(&other_external, dir.join("tools/link")).unwrap();
        fs::write(dir.join("notes.txt"), "notes").unwrap();

        assert_eq!(dir_size(dir), 5);
        assert_eq!(dir_size(&dir.join("audio/.")), 0);
        purge_data(dir, None).unwrap();
        assert!(dir.join("audio").symlink_metadata().is_err());
        assert!(dir.join("tools/link").symlink_metadata().is_err());
        assert_eq!(fs::read(external_file).unwrap(), b"keep");
        assert_eq!(fs::read(other_external).unwrap(), b"keep too");
    }

    #[cfg(unix)]
    #[test]
    fn failure_note_replaces_symlink_without_changing_target() {
        use std::os::unix::fs::symlink;
        let data = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let dir = data.path();
        let external_file = outside.path().join("keep.txt");
        fs::write(&external_file, "keep").unwrap();
        fs::write(dir.join("tube2pod.db"), "db").unwrap();
        let note = dir.join("uninstall-failed.txt");
        symlink(&external_file, &note).unwrap();

        assert!(uninstall_with(dir, None, || anyhow::bail!("đã huỷ")).is_err());
        assert_eq!(fs::read(external_file).unwrap(), b"keep");
        assert!(!note.symlink_metadata().unwrap().is_symlink());
        assert!(fs::read_to_string(note).unwrap().contains("đã huỷ"));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_linked_data_dir_and_link_only_marker() {
        use std::os::unix::fs::symlink;
        let temp = tempdir().unwrap();
        let data = temp.path().join("data");
        let other = temp.path().join("other");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&other).unwrap();
        fs::write(other.join("tube2pod.db"), "db").unwrap();
        symlink(other.join("tube2pod.db"), data.join("tube2pod.db")).unwrap();
        assert_eq!(check_purgeable(&data, None), Err(Refusal::NotTube2Pod));

        let alias = temp.path().join("alias");
        symlink(&other, &alias).unwrap();
        assert_eq!(
            check_purgeable(&alias.join("."), None),
            Err(Refusal::NotTube2Pod)
        );
        assert_eq!(check_purgeable(&alias, Some(&other)), Err(Refusal::Home));
        assert!(purge_data(&alias, None).is_err());
        assert!(other.join("tube2pod.db").exists());
    }
}
