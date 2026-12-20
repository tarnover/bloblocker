//! Confined file output for agent-selected paths. Existing files are never replaced.
use std::{
    fs::File,
    io,
    path::{Component, Path},
};

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub use windows::{private_dir, private_file};

/// Windows flushes file contents before same-volume publication. Directory
/// handles cannot be flushed by an unprivileged user. See spec/ACCEPTANCE.md.
pub fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

pub fn is_link(m: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(unix)]
    {
        m.file_type().is_symlink()
    }
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "Unsafe file path")
}

pub fn validate_output(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() {
        return Err(denied());
    }
    for part in path.components() {
        let Component::Normal(name) = part else {
            return Err(denied());
        };
        if name.to_string_lossy().starts_with('.') {
            return Err(denied());
        }
    }
    Ok(())
}

#[cfg(unix)]
pub fn current_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[cfg(unix)]
pub fn private_dir(path: &Path) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags};
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let dir = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    rustix::fs::fchmod(&dir, Mode::from_raw_mode(0o700))?;
    Ok(())
}

#[cfg(unix)]
pub fn private_file(path: &Path) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags};
    let file = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    if !File::from(file.try_clone()?).metadata()?.is_file() {
        return Err(denied());
    }
    rustix::fs::fchmod(&file, Mode::from_raw_mode(0o600))?;
    Ok(())
}

/// Restrict a socket freshly bound inside an owner-only directory.
/// Unlike regular files, socket paths cannot be opened for descriptor-based chmod.
#[cfg(unix)]
pub fn private_socket(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    if !std::fs::symlink_metadata(path)?.file_type().is_socket() {
        return Err(denied());
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

pub struct Root {
    #[cfg(unix)]
    dir: File,
    #[cfg(windows)]
    path: std::path::PathBuf,
    #[cfg(windows)]
    _pins: Vec<File>,
}
impl Root {
    #[cfg(unix)]
    pub fn open(path: &Path) -> io::Result<Self> {
        use rustix::fs::{Mode, OFlags};
        let dir = rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self {
            dir: File::from(dir),
        })
    }
    #[cfg(unix)]
    fn parent(&self, path: &Path, create: bool) -> io::Result<(File, std::ffi::OsString)> {
        use rustix::fs::{Mode, OFlags};
        let mut parts = path.components().peekable();
        let mut dir = self.dir.try_clone()?;
        while let Some(part) = parts.next() {
            let Component::Normal(name) = part else {
                return Err(denied());
            };
            if parts.peek().is_none() {
                return Ok((dir, name.to_owned()));
            }
            if create {
                match rustix::fs::mkdirat(&dir, name, Mode::from_raw_mode(0o700)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            dir = File::from(rustix::fs::openat(
                &dir,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?);
        }
        Err(denied())
    }
    #[cfg(unix)]
    pub fn read(&self, path: &Path) -> io::Result<File> {
        use rustix::fs::{Mode, OFlags};
        let (dir, name) = self.parent(path, false)?;
        let file = File::from(rustix::fs::openat(
            &dir,
            &name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )?);
        if !file.metadata()?.is_file() {
            return Err(denied());
        }
        Ok(file)
    }

    #[cfg(unix)]
    pub fn write_new(&self, path: &Path, bytes: &[u8], create_parents: bool) -> io::Result<()> {
        use rustix::fs::{AtFlags, Mode, OFlags};
        use std::io::Write;
        validate_output(path)?;
        let (dir, name) = self.parent(path, create_parents)?;
        let mut file = File::from(rustix::fs::openat(
            &dir,
            &name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?);
        let result = file.write_all(bytes).and_then(|_| file.sync_all());
        if result.is_err() {
            let _ = rustix::fs::unlinkat(&dir, &name, AtFlags::empty());
        }
        result
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn output_preserves_files_and_rejects_aliases() {
        let temp = tempfile::tempdir().unwrap();
        let root = Root::open(temp.path()).unwrap();
        root.write_new(Path::new("notes/a.txt"), b"original", true)
            .unwrap();
        assert!(
            root.write_new(Path::new("notes/a.txt"), b"replace", true)
                .is_err()
        );
        assert_eq!(
            std::fs::read(temp.path().join("notes/a.txt")).unwrap(),
            b"original"
        );
        for path in [
            "../out",
            "/tmp/out",
            ".envrc",
            ".GIT/hooks/x",
            "notes/.env",
            "",
        ] {
            assert!(
                root.write_new(Path::new(path), b"x", true).is_err(),
                "{path}"
            );
        }
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), temp.path().join("link")).unwrap();
        assert!(root.write_new(Path::new("link/out"), b"x", true).is_err());
        assert!(root.read(Path::new("link/out")).is_err());
        assert!(!outside.path().join("out").exists());
        // Substitute a symlink after validation; the eventual open must still reject it.
        validate_output(Path::new("later/file")).unwrap();
        std::os::unix::fs::symlink(outside.path(), temp.path().join("later")).unwrap();
        assert!(
            root.write_new(Path::new("later/file"), b"x", false)
                .is_err()
        );
    }
    #[test]
    fn bound_socket_permissions() {
        use std::os::unix::{fs::PermissionsExt, net::UnixListener};
        let temp = tempfile::tempdir().unwrap();
        private_dir(temp.path()).unwrap();
        let path = temp.path().join("daemon.sock");
        let _listener = UnixListener::bind(&path).unwrap();
        private_socket(&path).unwrap();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(private_socket(&link).is_err());
    }
    #[test]
    fn permissions_do_not_follow_leaf_symlinks() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(private_dir(&link).is_err());
        assert_eq!(
            target.metadata().unwrap().permissions().mode() & 0o777,
            0o755
        );
        let nested = temp.path().join("private/nested");
        private_dir(&nested).unwrap();
        for p in [&nested, &nested.parent().unwrap().to_path_buf()] {
            assert_eq!(p.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        }
    }
}
