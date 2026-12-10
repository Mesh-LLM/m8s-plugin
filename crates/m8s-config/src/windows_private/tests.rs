use super::*;
use std::{fs, io::Write, process::Command, slice};
use windows_sys::Win32::{
    Foundation::{ERROR_PRIVILEGE_NOT_HELD, GENERIC_WRITE, INVALID_HANDLE_VALUE},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SetSecurityInfo,
        },
        CreateWellKnownSid, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION,
        SECURITY_ATTRIBUTES, UNPROTECTED_DACL_SECURITY_INFORMATION, WinWorldSid,
    },
    Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, WRITE_DAC},
};

const CONTENT: &[u8] = b"synthetic private plan";

fn owner_sddl() -> String {
    let user = ProcessUser::get().unwrap();
    let mut sid_string = null_mut();
    // SAFETY: user contains a validated SID and sid_string is writable.
    assert_ne!(
        unsafe { ConvertSidToStringSidW(user.ptr(), &mut sid_string) },
        0
    );
    let allocation = LocalAllocation(sid_string.cast());
    // SAFETY: the Windows call returns a terminated UTF-16 allocation.
    let units = unsafe { (0..).find(|&n| *sid_string.add(n) == 0).unwrap() };
    // SAFETY: the terminator scan establishes the length of this allocation.
    let value = String::from_utf16(unsafe { slice::from_raw_parts(sid_string, units) }).unwrap();
    drop(allocation);
    value
}

fn security_descriptor(sddl: &str) -> LocalAllocation {
    let sddl: Vec<_> = sddl.encode_utf16().chain([0]).collect();
    let mut descriptor = null_mut();
    // SAFETY: the SDDL is terminated, and descriptor is a writable output.
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                null_mut(),
            )
        },
        0
    );
    LocalAllocation(descriptor)
}

fn fixture_file(path: &Path) {
    let owner = owner_sddl();
    let descriptor = security_descriptor(&format!("O:{owner}D:P(A;;FA;;;{owner})"));
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the path is terminated and the descriptor and attributes
    // remain live until this synchronous file creation returns.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_WRITE,
            0,
            &attributes,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    assert_ne!(
        handle,
        INVALID_HANDLE_VALUE,
        "{}",
        io::Error::last_os_error()
    );
    // SAFETY: successful CreateFileW transferred ownership of its handle.
    let mut file = unsafe { File::from_raw_handle(handle) };
    file.write_all(CONTENT).unwrap();
    file.sync_all().unwrap();
}

fn assert_refused(path: &Path) {
    let verdict = read_private_file(path, 1024);
    assert!(
        matches!(verdict, Err(ref error) if error.kind() == io::ErrorKind::PermissionDenied),
        "accepted or returned an unexpected error for synthetic fixture {}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("dir")
    );
}

#[test]
fn protected_owner_only_file_is_read_with_a_strict_limit() {
    let temporary = tempfile::tempdir().unwrap();
    let directory = temporary.path().canonicalize().unwrap();
    let path = directory.join("launch-plan.json");
    fixture_file(&path);
    assert_eq!(
        read_private_file(&path, CONTENT.len() as u64).unwrap(),
        CONTENT
    );
    assert_eq!(
        read_private_file(&path, (CONTENT.len() - 1) as u64)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_refused(&directory);

    let file = open_without_reparse(&path).unwrap();
    let mut unrelated = ProcessUser([0; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()]);
    let mut bytes = size_of_val(&unrelated.0) as u32;
    // SAFETY: unrelated has enough room for a well-known SID, and bytes is
    // initialized to its exact buffer capacity.
    assert_ne!(
        unsafe {
            CreateWellKnownSid(
                WinWorldSid,
                null_mut(),
                unrelated.0.as_mut_ptr().cast(),
                &mut bytes,
            )
        },
        0
    );
    assert!(validate_file(&file, &unrelated).is_err());
    assert!(OpenOptions::new().write(true).open(&path).is_err());
    let renamed = directory.join("renamed.json");
    assert!(fs::rename(&path, &renamed).is_err());
    drop(file);
    fs::rename(&path, &renamed).unwrap();
    assert_eq!(read_private_file(&renamed, 1024).unwrap(), CONTENT);
}

#[test]
fn broad_or_unprotected_dacls_are_refused() {
    let temporary = tempfile::tempdir().unwrap();
    let directory = temporary.path().canonicalize().unwrap();
    for (name, dacl, protected, count) in [
        (
            "everyone.json",
            Some("D:(A;;FA;;;{owner})(A;;FR;;;WD)"),
            true,
            Some(2),
        ),
        (
            "different-principal.json",
            Some("D:(A;;FA;;;WD)"),
            true,
            Some(1),
        ),
        (
            "system.json",
            Some("D:(A;;FA;;;{owner})(A;;FA;;;SY)"),
            true,
            Some(2),
        ),
        ("unprotected.json", Some("D:(A;;FA;;;{owner})"), false, None),
        ("null.json", None, true, None),
    ] {
        let path = directory.join(name);
        fixture_file(&path);
        replace_dacl(&path, dacl, protected, count, name);
        assert_refused(&path);
    }
}

fn replace_dacl(path: &Path, sddl: Option<&str>, protected: bool, count: Option<u16>, name: &str) {
    let requested = sddl.map(|sddl| security_descriptor(&sddl.replace("{owner}", &owner_sddl())));
    let (mut present, mut dacl, mut defaulted) = (0, null_mut(), 0);
    if let Some(requested) = &requested {
        // SAFETY: the descriptor is live and the output locations are writable.
        assert_ne!(
            unsafe {
                GetSecurityDescriptorDacl(requested.0, &mut present, &mut dacl, &mut defaulted)
            },
            0,
            "{name}"
        );
        assert_ne!(present, 0, "{name}");
        assert!(!dacl.is_null(), "{name}");
    }
    let null_dacl = dacl.is_null();
    let file = OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC)
        .open(path)
        .unwrap();
    let protection = if protected {
        PROTECTED_DACL_SECURITY_INFORMATION
    } else {
        UNPROTECTED_DACL_SECURITY_INFORMATION
    };
    // SAFETY: this test owns the file handle, and the requested descriptor
    // keeps its DACL alive. A null DACL is deliberately passed for one fixture.
    assert_eq!(
        unsafe {
            SetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | protection,
                null_mut(),
                null_mut(),
                dacl,
                null(),
            )
        },
        ERROR_SUCCESS,
        "{name}"
    );

    // Check what Windows stored, as creation and inheritance can normalize DACLs.
    let (mut stored, mut descriptor) = (null_mut(), null_mut());
    // SAFETY: all required inputs and output locations remain live.
    assert_eq!(
        unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut stored,
                null_mut(),
                &mut descriptor,
            )
        },
        ERROR_SUCCESS,
        "{name}"
    );
    let descriptor = LocalAllocation(descriptor);
    let (mut control, mut revision) = (0, 0);
    // SAFETY: the descriptor is live and the output locations are writable.
    assert_ne!(
        unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) },
        0,
        "{name}"
    );
    assert_eq!(stored.is_null(), null_dacl, "{name}");
    if !null_dacl {
        assert_eq!(control & SE_DACL_PROTECTED != 0, protected, "{name}");
    }
    if let Some(count) = count {
        assert!(!stored.is_null(), "{name}");
        // SAFETY: the returned ACL is owned by the live descriptor.
        assert_eq!(unsafe { (*stored).AceCount }, count, "{name}");
    }
}

#[test]
fn link_and_reparse_paths_are_refused() {
    let temporary = tempfile::tempdir().unwrap();
    let directory = temporary.path().canonicalize().unwrap();
    let target = directory.join("real");
    fs::create_dir(&target).unwrap();
    let path = target.join("launch-plan.json");
    fixture_file(&path);
    let hardlink = directory.join("alias.json");
    fs::hard_link(&path, &hardlink).unwrap();
    assert_refused(&path);
    assert_refused(&hardlink);
    fs::remove_file(&hardlink).unwrap();
    assert_eq!(read_private_file(&path, 1024).unwrap(), CONTENT);

    let junction = directory.join("junction");
    // Use lexical DOS paths for PowerShell's junction creation arguments.
    // The directory was created by this test and points only at its fixture.
    let junction_dos = junction.to_str().unwrap().trim_start_matches(r"\\?\");
    let target_dos = target.to_str().unwrap().trim_start_matches(r"\\?\");
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:M8S_TEST_JUNCTION -Target $env:M8S_TEST_TARGET | Out-Null",
        ])
        .env("M8S_TEST_JUNCTION", junction_dos)
        .env("M8S_TEST_TARGET", target_dos)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(junction.join("launch-plan.json").is_file());
    assert_refused(&junction);
    assert_refused(&junction.join("launch-plan.json"));
    fs::remove_dir(junction).unwrap();

    let symlink = directory.join("symlink.json");
    match std::os::windows::fs::symlink_file(&path, &symlink) {
        Ok(()) => assert_refused(&symlink),
        // Parent junction coverage above works without symlink privileges.
        Err(error) if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD as i32) => (),
        Err(error) => panic!("synthetic symlink creation failed: {error}"),
    }
}

#[test]
fn paths_must_identify_a_file_beneath_a_drive_root() {
    for path in [
        r"launch-plan.json",
        r"C:launch-plan.json",
        r"C:\",
        r"C:\folder\..\launch-plan.json",
        r"C:\launch-plan.json:stream",
        r"C:\launch-plan.json.",
        r"C:\launch-plan.json\",
        r"\\server\share\launch-plan.json",
        r"\\.\COM1",
        r"\\?\GLOBALROOT\Device\HarddiskVolume1\launch-plan.json",
    ] {
        assert!(drive_and_name(Path::new(path)).is_err(), "{path}");
    }
}
