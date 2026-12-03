use crate::lock::InstanceLock;
use anyhow::Context;
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Write},
    path::{Component, Path, PathBuf},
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
const LOCKS: [&str; 2] = ["tube2pod.lock", "desktop.lock"];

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

#[path = "purge_dir.rs"]
mod backend;
use backend::Dir;

#[derive(PartialEq, Eq)]
enum Kind {
    Directory,
    File(u64),
    Other,
}

enum Removal {
    FileOnly,
    DirectoryOnly,
    #[cfg(unix)]
    Any,
}

impl Removal {
    fn accepts(&self, kind: &Kind) -> bool {
        !matches!(
            (self, kind),
            (Self::FileOnly, Kind::Directory) | (Self::DirectoryOnly, Kind::File(_))
        )
    }
}

const DATA_CHANGED: &str = "Thư mục dữ liệu đã thay đổi; không xoá dữ liệu";

struct Target {
    input: PathBuf,
    path: PathBuf,
    dirs: Vec<Dir>,
}

impl Target {
    fn open(input: &Path) -> io::Result<Self> {
        let input = if input.is_absolute() {
            input.to_path_buf()
        } else {
            std::env::current_dir()?.join(input)
        };
        let mut parts = input.components().peekable();
        let mut path = PathBuf::new();
        if let Some(Component::Prefix(prefix)) = parts.peek() {
            use std::path::Prefix;
            if !matches!(
                prefix.kind(),
                Prefix::Disk(_)
                    | Prefix::VerbatimDisk(_)
                    | Prefix::UNC(..)
                    | Prefix::VerbatimUNC(..)
            ) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            path.push(parts.next().unwrap());
        }
        match parts.next() {
            Some(Component::RootDir) => path.push(std::path::MAIN_SEPARATOR_STR),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
        #[cfg(windows)]
        // Only canonicalize the volume root, never any user-supplied directory components.
        let mut path = path.canonicalize()?;
        let mut dirs = vec![Dir::open_root(&path)?];
        for part in parts {
            match part {
                Component::Normal(name) => {
                    dirs.push(dirs.last().unwrap().child(name)?);
                    path.push(name);
                }
                Component::ParentDir if dirs.len() > 1 => {
                    dirs.pop();
                    path.pop();
                }
                Component::ParentDir | Component::CurDir => {}
                _ => return Err(io::ErrorKind::InvalidInput.into()),
            }
        }
        Ok(Self { input, path, dirs })
    }

    fn dir(&self) -> &Dir {
        self.dirs.last().unwrap()
    }

    fn data_identity(&self) -> anyhow::Result<String> {
        let identity = self
            .dir()
            .identity()
            .context("Không xác định được thư mục dữ liệu")?;
        Ok(serde_json::to_string(&identity)?)
    }

    fn revalidate(&self) -> anyhow::Result<()> {
        let current = Self::open(&self.input).context(DATA_CHANGED)?;
        if current.dir().identity().context(DATA_CHANGED)?
            != self.dir().identity().context(DATA_CHANGED)?
        {
            anyhow::bail!("{DATA_CHANGED}");
        }
        Ok(())
    }

    fn preview(&self) -> anyhow::Result<Vec<(PathBuf, u64)>> {
        let dir = self.dir();
        let read_error = "Không tính được dung lượng dữ liệu sẽ xoá";
        let mut entries = Vec::new();
        for name in dir.names().context(read_error)? {
            let Some((_, removal)) = allowed_entry(&name) else {
                continue;
            };
            let kind = dir.kind(&name).context(read_error)?;
            if removal.accepts(&kind) {
                entries.push((
                    self.path.join(&name),
                    entry_size(dir, &name, kind).context(read_error)?,
                ));
            }
        }
        entries.sort_unstable();
        Ok(entries)
    }
}

fn open_target(dir: &Path, home: Option<&Path>) -> Result<Target, Refusal> {
    let target = Target::open(dir).map_err(|_| Refusal::NotTube2Pod)?;
    if target.dirs.len() == 1 {
        return Err(Refusal::Root);
    }
    if let Some(home) = home {
        let id = target.dir().identity().map_err(|_| Refusal::NotTube2Pod)?;
        if Dir::home_identity(home).ok() == Some(id) {
            return Err(Refusal::Home);
        }
    }
    Ok(target)
}

fn validate_target(dir: &Path, home: Option<&Path>) -> Result<Target, Refusal> {
    let target = open_target(dir, home)?;
    require_marker(target.dir())?;
    Ok(target)
}

fn require_marker(dir: &Dir) -> Result<(), Refusal> {
    let names = dir.names().map_err(|_| Refusal::NotTube2Pod)?;
    // Validate the enumerated names, not a lookup that may ignore case on this volume.
    if names.iter().any(|name| {
        MARKERS.iter().any(|marker| name == *marker)
            && dir.kind(name).is_ok_and(|kind| {
                if name == "tools" {
                    kind == Kind::Directory
                } else {
                    matches!(kind, Kind::File(_))
                }
            })
    }) {
        Ok(())
    } else {
        Err(Refusal::NotTube2Pod)
    }
}

pub fn check_purgeable(dir: &Path, home: Option<&Path>) -> Result<(), Refusal> {
    validate_target(dir, home).map(|_| ())
}

pub(super) fn data_identity(dir: &Path, home: Option<&Path>) -> anyhow::Result<String> {
    validate_target(dir, home)?.data_identity()
}

pub(super) fn acquire_locks(dir: &Path) -> anyhow::Result<[InstanceLock; 2]> {
    lock_target(&Target::open(dir)?)
}

fn lock_target(target: &Target) -> anyhow::Result<[InstanceLock; 2]> {
    let dir = target.dir();
    fill_locks(dir, lock_existing(dir)?)
}

fn lock_existing(dir: &Dir) -> anyhow::Result<[Option<InstanceLock>; 2]> {
    let names = dir.names()?;
    let mut locks = [None, None];
    for (name, lock) in LOCKS.map(OsStr::new).into_iter().zip(&mut locks) {
        if names.iter().any(|entry| entry == name) {
            *lock = Some(InstanceLock::from_file(
                dir.open_single_link_file_for_write(name)?,
            )?);
        }
    }
    Ok(locks)
}

fn fill_locks(
    dir: &Dir,
    mut locks: [Option<InstanceLock>; 2],
) -> anyhow::Result<[InstanceLock; 2]> {
    for (name, lock) in LOCKS.map(OsStr::new).into_iter().zip(&mut locks) {
        if lock.is_none() {
            *lock = Some(InstanceLock::from_file(dir.create_new(name)?)?);
        }
    }
    Ok(locks.map(Option::unwrap))
}

pub(super) struct LockedData {
    target: Target,
    locks: [InstanceLock; 2],
}

impl LockedData {
    pub(super) fn acquire(dir: &Path, home: Option<&Path>) -> anyhow::Result<Self> {
        let target = open_target(dir, home)?;
        let running = "Hãy tắt Tube2Pod trước khi gỡ";
        // First launch can hold desktop.lock before writing any data marker.
        let locks = lock_existing(target.dir()).context(running)?;
        require_marker(target.dir())?;
        let locks = fill_locks(target.dir(), locks).context(running)?;
        Ok(Self { target, locks })
    }

    pub(super) fn try_acquire_confirmed(
        dir: &Path,
        home: Option<&Path>,
        expected: &OsStr,
    ) -> anyhow::Result<Option<Self>> {
        let target = validate_target(dir, home)?;
        if expected != target.data_identity()?.as_str() {
            anyhow::bail!("{DATA_CHANGED}");
        }
        Ok(lock_target(&target)
            .ok()
            .map(|locks| Self { target, locks }))
    }

    pub(super) fn data_identity(&self) -> anyhow::Result<String> {
        self.target.data_identity()
    }

    pub(super) fn preview(&self) -> anyhow::Result<Vec<(PathBuf, u64)>> {
        self.revalidate()?;
        self.target.preview()
    }

    pub(super) fn revalidate(&self) -> anyhow::Result<()> {
        self.target.revalidate()?;
        Ok(require_marker(self.target.dir())?)
    }

    pub(super) fn purge(self) -> anyhow::Result<PurgeReport> {
        self.revalidate()?;
        let Self { target, locks } = self;
        purge_target(target, move || drop(locks))
    }

    pub(super) fn uninstall(
        self,
        remove_program: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<PurgeReport> {
        self.revalidate()?;
        let Self { target, locks } = self;
        uninstall_target(target, remove_program, move || drop(locks))
    }
}

pub fn purge_data(dir: &Path, home: Option<&Path>) -> anyhow::Result<PurgeReport> {
    purge_target(validate_target(dir, home)?, || {})
}

fn entry_size(dir: &Dir, name: &OsStr, kind: Kind) -> io::Result<u64> {
    match kind {
        Kind::File(bytes) => Ok(bytes),
        Kind::Directory => {
            let child = dir.child_on_same_mount(name)?;
            child.names()?.iter().try_fold(0u64, |total, name| {
                Ok(total.saturating_add(entry_size(&child, name, child.kind(name)?)?))
            })
        }
        Kind::Other => Ok(0),
    }
}

fn allowed_entry(name: &OsStr) -> Option<(usize, Removal)> {
    // Match actual entry names, even on filesystems with case-insensitive lookup.
    let index = ALLOWLIST.iter().position(|allowed| name == *allowed)?;
    let removal = match ALLOWLIST[index] {
        "audio" | "transcripts" | "shows" | "backups" | "identity" | "tmp" | "tools"
        | "sharing" => Removal::DirectoryOnly,
        _ => Removal::FileOnly,
    };
    Some((index, removal))
}

fn purge_target(mut target: Target, before_unlock: impl FnOnce()) -> anyhow::Result<PurgeReport> {
    let mut allowed = Vec::new();
    let mut kept = Vec::new();
    for name in target
        .dir()
        .names()
        .context("Không đọc được thư mục dữ liệu")?
    {
        match allowed_entry(&name) {
            Some((index, removal)) => allowed.push((index, name, removal)),
            None => kept.push(target.path.join(name)),
        }
    }
    allowed.sort_unstable_by_key(|(index, _, _)| *index);
    let mut removed = Vec::new();
    let mut before_unlock = Some(before_unlock);
    for (_, name, removal) in allowed {
        if LOCKS.iter().any(|lock| name == *lock) {
            if let Some(unlock) = before_unlock.take() {
                unlock();
            }
        }
        let path = target.path.join(&name);
        match target.dir().remove(&name, removal) {
            Ok(true) => removed.push(path),
            Ok(false) => kept.push(path),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("Không xoá được {}", path.display()))
            }
        }
    }

    kept.sort();
    if kept.is_empty() {
        let leaf = target.dirs.pop().unwrap();
        leaf.remove_empty(target.dir(), target.path.file_name().unwrap())
            .context("Không xoá được thư mục dữ liệu")?;
    }
    Ok(PurgeReport { removed, kept })
}

/// The failure note left by an earlier uninstall, opened without following links.
pub struct FailedNote {
    pub text: String,
    dir: Dir,
    file: File,
}

impl FailedNote {
    /// Empties the file that was read, then removes it if the name still refers to it.
    /// A replacement (or a case-only alias) is left alone.
    pub fn clear(self) -> io::Result<()> {
        self.file.set_len(0)?;
        self.dir
            .remove_same_file(OsStr::new(FAILED_NOTE), self.file)
    }
}

/// Opens the failure note left by an earlier uninstall, without following links or
/// touching a hard-linked file.
pub fn open_failed_note(dir: &Path) -> Option<FailedNote> {
    let dir = Dir::open_root(dir).ok()?;
    let name = OsStr::new(FAILED_NOTE);
    // A lookup alone may match a case-only alias on this volume.
    if !dir.names().ok()?.iter().any(|entry| entry == name)
        || !matches!(dir.kind(name).ok()?, Kind::File(_))
    {
        return None;
    }
    let mut file = dir.open_single_link_file_for_write(name).ok()?;
    let mut text = String::new();
    io::Read::read_to_string(&mut file, &mut text).ok()?;
    Some(FailedNote { text, dir, file })
}

fn write_failed_note(dir: &Dir, error: &anyhow::Error) -> io::Result<()> {
    let name = OsStr::new(FAILED_NOTE);
    let mut file = match dir.create_new(name) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            // A lookup alone may match a case-only alias on this volume.
            if !dir.names()?.iter().any(|entry| entry == name)
                || !matches!(dir.kind(name)?, Kind::File(_))
            {
                return Err(error);
            }
            let file = dir.open_single_link_file_for_write(name)?;
            file.set_len(0)?;
            file
        }
        Err(error) => return Err(error),
    };
    writeln!(
        file,
        "Không gỡ được Tube2Pod; dữ liệu vẫn còn nguyên. Lý do: {error:#}"
    )
}

pub fn uninstall_with(
    dir: &Path,
    home: Option<&Path>,
    remove_program: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<PurgeReport> {
    uninstall_target(validate_target(dir, home)?, remove_program, || {})
}

fn uninstall_target(
    target: Target,
    remove_program: impl FnOnce() -> anyhow::Result<()>,
    before_unlock: impl FnOnce(),
) -> anyhow::Result<PurgeReport> {
    let result = remove_program();
    let validated = target
        .revalidate()
        .and_then(|()| Ok(require_marker(target.dir())?));
    match (result, validated) {
        (Ok(()), Ok(())) => purge_target(target, before_unlock),
        (Err(error), Ok(())) => match write_failed_note(target.dir(), &error) {
            Ok(()) => Err(error),
            Err(note_error) => {
                Err(error.context(format!("Không ghi được lý do gỡ thất bại: {note_error}")))
            }
        },
        (Ok(()), Err(changed)) => Err(changed),
        (Err(error), Err(changed)) => Err(error.context(changed)),
    }
}

pub fn preview_size(dir: &Path, home: Option<&Path>) -> anyhow::Result<u64> {
    Ok(validate_target(dir, home)?
        .preview()?
        .into_iter()
        .fold(0u64, |total, (_, bytes)| total.saturating_add(bytes)))
}

pub fn dir_size(dir: &Path) -> u64 {
    fn size(dir: &Dir) -> u64 {
        dir.names()
            .unwrap_or_default()
            .iter()
            .fold(0u64, |total, name| {
                let bytes = match dir.kind(name) {
                    Ok(Kind::File(bytes)) => bytes,
                    Ok(Kind::Directory) => dir.child_on_same_mount(name).as_ref().map_or(0, size),
                    _ => 0,
                };
                total.saturating_add(bytes)
            })
    }
    Target::open(dir).map_or(0, |target| size(target.dir()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_failed_note_leaves_a_replacement_alone() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join(FAILED_NOTE);
        fs::write(&note, "old reason").unwrap();
        let opened = open_failed_note(dir.path()).unwrap();
        assert_eq!(opened.text, "old reason");
        // Swap in another file under the same name before clearing.
        fs::rename(&note, dir.path().join("moved.txt")).unwrap();
        fs::write(&note, "replacement").unwrap();
        assert!(opened.clear().is_err());
        assert_eq!(fs::read_to_string(&note).unwrap(), "replacement");

        let opened = open_failed_note(dir.path()).unwrap();
        opened.clear().unwrap();
        assert!(!note.exists());
    }
    use std::{fs, path::Path};
    fn tempdir() -> io::Result<tempfile::TempDir> {
        tempfile::tempdir_in(std::env::temp_dir().canonicalize()?)
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_data_refuses_a_directory_replaced_while_waiting_for_confirmation() {
        let temp = tempdir().unwrap();
        let data = temp.path().join("data");
        let original = temp.path().join("original");
        fs::create_dir(&data).unwrap();
        fs::write(data.join("tube2pod.db"), "original").unwrap();
        let locked = LockedData::acquire(&data, None).unwrap();
        fs::rename(&data, &original).unwrap();
        fs::create_dir(&data).unwrap();
        fs::write(data.join("tube2pod.db"), "replacement").unwrap();

        assert!(locked.purge().is_err());
        assert_eq!(fs::read(original.join("tube2pod.db")).unwrap(), b"original");
        assert_eq!(fs::read(data.join("tube2pod.db")).unwrap(), b"replacement");
    }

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
    fn keeps_directories_at_file_only_names() {
        let data = tempdir().unwrap();
        let dir = data.path().canonicalize().unwrap();
        fs::create_dir(dir.join("tools")).unwrap();
        let names = ["desktop.lock", "tube2pod.db"];
        for name in names {
            fs::create_dir(dir.join(name)).unwrap();
            fs::write(dir.join(name).join("keep.txt"), "personal file").unwrap();
        }

        let report = purge_data(&dir, None).unwrap();
        assert_eq!(report.kept, names.map(|name| dir.join(name)));
        assert_eq!(report.removed, [dir.join("tools")]);
        for name in names {
            assert_eq!(
                fs::read(dir.join(name).join("keep.txt")).unwrap(),
                b"personal file"
            );
        }
    }

    #[test]
    fn keeps_regular_files_at_directory_only_names() {
        let data = tempdir().unwrap();
        let dir = data.path().canonicalize().unwrap();
        let db = dir.join("tube2pod.db");
        let audio = dir.join("audio");
        fs::write(&db, "db").unwrap();
        fs::write(&audio, "personal file").unwrap();

        let report = purge_data(&dir, None).unwrap();
        assert_eq!(report.kept, std::slice::from_ref(&audio));
        assert_eq!(report.removed, [db]);
        assert_eq!(fs::read(audio).unwrap(), b"personal file");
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
    fn repeated_failures_record_the_latest_reason() {
        let data = tempdir().unwrap();
        let dir = data.path();
        fs::create_dir(dir.join("tools")).unwrap();

        assert!(uninstall_with(dir, None, || anyhow::bail!("đã huỷ hộp thoại")).is_err());
        let note = dir.join(FAILED_NOTE);
        assert!(fs::read_to_string(&note)
            .unwrap()
            .contains("đã huỷ hộp thoại"));
        assert!(uninstall_with(dir, None, || anyhow::bail!("hết giờ")).is_err());
        let message = fs::read_to_string(note).unwrap();
        assert!(message.contains("hết giờ"), "{message}");
        assert!(!message.contains("đã huỷ hộp thoại"));
        assert!(dir.join("tools").is_dir());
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
    fn failure_note_refuses_existing_symlink_without_changing_target() {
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
        assert!(note.symlink_metadata().unwrap().is_symlink());
    }

    #[test]
    fn failure_note_refuses_existing_hard_link_without_changing_target() {
        let data = tempdir().unwrap();
        let dir = data.path();
        fs::create_dir(dir.join("tools")).unwrap();
        let personal_file = dir.join("keep.txt");
        let note = dir.join(FAILED_NOTE);
        fs::write(&personal_file, "personal file").unwrap();
        fs::hard_link(&personal_file, &note).unwrap();

        assert!(uninstall_with(dir, None, || anyhow::bail!("đã huỷ")).is_err());
        assert_eq!(fs::read(personal_file).unwrap(), b"personal file");
        assert_eq!(fs::read(note).unwrap(), b"personal file");
    }

    #[test]
    #[ignore = "requires a case-insensitive directory in T2P_CASE_INSENSITIVE_TMP"]
    fn failure_note_preserves_case_variant_on_case_insensitive_volume() {
        let parent = std::env::var_os("T2P_CASE_INSENSITIVE_TMP").unwrap();
        let data = tempfile::tempdir_in(parent).unwrap();
        let dir = data.path();
        fs::create_dir(dir.join("tools")).unwrap();
        let variant = dir.join("UNINSTALL-FAILED.TXT");
        fs::write(&variant, "personal file").unwrap();
        assert_eq!(fs::read(dir.join(FAILED_NOTE)).unwrap(), b"personal file");
        assert!(uninstall_with(dir, None, || anyhow::bail!("đã huỷ")).is_err());
        assert_eq!(fs::read(&variant).unwrap(), b"personal file");
        assert!(dir.join("tools").is_dir());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a private bind-mount fixture in T2P_BIND_MOUNT_DATA"]
    fn purge_refuses_same_filesystem_bind_mount() {
        use std::os::unix::fs::MetadataExt;
        let dir = PathBuf::from(std::env::var_os("T2P_BIND_MOUNT_DATA").unwrap());
        assert_eq!(
            fs::metadata(&dir).unwrap().dev(),
            fs::metadata(dir.join("audio")).unwrap().dev()
        );
        let sentinel = dir.join("audio/keep.mp3");
        assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
        assert!(purge_data(&dir, None).is_err());
        assert_eq!(fs::read(sentinel).unwrap(), b"keep");
    }

    #[cfg(unix)]
    #[test]
    fn purges_data_below_search_only_parent() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempdir().unwrap();
        let parent = temp.path().join("search-only");
        let data = parent.join("data");
        fs::create_dir_all(data.join("tools")).unwrap();
        fs::write(data.join("notes.txt"), "keep").unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o111)).unwrap();
        let cannot_list = fs::read_dir(&parent).is_err();
        let checked = check_purgeable(&data, None);
        let result = purge_data(&data, None);
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(cannot_list, "run this test as an unprivileged user");
        assert_eq!(checked, Ok(()));
        assert_eq!(result.unwrap().kept, [data.join("notes.txt")]);
        assert!(!data.join("tools").exists());
    }

    #[test]
    fn case_only_marker_does_not_authorize_purge() {
        let data = tempdir().unwrap();
        let dir = data.path();
        fs::create_dir(dir.join("TOOLS")).unwrap();
        fs::create_dir(dir.join("audio")).unwrap();
        assert_eq!(check_purgeable(dir, None), Err(Refusal::NotTube2Pod));
        assert!(purge_data(dir, None).is_err());
        assert!(dir.join("audio").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_in_data_dir_parent() {
        use std::os::unix::fs::symlink;
        let temp = tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        fs::create_dir_all(base.join("parent/data/tools")).unwrap();
        symlink(base.join("parent"), base.join("alias")).unwrap();

        let dir = base.join("alias/data");
        fs::write(base.join("parent/data/tools/ffmpeg"), "tool").unwrap();
        assert_eq!(dir_size(&dir), 0);
        assert_eq!(check_purgeable(&dir, None), Err(Refusal::NotTube2Pod));
        assert!(purge_data(&dir, None).is_err());
        assert!(base.join("parent/data/tools").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_rejects_replaced_data_dir_after_success_or_failure() {
        let temp = tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        for success in [true, false] {
            let dir = base.join(format!("data-{success}"));
            let moved = base.join(format!("moved-{success}"));
            fs::create_dir_all(dir.join("tools")).unwrap();
            let result = uninstall_with(&dir, None, || {
                fs::rename(&dir, &moved).unwrap();
                fs::create_dir_all(dir.join("tools")).unwrap();
                fs::create_dir(dir.join("audio")).unwrap();
                if success {
                    Ok(())
                } else {
                    anyhow::bail!("đã huỷ")
                }
            });
            assert!(result.is_err());
            assert!(dir.join("audio").is_dir());
            assert!(!dir.join(FAILED_NOTE).exists());
            assert!(moved.join("tools").is_dir());
            assert!(!moved.join(FAILED_NOTE).exists());
        }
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
        assert_eq!(
            check_purgeable(&alias, Some(&other)),
            Err(Refusal::NotTube2Pod)
        );
        assert_eq!(check_purgeable(&other, Some(&alias)), Err(Refusal::Home));
        assert!(purge_data(&alias, None).is_err());
        assert!(other.join("tube2pod.db").exists());
    }
}
