//! Read owner-private files on a local Windows drive through a single handle.

use std::{
    ffi::c_void,
    fs::{File, OpenOptions},
    io::{self, Read},
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Path, Prefix},
    ptr::{null, null_mut},
};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
        },
    },
    Win32::{
        Foundation::{
            ERROR_NO_TOKEN, ERROR_SUCCESS, GENERIC_READ, HANDLE, LocalFree, OBJ_CASE_INSENSITIVE,
            OBJ_DONT_REPARSE, UNICODE_STRING,
        },
        Security::{
            ACCESS_ALLOWED_ACE, ACE_HEADER,
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            CopySid, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetSecurityDescriptorControl,
            GetTokenInformation, IsValidAcl, IsValidSid, OWNER_SECURITY_INFORMATION, PSID,
            SE_DACL_PRESENT, SE_DACL_PROTECTED, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_TYPE_DISK, GetDriveTypeW,
            GetFileInformationByHandle, GetFileType, GetVolumeInformationByHandleW, READ_CONTROL,
            SYNCHRONIZE,
        },
        System::{
            IO::IO_STATUS_BLOCK,
            SystemServices::{ACCESS_ALLOWED_ACE_TYPE, FILE_PERSISTENT_ACLS},
            Threading::{GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken},
            WindowsProgramming::DRIVE_FIXED,
        },
    },
};

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "private file refused")
}

fn oversized() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "private file exceeds size limit",
    )
}

/// Read an absolute file path on a local fixed Windows drive.
///
/// The drive root is the trusted starting point. All components below it must
/// resolve without reparsing. A file must have exactly one hard link, be owned
/// by the process user, and have a protected DACL granting access only to that
/// SID. The same file handle remains open throughout validation and reading,
/// with write and delete sharing disabled. Same-user and elevated access are
/// outside this discretionary security boundary.
///
/// # Errors
///
/// Refuses impersonated callers, unsupported paths, ambiguous file identity
/// or permissions, failed reads, and files larger than `max_bytes`.
pub fn read_private_file(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    let user = ProcessUser::get()?;
    let file = open_without_reparse(path)?;
    let read_limit = max_bytes.checked_add(1).ok_or_else(oversized)?;
    let length = validate_file(&file, &user)?;
    if length > max_bytes {
        return Err(oversized());
    }
    let mut bytes = Vec::new();
    (&file)
        .take(read_limit)
        .read_to_end(&mut bytes)
        .map_err(|_| denied())?;
    if bytes.len() as u64 > max_bytes {
        return Err(oversized());
    }
    if bytes.len() as u64 != length || validate_file(&file, &user)? != length {
        return Err(denied());
    }
    Ok(bytes)
}

fn drive_and_name(path: &Path) -> io::Result<(String, Vec<u16>)> {
    if matches!(path.as_os_str().encode_wide().last(), Some(47 | 92)) {
        return Err(denied());
    }
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(denied());
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return Err(denied());
    };
    if components.next() != Some(Component::RootDir) {
        return Err(denied());
    }

    let mut name = Vec::new();
    for component in components {
        let Component::Normal(part) = component else {
            return Err(denied());
        };
        if !name.is_empty() {
            name.push(b'\\'.into());
        }
        let start = name.len();
        name.extend(part.encode_wide());
        let part = &name[start..];
        if part.is_empty()
            || part
                .iter()
                .any(|&ch| ch <= 31 || (*b":/\\*?\"<>|").map(u16::from).contains(&ch))
            || matches!(part.last(), Some(32 | 46))
        {
            return Err(denied());
        }
    }
    if name.is_empty() {
        return Err(denied());
    }
    Ok((format!("{}:\\", char::from(drive)), name))
}

fn open_without_reparse(path: &Path) -> io::Result<File> {
    let (drive, mut name) = drive_and_name(path)?;
    let drive_wide: Vec<_> = drive.encode_utf16().chain([0]).collect();
    // SAFETY: drive_wide is a terminated drive root.
    if unsafe { GetDriveTypeW(drive_wide.as_ptr()) } != DRIVE_FIXED {
        return Err(denied());
    }
    let root = OpenOptions::new()
        .access_mode(FILE_TRAVERSE | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(drive)
        .map_err(|_| denied())?;

    let length = u16::try_from(size_of_val(name.as_slice())).map_err(|_| denied())?;
    let object_name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: root.as_raw_handle(),
        ObjectName: &object_name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        ..OBJECT_ATTRIBUTES::default()
    };
    let mut handle: HANDLE = null_mut();
    let mut status_block = IO_STATUS_BLOCK::default();
    // SAFETY: all input storage and the root handle remain valid during this
    // synchronous call. Both outputs point to writable storage. The relative
    // object open rejects reparses during kernel path resolution.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            GENERIC_READ | READ_CONTROL | SYNCHRONIZE,
            &attributes,
            &mut status_block,
            null(),
            0,
            FILE_SHARE_READ,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        )
    };
    if status < 0 || handle.is_null() {
        return Err(denied());
    }
    // SAFETY: successful NtCreateFile gives the caller ownership of the handle.
    let file = unsafe { File::from_raw_handle(handle) };
    let mut flags = 0;
    // SAFETY: the file handle is live and flags is writable. All other
    // outputs are optional and omitted.
    if unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    } == 0
        || flags & FILE_PERSISTENT_ACLS == 0
    {
        return Err(denied());
    }
    Ok(file)
}

struct ProcessUser([u32; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()]);

impl ProcessUser {
    fn get() -> io::Result<Self> {
        let mut raw: HANDLE = null_mut();
        // SAFETY: the current-thread pseudo-handle and the writable token output
        // are valid. An existing thread token makes the process identity ambiguous.
        if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut raw) } != 0 {
            // SAFETY: ownership of the thread token transferred on success.
            drop(unsafe { OwnedHandle::from_raw_handle(raw) });
            return Err(denied());
        }
        if io::Error::last_os_error().raw_os_error() != Some(ERROR_NO_TOKEN as i32) {
            return Err(denied());
        }
        // SAFETY: the current-process pseudo-handle and writable output are valid.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
            return Err(denied());
        }
        // SAFETY: ownership of the process token transferred on success.
        let token = unsafe { OwnedHandle::from_raw_handle(raw) };
        const TOKEN_SIZE: usize = size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize;
        let mut data = [0usize; TOKEN_SIZE.div_ceil(size_of::<usize>())];
        let mut used = 0;
        // SAFETY: data is aligned for TOKEN_USER and has sufficient capacity
        // for that structure and a maximum-size SID. used is a writable output.
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                data.as_mut_ptr().cast(),
                size_of_val(&data) as u32,
                &mut used,
            )
        } == 0
        {
            return Err(denied());
        }
        let mut user = Self([0; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()]);
        // SAFETY: GetTokenInformation supplied a TOKEN_USER with its SID in
        // data. CopySid writes an independent SID to the full-sized buffer.
        if unsafe {
            let sid = (*data.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            sid.is_null() || CopySid(SECURITY_MAX_SID_SIZE, user.0.as_mut_ptr().cast(), sid) == 0
        } {
            return Err(denied());
        }
        Ok(user)
    }

    fn ptr(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }
}

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // SAFETY: only an allocation returned by a successful Windows API
        // call is passed to this wrapper, and it is freed once.
        unsafe { LocalFree(self.0) };
    }
}

fn validate_file(file: &File, user: &ProcessUser) -> io::Result<u64> {
    let handle = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is borrowed from a live File and info is writable.
    if unsafe {
        GetFileType(handle) != FILE_TYPE_DISK || GetFileInformationByHandle(handle, &mut info) == 0
    } || info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        || info.nNumberOfLinks != 1
    {
        return Err(denied());
    }

    let (mut owner, mut dacl, mut descriptor) = (null_mut(), null_mut(), null_mut());
    // SAFETY: the handle is live, and all requested outputs have writable
    // storage. The allocated descriptor owns the returned owner and DACL.
    if unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    } != ERROR_SUCCESS
        || descriptor.is_null()
    {
        return Err(denied());
    }
    let descriptor = LocalAllocation(descriptor);
    let mut control = 0;
    let mut revision = 0;
    // SAFETY: all pointers returned by GetSecurityInfo remain valid for the
    // descriptor's lifetime. Null owner and DACL pointers are refused.
    if unsafe {
        owner.is_null()
            || IsValidSid(owner) == 0
            || EqualSid(user.ptr(), owner) == 0
            || GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) == 0
            || dacl.is_null()
            || IsValidAcl(dacl) == 0
            || (*dacl).AceCount != 1
    } || control & (SE_DACL_PRESENT | SE_DACL_PROTECTED) != (SE_DACL_PRESENT | SE_DACL_PROTECTED)
    {
        return Err(denied());
    }

    let mut ace = null_mut();
    // SAFETY: the DACL was validated and has one ACE. ace is writable.
    if unsafe { GetAce(dacl, 0, &mut ace) } == 0 || ace.is_null() {
        return Err(denied());
    }
    const SID_OFFSET: usize = std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
    const SID_HEADER_LENGTH: usize = 8;
    // SAFETY: GetAce returned a complete header in the live validated DACL.
    let header = unsafe { &*ace.cast::<ACE_HEADER>() };
    // Refuse inherited, callback and object ACEs. Check the variable SID size
    // against the allocated ACE before handing it to the OS.
    if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE
        || header.AceFlags != 0
        || usize::from(header.AceSize) < SID_OFFSET + SID_HEADER_LENGTH
    {
        return Err(denied());
    }
    // SAFETY: the validated ACE contains at least the fixed SID header.
    let sid = unsafe { ace.cast::<u8>().add(SID_OFFSET) };
    // SAFETY: byte 1 is the sub-authority count in a SID header.
    let sub_authorities = usize::from(unsafe { *sid.add(1) });
    if SID_OFFSET + SID_HEADER_LENGTH + 4 * sub_authorities != usize::from(header.AceSize) {
        return Err(denied());
    }
    // SAFETY: all SID bytes indicated by the SID header are inside the ACE.
    if unsafe { IsValidSid(sid.cast()) == 0 || EqualSid(user.ptr(), sid.cast()) == 0 } {
        return Err(denied());
    }
    Ok(u64::from(info.nFileSizeHigh) << 32 | u64::from(info.nFileSizeLow))
}

#[cfg(test)]
mod tests;
