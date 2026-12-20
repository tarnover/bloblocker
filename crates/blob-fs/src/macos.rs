//! Ordered, durable replacement of local backend files on macOS.
use std::{fs::File, io, os::fd::AsRawFd, path::Path};
use tempfile::NamedTempFile;

#[allow(unsafe_code)]
fn barrier(file: &File) -> io::Result<()> {
    // SAFETY: the borrowed file keeps the descriptor open. F_BARRIERFSYNC
    // ignores its last argument and takes no pointer.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC, 0) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Keep the per-key lock held through this call. Darwin's fcntl(2) orders
/// the file contents before the rename with F_BARRIERFSYNC. Only the final
/// F_FULLFSYNC makes both durable, draining prior writes on the same device.
pub fn persist_synced(temp: NamedTempFile, path: &Path) -> io::Result<()> {
    persist_with(temp, path, barrier, |dir| {
        rustix::fs::fcntl_fullfsync(dir)?;
        Ok(())
    })
}

fn persist_with(
    temp: NamedTempFile,
    path: &Path,
    order: impl FnOnce(&File) -> io::Result<()>,
    flush: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if temp.path().parent() != Some(parent) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let dir = File::open(parent)?;
    match order(temp.as_file()) {
        Ok(()) => {
            temp.persist(path)?;
            // Never fall back to a plain fsync after a successful barrier.
            flush(&dir)
        }
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::EINVAL | libc::ENOTSUP | libc::EOPNOTSUPP | libc::ENOTTY)
            ) =>
        {
            // Unsupported device or filesystem. Preserve the original protocol.
            temp.as_file().sync_all()?;
            temp.persist(path)?;
            dir.sync_all()
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    fn staged(dir: &Path) -> NamedTempFile {
        let mut temp = NamedTempFile::new_in(dir).unwrap();
        temp.write_all(b"new").unwrap();
        temp
    }

    #[test]
    fn replacement_requires_the_same_directory() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let path = dir.path().join("root");
        fs::write(&path, b"old").unwrap();
        let err = persist_synced(staged(other.path()), &path).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        persist_synced(staged(dir.path()), &path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn unsupported_barrier_uses_original_syncs_but_io_errors_abort() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("root");
        fs::write(&path, b"old").unwrap();
        let replace = |code| {
            persist_with(
                staged(dir.path()),
                &path,
                |_| Err(io::Error::from_raw_os_error(code)),
                |_| panic!("unexpected barrier path"),
            )
        };
        assert_eq!(
            replace(libc::EIO).unwrap_err().raw_os_error(),
            Some(libc::EIO)
        );
        assert_eq!(fs::read(&path).unwrap(), b"old");
        replace(libc::ENOTSUP).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn rename_between_barrier_and_flush_does_not_mask_flush_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("root");
        fs::write(&path, b"old").unwrap();
        let err = persist_with(
            staged(dir.path()),
            &path,
            |_| {
                assert_eq!(fs::read(&path).unwrap(), b"old");
                Ok(())
            },
            |parent| {
                assert!(parent.metadata().unwrap().is_dir());
                assert_eq!(fs::read(&path).unwrap(), b"new");
                Err(io::Error::from_raw_os_error(libc::EIO))
            },
        )
        .unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::EIO));
    }
}
