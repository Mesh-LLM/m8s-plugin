//! One bounded Windows control exchange between processes owned by the same user.
//!
//! The listener keeps an exclusive local pipe with a single owner ACE. The
//! client checks the security descriptor on the connected handle before sending
//! a request. The listener verifies the client SID before invoking the handler.
//! The same user and Windows principals that can act as that user are trusted.
mod security;
#[cfg(test)]
mod tests;
mod transfer;

use crate::{MAX_FRAME, Request, encode_request, read_frame, wire::remaining};
use security::UserSid;
use std::{
    io::{self, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use transfer::{Operation, PipeIo, peer_closed, run_io};
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_BUSY, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_READ_DATA,
        FILE_WRITE_DATA, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, READ_CONTROL, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT, SYNCHRONIZE,
    },
    System::Pipes::{CreateNamedPipeW, DisconnectNamedPipe, PIPE_REJECT_REMOTE_CLIENTS},
};

fn mapped(label: &'static str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), label)
}

fn pipe_path(name: &str) -> io::Result<Vec<u16>> {
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid control pipe name",
        ));
    }
    Ok(format!("\\\\.\\pipe\\m8s-{name}")
        .encode_utf16()
        .chain([0])
        .collect())
}

fn open(path: &[u16], deadline: Instant) -> io::Result<OwnedHandle> {
    loop {
        remaining(deadline)?;
        // SAFETY: path is a local, NUL-terminated pipe path from pipe_path.
        // Limit the server to identifying the client. Do not let a server
        // execute with the client's token before its descriptor is verified.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                FILE_READ_DATA | FILE_WRITE_DATA | READ_CONTROL | SYNCHRONIZE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            // SAFETY: CreateFileW returned a new owned handle.
            return Ok(unsafe { OwnedHandle::from_raw_handle(handle) });
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_PIPE_BUSY as i32) {
            return Err(mapped("control pipe unavailable", error));
        }
        // Waiting for a busy listener precedes all writes, so no request is replayed.
        thread::sleep(remaining(deadline)?.min(Duration::from_millis(5)));
    }
}

/// Send one request to the same user's protected local pipe. Any reply error
/// after a write leaves the outcome uncertain.
pub fn exchange(name: &str, request: &Request, deadline: Instant) -> io::Result<Vec<u8>> {
    let path = pipe_path(name)?;
    let bytes = encode_request(request, deadline)?;
    let owner = UserSid::current()?;
    let pipe = open(&path, deadline)?;
    owner.verify_server(&pipe)?;
    let mut io = PipeIo {
        pipe: &pipe,
        deadline,
    };
    io.write_all(&bytes)
        .map_err(|error| mapped("control pipe write refused", error))?;
    read_frame(&mut io).map_err(|error| mapped("control pipe reply refused", error))
}

/// An exclusive single-instance pipe bound to the calling process's user SID.
pub struct Listener {
    owner: UserSid,
    pipe: Option<OwnedHandle>,
}

impl Listener {
    /// Bind a short, local name scoped to the m8s namespace.
    pub fn bind(name: &str) -> io::Result<Self> {
        let path = pipe_path(name)?;
        let owner = UserSid::current()?;
        let pipe = owner.with_security(|attributes| {
            // SAFETY: path and attributes remain valid for this synchronous
            // creation. TYPE_BYTE, READMODE_BYTE and WAIT are zero-valued defaults.
            let handle = unsafe {
                CreateNamedPipeW(
                    path.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                    PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    MAX_FRAME as u32,
                    MAX_FRAME as u32,
                    0,
                    attributes,
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(mapped(
                    "control pipe bind refused",
                    io::Error::last_os_error(),
                ));
            }
            // SAFETY: CreateNamedPipeW returned a new owned handle.
            Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
        })?;
        Ok(Self {
            owner,
            pipe: Some(pipe),
        })
    }

    /// Serve one connection with a shared accept/read/write deadline.
    ///
    /// The handler runs under the process identity after the client's identity
    /// is verified. It owns its execution budget and must return one bounded
    /// newline-terminated frame. A reply failure does not undo handler effects.
    pub fn serve_once(
        &mut self,
        deadline: Instant,
        respond: impl FnOnce(&[u8]) -> io::Result<Vec<u8>>,
    ) -> io::Result<()> {
        let pipe = self.pipe.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "control pipe listener closed")
        })?;
        let result = serve(&pipe, &self.owner, deadline, respond);
        // SAFETY: live server end of the pipe. All overlapped operations have drained.
        if unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) } == 0 {
            let error = io::Error::last_os_error();
            if !peer_closed(&error) {
                return result.and(Err(mapped("control pipe disconnect refused", error)));
            }
        }
        self.pipe = Some(pipe);
        result
    }
}

fn serve(
    pipe: &OwnedHandle,
    owner: &UserSid,
    deadline: Instant,
    respond: impl FnOnce(&[u8]) -> io::Result<Vec<u8>>,
) -> io::Result<()> {
    run_io(pipe, deadline, Operation::Connect)
        .map_err(|error| mapped("control pipe accept refused", error))?;
    let mut io = PipeIo { pipe, deadline };
    let request =
        read_frame(&mut io).map_err(|error| mapped("control pipe request refused", error))?;
    owner.verify_client(pipe)?;
    remaining(deadline)?;
    let response = respond(&request)?;
    if response.len() > MAX_FRAME
        || !matches!(response.split_last(), Some((b'\n', payload)) if !payload.contains(&b'\n'))
    {
        return Err(crate::wire::invalid());
    }
    io.write_all(&response)
        .map_err(|error| mapped("control pipe reply write refused", error))?;

    // DisconnectNamedPipe discards unread data. Give the client until the
    // shared deadline to receive the reply and close. FlushFileBuffers would
    // wait indefinitely for a client that never reads.
    match run_io(pipe, deadline, Operation::Read(&mut [0u8; 1])) {
        Err(error) if peer_closed(&error) => Ok(()),
        Err(error) => Err(mapped("control pipe close refused", error)),
        Ok(_) => Err(crate::wire::invalid()),
    }
}
