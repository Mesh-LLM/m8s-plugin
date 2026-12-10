use super::*;
use std::{
    io::Read,
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
};
use windows_sys::Win32::Security::SetSecurityDescriptorDacl;

const RESPONSE: &[u8] = b"{\"ok\":true}\n";
static NEXT: AtomicU32 = AtomicU32::new(0);

fn name() -> String {
    let index = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("test-{}-{index}", std::process::id())
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn assert_reusable(name: &str, listener: &mut Listener) {
    thread::scope(|scope| {
        let server = scope.spawn(|| {
            listener.serve_once(deadline(), |request| {
                assert_eq!(request, b"{\"command\":\"status\"}\n");
                // A handler must run under the process identity.
                UserSid::current().unwrap();
                Ok(RESPONSE.to_vec())
            })
        });
        let frame = exchange(name, &Request::Status {}, deadline()).unwrap();
        assert_eq!(frame, RESPONSE);
        server.join().unwrap().unwrap();
    });
}

#[test]
fn same_name_is_exclusive_and_supports_sequential_exchanges() {
    for name in ["", r"bad\path", "bad/path", "BAD", "bad\0name", "é"] {
        assert_eq!(
            pipe_path(name).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    let name = name();
    let mut listener = Listener::bind(&name).unwrap();
    assert!(Listener::bind(&name).is_err());
    assert_reusable(&name, &mut listener);
    assert_reusable(&name, &mut listener);
}

#[test]
fn accept_and_partial_read_deadlines_cancel_allowing_same_name_reuse() {
    let name = name();
    let mut listener = Listener::bind(&name).unwrap();
    assert_eq!(
        listener
            .serve_once(Instant::now() + Duration::from_millis(100), |_| {
                panic!("no client connected")
            })
            .unwrap_err()
            .kind(),
        io::ErrorKind::TimedOut
    );
    thread::scope(|scope| {
        // After DisconnectNamedPipe, the server must rearm ConnectNamedPipe
        // before Windows will accept another connection to this instance.
        let server = scope.spawn(|| {
            listener.serve_once(Instant::now() + Duration::from_secs(1), |_| {
                panic!("partial frames cannot reach the handler")
            })
        });
        // Keep the client open through the deadline so broken-pipe handling
        // cannot mask cancellation of the pending read.
        let pipe = open(&pipe_path(&name).unwrap(), deadline()).unwrap();
        PipeIo {
            pipe: &pipe,
            deadline: deadline(),
        }
        .write_all(b"{")
        .unwrap();
        assert_eq!(
            server.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    });
    assert_reusable(&name, &mut listener);
}

#[test]
fn client_refuses_a_same_owner_pipe_with_an_unrestricted_dacl_before_writing() {
    let name = name();
    let path = pipe_path(&name).unwrap();
    let pipe = UserSid::current()
        .unwrap()
        .with_security(|attributes| {
            // SAFETY: this synthetic descriptor is live through CreateNamedPipeW.
            // Keep the real owner and replace its DACL with a NULL DACL.
            let handle = unsafe {
                assert_ne!(
                    SetSecurityDescriptorDacl(attributes.lpSecurityDescriptor, 1, null(), 0),
                    0
                );
                CreateNamedPipeW(
                    path.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                    PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    1024,
                    1024,
                    0,
                    attributes,
                )
            };
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            // SAFETY: the fixture owns its new pipe.
            Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
        })
        .unwrap();
    thread::scope(|scope| {
        let server = scope.spawn(|| {
            let deadline = deadline();
            if let Err(error) = run_io(&pipe, deadline, Operation::Connect) {
                // The client's descriptor check may close before accept returns.
                assert!(peer_closed(&error), "unexpected accept error: {error}");
                return;
            }
            let mut io = PipeIo {
                pipe: &pipe,
                deadline,
            };
            assert_eq!(io.read(&mut [0u8; 1]).unwrap(), 0);
        });
        assert_eq!(
            exchange(&name, &Request::Status {}, deadline())
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        server.join().unwrap();
    });
}

#[test]
fn anonymous_connection_cannot_reach_the_handler() {
    let name = name();
    let path = pipe_path(&name).unwrap();
    let mut listener = Listener::bind(&name).unwrap();
    // SAFETY: local, terminated fixture path. SECURITY_SQOS_PRESENT by itself
    // requests anonymous security QoS.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            FILE_READ_DATA | FILE_WRITE_DATA | READ_CONTROL | SYNCHRONIZE,
            0,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT,
            null_mut(),
        )
    };
    assert_ne!(handle, INVALID_HANDLE_VALUE);
    // SAFETY: CreateFileW returned a new owned handle.
    let pipe = unsafe { OwnedHandle::from_raw_handle(handle) };
    PipeIo {
        pipe: &pipe,
        deadline: deadline(),
    }
    .write_all(b"{\"command\":\"status\"}\n")
    .unwrap();
    assert_eq!(
        listener
            .serve_once(deadline(), |_| panic!("anonymous client reached handler"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    drop(pipe);
    assert_reusable(&name, &mut listener);
}

#[test]
fn reply_timeout_leaves_the_outcome_uncertain_and_does_not_replay() {
    let name = name();
    let mut listener = Listener::bind(&name).unwrap();
    let calls = AtomicU32::new(0);
    let (release, wait) = mpsc::channel();
    thread::scope(|scope| {
        let calls = &calls;
        let listener = &mut listener;
        let server = scope.spawn(move || {
            listener.serve_once(deadline(), move |_| {
                calls.fetch_add(1, Ordering::Relaxed);
                wait.recv_timeout(Duration::from_secs(4)).unwrap();
                Ok(RESPONSE.to_vec())
            })
        });
        let reply = exchange(
            &name,
            &Request::Status {},
            Instant::now() + Duration::from_millis(500),
        );
        release.send(()).unwrap();
        assert_eq!(reply.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(server.join().unwrap().is_err());
    });
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_reusable(&name, &mut listener);
}
