//! Win32 calls are confined here. Handles stay borrowed for the duration of each call.
#![allow(unsafe_code)]
use super::{File, Path, denied, io};
use std::{
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::null_mut,
};
use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

struct Allocation(*mut std::ffi::c_void);
impl Drop for Allocation {
    fn drop(&mut self) {
        // SAFETY: owns one LocalAlloc result returned by the security APIs.
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn checked(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn with_sid<T>(f: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    // SAFETY: the token handle is owned on success. The aligned buffer holds
    // TOKEN_USER and its SID and stays alive through the callback.
    unsafe {
        let mut handle = null_mut();
        checked(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut handle,
        ))?;
        let token = OwnedHandle::from_raw_handle(handle);
        let mut buf = [0usize; 128];
        let mut len = 0;
        checked(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut len,
        ))?;
        f((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}
pub fn user_sid() -> io::Result<String> {
    with_sid(|sid| {
        // SAFETY: the system returns a null-terminated SID string on success.
        unsafe {
            let mut ptr = null_mut();
            checked(ConvertSidToStringSidW(sid, &mut ptr))?;
            let _text = Allocation(ptr.cast());
            let mut len = 0;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            String::from_utf16(std::slice::from_raw_parts(ptr, len)).map_err(|_| denied())
        }
    })
}

fn descriptor(dir: bool) -> io::Result<Allocation> {
    let sid = user_sid()?;
    let flags = if dir { "OICI" } else { "" };
    let text: Vec<_> = format!("O:{sid}D:P(A;{flags};FA;;;{sid})\0")
        .encode_utf16()
        .collect();
    let mut sd = Allocation(null_mut());
    // SAFETY: terminated UTF-16 input and writable output pointer.
    unsafe {
        checked(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut sd.0,
            null_mut(),
        ))?;
    }
    Ok(sd)
}
pub fn pipe(path: &Path, first: bool) -> io::Result<NamedPipeServer> {
    let sd = descriptor(false)?;
    let mut attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    // SAFETY: both attrs and its descriptor live through synchronous creation.
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(path, (&raw mut attrs).cast())
    }
}
pub fn verify_pipe(client: &NamedPipeClient) -> io::Result<()> {
    with_sid(|sid| {
        let mut owner = null_mut();
        let mut sd = Allocation(null_mut());
        // SAFETY: owner borrows the returned descriptor until EqualSid completes.
        unsafe {
            let err = GetSecurityInfo(
                client.as_raw_handle(),
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sd.0,
            );
            if err != 0 {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            if owner.is_null() || EqualSid(owner, sid) == 0 {
                return Err(denied());
            }
        }
        Ok(())
    })
}

/// Do not keep the invoking terminal or a parent process's capture pipes
/// alive in the detached daemon. Command creates its own redirected handles.
pub fn detach(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::{
        Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation},
        System::Threading::CREATE_NO_WINDOW,
    };
    for handle in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        // SAFETY: borrowed standard handles. Closed or absent handles cannot be inherited.
        unsafe {
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
        }
    }
    command.creation_flags(CREATE_NO_WINDOW);
}

fn ordinary(file: &File, dir: bool) -> io::Result<()> {
    let m = file.metadata()?;
    if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (if dir { !m.is_dir() } else { !m.is_file() })
    {
        return Err(denied());
    }
    Ok(())
}
fn protect(file: &File, dir: bool) -> io::Result<()> {
    ordinary(file, dir)?;
    let sd = descriptor(dir)?;
    // SAFETY: file has WRITE_DAC and the descriptor remains live for the call.
    unsafe {
        checked(SetKernelObjectSecurity(
            file.as_raw_handle(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            sd.0,
        ))
    }
}
pub fn private_file(path: &Path) -> io::Result<()> {
    let file = File::options()
        .access_mode(WRITE_DAC | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    protect(&file, false)
}
pub fn private_dir(path: &Path) -> io::Result<()> {
    let _pins = pin(path, true)?;
    let dir = File::options()
        .access_mode(WRITE_DAC | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    protect(&dir, true)
}

pub fn component(name: &std::ffi::OsStr) -> io::Result<()> {
    let s = name.to_str().ok_or_else(denied)?;
    let base = s
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if s.ends_with([' ', '.'])
        || s.contains([':', '/', '\\', '*', '?', '"', '<', '>', '|'])
        || s.chars().any(char::is_control)
        || matches!(
            base.as_str(),
            "AUX" | "NUL" | "CON" | "PRN" | "CONIN$" | "CONOUT$"
        )
        || ["COM", "LPT"].iter().any(|prefix| {
            base.strip_prefix(prefix).is_some_and(|n| {
                n.chars().count() == 1 && "0123456789\u{b9}\u{b2}\u{b3}".contains(n)
            })
        })
    {
        return Err(denied());
    }
    Ok(())
}

// Hold each directory without FILE_SHARE_DELETE so it cannot be swapped
// for a junction during the operation.
pub fn pin(path: &Path, create: bool) -> io::Result<Vec<File>> {
    let path = std::path::absolute(path)?;
    let mut pins = Vec::new();
    let mut p = std::path::PathBuf::new();
    for part in path.components() {
        use std::path::{Component, Prefix};
        match part {
            Component::Prefix(pre)
                if matches!(pre.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) => {}
            Component::RootDir => {}
            Component::Normal(n) => component(n)?,
            _ => return Err(denied()),
        }
        p.push(part);
        if !matches!(part, Component::Normal(_)) {
            continue;
        }
        if create
            && !p.try_exists()?
            && let Err(e) = std::fs::create_dir(&p)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        let d = File::options()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&p)?;
        ordinary(&d, true)?;
        pins.push(d);
    }
    if pins.is_empty() {
        return Err(denied());
    }
    Ok(pins)
}

impl super::Root {
    pub fn open(path: &Path) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        Ok(Self {
            _pins: pin(&path, false)?,
            path,
        })
    }
    fn target(&self, path: &Path, create: bool) -> io::Result<(Vec<File>, std::path::PathBuf)> {
        for part in path.components() {
            let std::path::Component::Normal(n) = part else {
                return Err(denied());
            };
            component(n)?;
        }
        let p = self.path.join(path);
        Ok((pin(p.parent().ok_or_else(denied)?, create)?, p))
    }
    pub fn read(&self, path: &Path) -> io::Result<File> {
        let (_pins, p) = self.target(path, false)?;
        let f = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(p)?;
        ordinary(&f, false)?;
        Ok(f)
    }
    pub fn write_new(&self, path: &Path, bytes: &[u8], create: bool) -> io::Result<()> {
        use std::io::Write;
        super::validate_output(path)?;
        let (_pins, p) = self.target(path, create)?;
        let mut f = File::options()
            .write(true)
            .create_new(true)
            .access_mode(FILE_GENERIC_WRITE | WRITE_DAC)
            .open(&p)?;
        let result = protect(&f, false)
            .and_then(|_| f.write_all(bytes))
            .and_then(|_| f.sync_all());
        if result.is_err() {
            let _ = std::fs::remove_file(p);
        }
        result
    }
}
