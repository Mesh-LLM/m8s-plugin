use std::{
    ffi::c_void,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{self, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_NO_TOKEN, HANDLE, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, ACL_SIZE_INFORMATION,
        AclSizeInformation, AddAccessAllowedAce,
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        CopySid, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation,
        GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, IsValidSid,
        OWNER_SECURITY_INFORMATION, PSID, RevertToSelf, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES,
        SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE, SetSecurityDescriptorControl,
        SetSecurityDescriptorDacl, SetSecurityDescriptorOwner, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::FILE_ALL_ACCESS,
    System::{
        Pipes::ImpersonateNamedPipeClient,
        Threading::{GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken},
    },
};

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "control pipe identity refused",
    )
}

pub(super) struct UserSid([u32; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()]);

impl UserSid {
    pub(super) fn current() -> io::Result<Self> {
        require_process_identity()?;
        let mut token: HANDLE = null_mut();
        // SAFETY: the pseudo-handle is valid for this call; token is a writable out pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(denied());
        }
        // SAFETY: OpenProcessToken succeeded and transferred ownership.
        Self::read_token(&unsafe { OwnedHandle::from_raw_handle(token) })
    }

    fn read_token(token: &OwnedHandle) -> io::Result<Self> {
        // TokenUser contains a pointer to its trailing variable-length SID. Keep the
        // buffer alive and aligned through CopySid, then retain the independent copy.
        const TOKEN_SIZE: usize = size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize;
        let mut data = [0usize; TOKEN_SIZE.div_ceil(size_of::<usize>())];
        let mut used = 0;
        let mut result = Self([0; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()]);
        // SAFETY: data and used are writable and data is aligned for TOKEN_USER.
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
        // SAFETY: successful GetTokenInformation initialized TOKEN_USER and its SID
        // in data. CopySid is given independent writable storage of the advertised size.
        let sid = unsafe { (*data.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        if sid.is_null()
            || unsafe { CopySid(SECURITY_MAX_SID_SIZE, result.0.as_mut_ptr().cast(), sid) } == 0
        {
            return Err(denied());
        }
        Ok(result)
    }

    fn ptr(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }

    fn matches(&self, sid: PSID) -> bool {
        // SAFETY: callers obtain sid from the OS-owned security descriptor or UserSid.
        !sid.is_null() && unsafe { IsValidSid(sid) != 0 && EqualSid(self.ptr(), sid) != 0 }
    }

    pub(super) fn with_security<T>(
        &self,
        create: impl FnOnce(&SECURITY_ATTRIBUTES) -> io::Result<T>,
    ) -> io::Result<T> {
        // Two DWORDs before the variable-length SID hold the ACE header and mask.
        #[repr(C)]
        struct OwnerAcl {
            header: ACL,
            ace: [u32; 2 + SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()],
        }
        let mut acl = OwnerAcl {
            header: ACL::default(),
            ace: [0; 2 + SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()],
        };
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let descriptor_ptr = ptr::from_mut(&mut descriptor).cast();
        let acl_ptr = ptr::from_mut(&mut acl).cast::<ACL>();
        // SAFETY: descriptor and ACL point to aligned, initialized allocations.
        // They and the user SID remain live for the synchronous create call.
        if unsafe {
            InitializeAcl(acl_ptr, size_of::<OwnerAcl>() as u32, ACL_REVISION) == 0
                || AddAccessAllowedAce(acl_ptr, ACL_REVISION, FILE_ALL_ACCESS, self.ptr()) == 0
                || InitializeSecurityDescriptor(descriptor_ptr, 1) == 0
                || SetSecurityDescriptorOwner(descriptor_ptr, self.ptr(), 0) == 0
                || SetSecurityDescriptorDacl(descriptor_ptr, 1, acl_ptr, 0) == 0
                || SetSecurityDescriptorControl(
                    descriptor_ptr,
                    SE_DACL_PROTECTED,
                    SE_DACL_PROTECTED,
                ) == 0
        } {
            return Err(denied());
        }
        create(&SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor_ptr,
            bInheritHandle: 0,
        })
    }

    pub(super) fn verify_server(&self, pipe: &OwnedHandle) -> io::Result<()> {
        struct Descriptor(*mut c_void);
        impl Drop for Descriptor {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: GetSecurityInfo allocated this descriptor with LocalAlloc.
                    unsafe { LocalFree(self.0) };
                }
            }
        }
        let mut descriptor = Descriptor(null_mut());
        let mut owner = null_mut();
        let mut acl = null_mut();
        // SAFETY: live pipe and writable outputs. The owner and DACL pointers
        // are borrowed from descriptor and checked before it is freed.
        let status = unsafe {
            GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut descriptor.0,
            )
        };
        if status != 0 || acl.is_null() || !self.matches(owner) {
            return Err(denied());
        }
        let mut acl_size = ACL_SIZE_INFORMATION::default();
        let mut ace: *mut c_void = null_mut();
        // SAFETY: acl came from the live security descriptor. GetAce returns a
        // borrowed pointer into that ACL. Validate its type and size before use.
        unsafe {
            if GetAclInformation(
                acl,
                ptr::from_mut(&mut acl_size).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            ) == 0
                || acl_size.AceCount != 1
                || GetAce(acl, 0, &mut ace) == 0
                || ace.is_null()
            {
                return Err(denied());
            }
            let header = &*ace.cast::<ACE_HEADER>();
            // ACCESS_ALLOWED_ACE_TYPE is zero. Eight bytes are required for
            // the SID header in addition to the ACE header and access mask.
            if header.AceType != 0 || header.AceFlags != 0 || header.AceSize < 16 {
                return Err(denied());
            }
            let sid = ptr::addr_of!((*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast::<u8>();
            let sid_size = 8 + 4 * usize::from(*sid.add(1));
            if sid_size + 8 != usize::from(header.AceSize) || !self.matches(sid.cast_mut().cast()) {
                return Err(denied());
            }
        }
        Ok(())
    }

    pub(super) fn verify_client(&self, pipe: &OwnedHandle) -> io::Result<()> {
        require_process_identity()?;
        // SAFETY: live connected server handle whose client has completed a
        // write. The immediately created guard reverts this synchronous thread.
        if unsafe { ImpersonateNamedPipeClient(pipe.as_raw_handle()) } == 0 {
            return Err(denied());
        }
        struct Revert;
        impl Drop for Revert {
            fn drop(&mut self) {
                // SAFETY: this guard is created and dropped on the impersonating
                // thread. Continuing after a failed revert would retain that identity.
                if unsafe { RevertToSelf() } == 0 {
                    std::process::abort();
                }
            }
        }
        let _revert = Revert;
        let peer = thread_token()?.ok_or_else(denied)?;
        if !self.matches(Self::read_token(&peer)?.ptr()) {
            return Err(denied());
        }
        Ok(())
    }
}

fn thread_token() -> io::Result<Option<OwnedHandle>> {
    let mut token: HANDLE = null_mut();
    // SAFETY: GetCurrentThread is a valid pseudo-handle and token is writable.
    // OpenAsSelf lets an identification-level impersonation token be queried.
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) } != 0 {
        // SAFETY: OpenThreadToken succeeded and transferred ownership.
        return Ok(Some(unsafe { OwnedHandle::from_raw_handle(token) }));
    }
    if io::Error::last_os_error().raw_os_error() == Some(ERROR_NO_TOKEN as i32) {
        return Ok(None);
    }
    Err(denied())
}

fn require_process_identity() -> io::Result<()> {
    // RevertToSelf returns to the process token, so refuse to replace an
    // impersonation token held by our caller.
    if thread_token()?.is_some() {
        return Err(denied());
    }
    Ok(())
}
