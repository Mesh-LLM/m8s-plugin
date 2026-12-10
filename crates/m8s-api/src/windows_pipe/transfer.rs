use crate::{MAX_FRAME, wire::remaining};
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{self, null, null_mut},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_NOT_CONNECTED, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{ReadFile, WriteFile},
    System::{
        IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED},
        Pipes::ConnectNamedPipe,
        Threading::CreateEventW,
    },
};

pub(super) enum Operation<'a> {
    Connect,
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

pub(super) fn run_io(
    pipe: &OwnedHandle,
    deadline: Instant,
    mut operation: Operation<'_>,
) -> io::Result<usize> {
    remaining(deadline)?;
    // SAFETY: no name or custom security attributes. Windows returns a fresh event.
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateEventW returned a new descriptor owned by this function.
    let event = unsafe { OwnedHandle::from_raw_handle(event) };
    let mut overlapped = OVERLAPPED {
        hEvent: event.as_raw_handle(),
        ..OVERLAPPED::default()
    };
    // Keep a raw pointer through completion. The kernel may write this storage
    // while we wait, so creating a shared Rust reference would assert too much.
    let overlapped = ptr::addr_of_mut!(overlapped);
    let handle = pipe.as_raw_handle();
    // SAFETY: pipe is a live overlapped handle. operation's buffers, overlapped
    // and its event remain borrowed until the pending operation finishes.
    let completed = unsafe {
        match &mut operation {
            Operation::Connect => ConnectNamedPipe(handle, overlapped),
            Operation::Read(buffer) => ReadFile(
                handle,
                buffer.as_mut_ptr(),
                buffer.len().min(MAX_FRAME) as u32,
                null_mut(),
                overlapped,
            ),
            Operation::Write(buffer) => WriteFile(
                handle,
                buffer.as_ptr(),
                buffer.len().min(MAX_FRAME) as u32,
                null_mut(),
                overlapped,
            ),
        }
    };
    let mut count = 0;
    if completed != 0 {
        // SAFETY: the operation completed immediately, so this reads its result only.
        if unsafe { GetOverlappedResult(handle, overlapped, &mut count, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
    } else {
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|e| e as u32) {
            Some(ERROR_PIPE_CONNECTED) if matches!(operation, Operation::Connect) => (),
            Some(ERROR_IO_PENDING) => {
                let result = remaining(deadline).and_then(|time| {
                    // INFINITE is reserved. Round up so submillisecond time stays finite.
                    let ms = time
                        .as_nanos()
                        .div_ceil(1_000_000)
                        .min(u128::from(u32::MAX - 1));
                    // SAFETY: the same live overlapped operation is still pending.
                    if unsafe {
                        GetOverlappedResultEx(handle, overlapped, &mut count, ms as u32, 0)
                    } == 0
                    {
                        let error = io::Error::last_os_error();
                        if error.raw_os_error() == Some(WAIT_TIMEOUT as i32) {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "control deadline exceeded",
                            ));
                        }
                        return Err(error);
                    }
                    Ok(())
                });
                if let Err(error) = result {
                    // SAFETY: cancel only this operation and collect its terminal
                    // completion before the event, buffers or OVERLAPPED can drop.
                    // Cancellation can race with a completion and is not a wait.
                    unsafe {
                        CancelIoEx(handle, overlapped);
                        GetOverlappedResult(handle, overlapped, &mut count, 1);
                    }
                    return Err(error);
                }
            }
            _ => return Err(error),
        }
    }
    remaining(deadline)?;
    Ok(count as usize)
}

pub(super) fn peer_closed(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|e| e as u32),
        Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED)
    )
}

pub(super) struct PipeIo<'a> {
    pub(super) pipe: &'a OwnedHandle,
    pub(super) deadline: Instant,
}

impl io::Read for PipeIo<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        run_io(self.pipe, self.deadline, Operation::Read(buffer)).or_else(|error| {
            if peer_closed(&error) {
                Ok(0)
            } else {
                Err(error)
            }
        })
    }
}

impl io::Write for PipeIo<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        run_io(self.pipe, self.deadline, Operation::Write(buffer))
    }

    fn flush(&mut self) -> io::Result<()> {
        remaining(self.deadline).map(|_| ())
    }
}
