use super::{io, Kind, OsStr, OsString, Path, Removal};
use std::fs::File;

#[cfg(unix)]
mod imp {
    use super::*;
    use rustix::{
        fd::OwnedFd,
        fs::{self, AtFlags, FileType, Mode, OFlags, CWD},
    };
    use std::os::unix::ffi::OsStrExt;

    pub(super) type Identity = (i128, i128);
    pub(in super::super) struct Dir(OwnedFd);

    #[cfg(target_os = "linux")]
    const TRAVERSE: OFlags = OFlags::PATH;
    #[cfg(target_os = "macos")]
    const TRAVERSE: OFlags = OFlags::from_bits_retain(libc::O_SEARCH as _);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    const TRAVERSE: OFlags = OFlags::RDONLY;

    const OPEN_DIR: OFlags = TRAVERSE
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC)
        .union(OFlags::NOFOLLOW);

    fn identity(stat: fs::Stat) -> Identity {
        (stat.st_dev.into(), stat.st_ino.into())
    }

    impl Dir {
        pub(in super::super) fn open_root(path: &Path) -> io::Result<Self> {
            Ok(Self(fs::openat(CWD, path, OPEN_DIR, Mode::empty())?))
        }

        pub(in super::super) fn child(&self, name: &OsStr) -> io::Result<Self> {
            Ok(Self(fs::openat(&self.0, name, OPEN_DIR, Mode::empty())?))
        }

        pub(in super::super) fn child_on_same_mount(&self, name: &OsStr) -> io::Result<Self> {
            #[cfg(target_os = "linux")]
            {
                // Require Linux 5.6+ for openat2: a device ID alone misses same-filesystem bind mounts.
                Ok(Self(fs::openat2(
                    &self.0,
                    name,
                    OPEN_DIR,
                    Mode::empty(),
                    fs::ResolveFlags::NO_XDEV,
                )?))
            }
            #[cfg(not(target_os = "linux"))]
            {
                let child = self.child(name)?;
                if child.identity()?.0 != self.identity()?.0 {
                    return Err(io::Error::other(
                        "Không xoá dữ liệu trên ổ đĩa được gắn vào thư mục",
                    ));
                }
                #[cfg(target_os = "macos")]
                if fs::fstatfs(&self.0)?.f_mntonname != fs::fstatfs(&child.0)?.f_mntonname {
                    return Err(io::Error::other(
                        "Không xoá dữ liệu trên ổ đĩa được gắn vào thư mục",
                    ));
                }
                Ok(child)
            }
        }

        pub(in super::super) fn identity(&self) -> io::Result<Identity> {
            Ok(identity(fs::fstat(&self.0)?))
        }

        pub(in super::super) fn home_identity(home: &Path) -> io::Result<Identity> {
            Ok(identity(fs::statat(CWD, home, AtFlags::empty())?))
        }

        pub(in super::super) fn names(&self) -> io::Result<Vec<OsString>> {
            let fd = fs::openat(
                &self.0,
                ".",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            fs::Dir::new(fd)?
                .filter_map(|entry| match entry {
                    Ok(entry) => match entry.file_name().to_bytes() {
                        b"." | b".." => None,
                        name => Some(Ok(OsStr::from_bytes(name).to_owned())),
                    },
                    Err(err) => Some(Err(err.into())),
                })
                .collect()
        }

        pub(in super::super) fn kind(&self, name: &OsStr) -> io::Result<Kind> {
            let stat = fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?;
            Ok(match FileType::from_raw_mode(stat.st_mode) {
                FileType::Directory => Kind::Directory,
                FileType::RegularFile => Kind::File(stat.st_size.max(0) as u64),
                _ => Kind::Other,
            })
        }

        pub(in super::super) fn remove(&self, name: &OsStr, removal: Removal) -> io::Result<bool> {
            let kind = self.kind(name)?;
            if !removal.accepts(&kind) {
                return Ok(false);
            }
            match kind {
                Kind::Directory => {
                    let child = self.child_on_same_mount(name)?;
                    for entry in child.names()? {
                        child.remove(&entry, Removal::Any)?;
                    }
                    child.remove_empty(self, name)?;
                }
                _ => self.remove_file(name)?,
            }
            Ok(true)
        }

        pub(in super::super) fn remove_empty(self, parent: &Self, name: &OsStr) -> io::Result<()> {
            // POSIX has no unlink-by-handle. Only the final empty-directory removal uses a name.
            let current = fs::statat(&parent.0, name, AtFlags::SYMLINK_NOFOLLOW)?;
            if identity(current) != self.identity()? {
                return Err(io::Error::other("Thư mục dữ liệu đã thay đổi"));
            }
            Ok(fs::unlinkat(&parent.0, name, AtFlags::REMOVEDIR)?)
        }

        pub(in super::super) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
            Ok(fs::unlinkat(&self.0, name, AtFlags::empty())?)
        }

        /// Removes `name` only if it is still the file behind `file`.
        pub(in super::super) fn remove_same_file(
            &self,
            name: &OsStr,
            file: File,
        ) -> io::Result<()> {
            // POSIX has no unlink-by-handle; compare identities right before unlinking.
            let current = fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?;
            if identity(current) != identity(fs::fstat(&file)?) {
                return Err(io::Error::other("Tệp ghi chú đã thay đổi"));
            }
            Ok(fs::unlinkat(&self.0, name, AtFlags::empty())?)
        }

        pub(in super::super) fn create_new(&self, name: &OsStr) -> io::Result<File> {
            let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
            Ok(fs::openat(&self.0, name, flags, Mode::RUSR | Mode::WUSR)?.into())
        }

        pub(in super::super) fn open_single_link_file_for_write(
            &self,
            name: &OsStr,
        ) -> io::Result<File> {
            let flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            let fd = fs::openat(&self.0, name, flags, Mode::empty())?;
            let stat = fs::fstat(&fd)?;
            if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1
            {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            Ok(fd.into())
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::{
        fs,
        os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        },
        path::{Component, PathBuf},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        SetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    pub(super) type Identity = (u64, [u8; 16]);
    pub(in super::super) struct Dir {
        path: PathBuf,
        handle: File,
    }

    fn open(path: &Path, access: u32, share: u32) -> io::Result<File> {
        fs::OpenOptions::new()
            .access_mode(access)
            .share_mode(share)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    fn identity(handle: &File) -> io::Result<Identity> {
        let mut info = FILE_ID_INFO::default();
        // SAFETY: the handle is live and the output buffer matches FileIdInfo.
        if unsafe {
            GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                FileIdInfo,
                (&mut info as *mut FILE_ID_INFO).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok((info.VolumeSerialNumber, info.FileId.Identifier))
    }

    fn is_reparse_point(meta: &fs::Metadata) -> bool {
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }

    fn classify(meta: &fs::Metadata) -> Kind {
        if is_reparse_point(meta) {
            Kind::Other
        } else if meta.is_dir() {
            Kind::Directory
        } else if meta.is_file() {
            Kind::File(meta.len())
        } else {
            Kind::Other
        }
    }

    impl Dir {
        pub(in super::super) fn open_root(path: &Path) -> io::Result<Self> {
            // Holding every ancestor open without write/delete sharing pins the path and
            // prevents a junction from being installed between validation and a name lookup.
            let handle = open(
                path,
                FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ,
            )?;
            let meta = handle.metadata()?;
            if !meta.is_dir() || is_reparse_point(&meta) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Ok(Self {
                path: path.to_owned(),
                handle,
            })
        }

        pub(in super::super) fn child(&self, name: &OsStr) -> io::Result<Self> {
            if !matches!(Path::new(name).components().next(), Some(Component::Normal(part)) if part == name)
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Self::open_root(&self.path.join(name))
        }

        pub(in super::super) fn child_on_same_mount(&self, name: &OsStr) -> io::Result<Self> {
            // child() refuses reparse points, including mounted volumes and junctions.
            self.child(name)
        }

        pub(in super::super) fn identity(&self) -> io::Result<Identity> {
            identity(&self.handle)
        }

        pub(in super::super) fn home_identity(path: &Path) -> io::Result<Identity> {
            let handle = open(
                &path.canonicalize()?,
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            )?;
            identity(&handle)
        }

        pub(in super::super) fn names(&self) -> io::Result<Vec<OsString>> {
            fs::read_dir(&self.path)?
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect()
        }

        pub(in super::super) fn kind(&self, name: &OsStr) -> io::Result<Kind> {
            let meta = self.path.join(name).symlink_metadata()?;
            Ok(classify(&meta))
        }

        pub(in super::super) fn remove(&self, name: &OsStr, removal: Removal) -> io::Result<bool> {
            let path = self.path.join(name);
            let meta = path.symlink_metadata()?;
            let directory = meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0;
            let reparse_point = is_reparse_point(&meta);
            if !removal.accepts(&classify(&meta)) {
                return Ok(false);
            }
            if !directory {
                self.remove_file(name)?;
            } else if reparse_point {
                fs::remove_dir(path)?;
            } else {
                // Windows std does not follow nested symbolic links or junctions.
                fs::remove_dir_all(path)?;
            }
            Ok(true)
        }

        /// Removes `name` only if it is still the file behind `file`, deleting by handle.
        pub(in super::super) fn remove_same_file(
            &self,
            name: &OsStr,
            file: File,
        ) -> io::Result<()> {
            let id = identity(&file)?;
            // The read handle does not share DELETE; close it before opening for deletion.
            drop(file);
            let delete = open(
                &self.path.join(name),
                FILE_READ_ATTRIBUTES | DELETE,
                FILE_SHARE_READ,
            )?;
            if identity(&delete)? != id {
                return Err(io::Error::other("Tệp ghi chú đã thay đổi"));
            }
            let info = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: the handle has DELETE access and the struct matches FileDispositionInfo.
            if unsafe {
                SetFileInformationByHandle(
                    delete.as_raw_handle(),
                    FileDispositionInfo,
                    (&info as *const FILE_DISPOSITION_INFO).cast(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(in super::super) fn remove_empty(
            self,
            _parent: &Self,
            _name: &OsStr,
        ) -> io::Result<()> {
            let Self { path, handle } = self;
            // Hold an extra handle across the access-mode change to prevent file-ID reuse.
            let original = open(
                &path,
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            )?;
            let id = identity(&handle)?;
            drop(handle);
            let delete = open(&path, FILE_READ_ATTRIBUTES | DELETE, FILE_SHARE_READ)?;
            if identity(&delete)? != id {
                return Err(io::Error::other("Thư mục dữ liệu đã thay đổi"));
            }
            let info = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: the handle has DELETE access and the struct matches FileDispositionInfo.
            let result = unsafe {
                SetFileInformationByHandle(
                    delete.as_raw_handle(),
                    FileDispositionInfo,
                    (&info as *const FILE_DISPOSITION_INFO).cast(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            };
            let status = if result == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            };
            drop(original);
            status
        }

        pub(in super::super) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
            fs::remove_file(self.path.join(name))
        }

        pub(in super::super) fn create_new(&self, name: &OsStr) -> io::Result<File> {
            File::create_new(self.path.join(name))
        }

        pub(in super::super) fn open_single_link_file_for_write(
            &self,
            name: &OsStr,
        ) -> io::Result<File> {
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.path.join(name))?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: the handle is live and the output buffer has the required type.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
                || info.nNumberOfLinks != 1
            {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            Ok(file)
        }
    }
}

pub(super) use imp::Dir;
