//! Anchors APFS publication and its inverse to directory descriptors.

use super::ImportParents;
use crate::core::library::FileIdentity;
use crate::infra::filesystem::identity::read_unix_metadata;
use std::{
    ffi::{CStr, CString, OsStr},
    fs::{self, File, OpenOptions},
    io,
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
};

const DIRECTORY_FLAGS: libc::c_int =
    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
const READ_FLAGS: libc::c_int =
    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;

pub(super) struct Directories {
    source: Directory,
    destination: Directory,
}

struct Directory {
    path: PathBuf,
    file: File,
}

impl Directories {
    pub(super) fn open(source: &Path, destination: &Path) -> io::Result<Self> {
        Ok(Self {
            source: Directory::open(source)?,
            destination: Directory::open(destination)?,
        })
    }

    pub(super) fn identities(&self) -> io::Result<ImportParents> {
        Ok(ImportParents {
            source: self.source.identity()?,
            destination: self.destination.identity()?,
        })
    }

    pub(super) fn verify_destination(path: &Path, expected: &FileIdentity) -> io::Result<()> {
        if &Directory::open(path)?.identity()? != expected {
            return Err(io::Error::other("Import destination identity changed"));
        }
        Ok(())
    }

    pub(super) fn move_file(
        &self,
        source: &OsStr,
        destination: &OsStr,
        expected: &FileIdentity,
        reverse: bool,
    ) -> io::Result<()> {
        let (source_parent, destination_parent) = if reverse {
            (&self.destination, &self.source)
        } else {
            (&self.source, &self.destination)
        };
        let source = CString::new(source.as_bytes())?;
        let destination = CString::new(destination.as_bytes())?;
        let file = source_parent.open_regular(&source, expected)?;
        source_parent.verify_location()?;
        destination_parent.verify_location()?;
        source_parent.rename(&source, destination_parent, &destination)?;
        let result = (|| {
            destination_parent.open_regular(&destination, expected)?;
            file.sync_all()?;
            source_parent.file.sync_all()?;
            destination_parent.file.sync_all()?;
            source_parent.verify_location()?;
            destination_parent.verify_location()
        })();
        if let Err(error) = result {
            // A directory descriptor can outlive a rename. Restore only the exact
            // moved entry, without replacing any newly occupied source name.
            let restored = destination_parent
                .open_regular(&destination, expected)
                .and_then(|_| destination_parent.rename(&destination, source_parent, &source))
                .and_then(|_| source_parent.file.sync_all())
                .and_then(|_| destination_parent.file.sync_all());
            if let Err(restore_error) = restored {
                return Err(io::Error::other(format!(
                    "Import move could not be restored: {error}. {restore_error}"
                )));
            }
            return Err(error);
        }
        Ok(())
    }
}

impl Directory {
    fn open(path: &Path) -> io::Result<Self> {
        let path = expand_system_alias(path)?;
        let file = open_directory(&path)?;
        require_local_apfs(&file)?;
        Ok(Self { path, file })
    }

    fn identity(&self) -> io::Result<FileIdentity> {
        Ok(read_unix_metadata(&self.file.metadata()?))
    }

    fn verify_location(&self) -> io::Result<()> {
        let current = open_directory(&self.path)?;
        if read_unix_metadata(&current.metadata()?) != self.identity()? {
            return Err(io::Error::other("Import parent location changed"));
        }
        Ok(())
    }

    fn open_regular(&self, name: &CStr, expected: &FileIdentity) -> io::Result<File> {
        let file = open_relative(&self.file, name, READ_FLAGS)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || &read_unix_metadata(&metadata) != expected {
            return Err(io::Error::other("Import file identity changed"));
        }
        Ok(file)
    }

    fn rename(&self, source: &CStr, target: &Self, destination: &CStr) -> io::Result<()> {
        // SAFETY: Both directory descriptors and NUL-terminated leaf names remain live.
        let result = unsafe {
            libc::renameatx_np(
                self.file.as_raw_fd(),
                source.as_ptr(),
                target.file.as_raw_fd(),
                destination.as_ptr(),
                libc::RENAME_EXCL,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn open_directory(path: &Path) -> io::Result<File> {
    let mut components = path.components();
    if components.next() != Some(Component::RootDir) {
        return Err(io::Error::other(
            "Import directories require absolute paths",
        ));
    }
    let mut directory = OpenOptions::new()
        .read(true)
        .custom_flags(DIRECTORY_FLAGS)
        .open("/")?;
    for component in components {
        let Component::Normal(name) = component else {
            return Err(io::Error::other("Import path has an ambiguous component"));
        };
        let name = CString::new(name.as_bytes())?;
        directory = open_relative(&directory, &name, DIRECTORY_FLAGS)?;
    }
    Ok(directory)
}

fn expand_system_alias(path: &Path) -> io::Result<PathBuf> {
    // The system volume provides these fixed aliases. User-controlled links are
    // rejected by the descriptor walk and can never become a publication target.
    for alias in ["/tmp", "/var", "/etc"] {
        if let Ok(suffix) = path.strip_prefix(alias) {
            let physical = Path::new("/private").join(alias.trim_start_matches('/'));
            if Path::new("/").join(fs::read_link(alias)?) != physical {
                return Err(io::Error::other("Unexpected macOS system directory alias"));
            }
            return Ok(physical.join(suffix));
        }
    }
    Ok(path.to_path_buf())
}

fn open_relative(directory: &File, name: &CStr, flags: libc::c_int) -> io::Result<File> {
    // SAFETY: The directory descriptor and the terminated name are valid for the call.
    let descriptor = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new owned descriptor.
    Ok(unsafe { File::from_raw_fd(descriptor) })
}

fn require_local_apfs(file: &File) -> io::Result<()> {
    let mut info = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: The descriptor and writable statfs storage are valid throughout the call.
    if unsafe { libc::fstatfs(file.as_raw_fd(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: A successful fstatfs initialized the output.
    let info = unsafe { info.assume_init() };
    // SAFETY: fstatfs provides a NUL-terminated filesystem type name.
    let filesystem = unsafe { CStr::from_ptr(info.f_fstypename.as_ptr()) };
    if info.f_flags & libc::MNT_LOCAL as u32 == 0 || filesystem.to_bytes() != b"apfs" {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Import publication requires a local APFS volume on macOS",
        ));
    }
    Ok(())
}
