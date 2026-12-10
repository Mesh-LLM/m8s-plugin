use super::*;
use std::{fs, io::Write, process::Command, slice};
use windows_sys::Win32::{
    Foundation::{ERROR_PRIVILEGE_NOT_HELD, GENERIC_WRITE, INVALID_HANDLE_VALUE},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        },
        CreateWellKnownSid, SECURITY_ATTRIBUTES, WinWorldSid,
    },
    Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL},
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

fn fixture_file(path: &Path, dacl: &str) {
    let owner = owner_sddl();
    let sddl: Vec<_> = format!("O:{owner}{}", dacl.replace("{owner}", &owner))
        .encode_utf16()
        .chain([0])
        .collect();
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
    let descriptor = LocalAllocation(descriptor);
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
    assert_eq!(
        read_private_file(path, 1024).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn protected_owner_only_file_is_read_with_a_strict_limit() {
    let temporary = tempfile::tempdir().unwrap();
    let directory = temporary.path().canonicalize().unwrap();
    let path = directory.join("launch-plan.json");
    fixture_file(&path, "D:P(A;;FA;;;{owner})");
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
    for (name, dacl) in [
        ("everyone.json", "D:P(A;;FA;;;{owner})(A;;FR;;;WD)"),
        ("system.json", "D:P(A;;FA;;;{owner})(A;;FA;;;SY)"),
        ("unprotected.json", "D:(A;;FA;;;{owner})"),
        ("null.json", "D:NO_ACCESS_CONTROL"),
    ] {
        let path = directory.join(name);
        fixture_file(&path, dacl);
        assert_refused(&path);
    }
}

#[test]
fn link_and_reparse_paths_are_refused() {
    let temporary = tempfile::tempdir().unwrap();
    let directory = temporary.path().canonicalize().unwrap();
    let target = directory.join("real");
    fs::create_dir(&target).unwrap();
    let path = target.join("launch-plan.json");
    fixture_file(&path, "D:P(A;;FA;;;{owner})");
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
