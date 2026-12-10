# Local control protocol clients

The wire types, frame reader, bounded request encoder and response decoders
compile on Windows x86-64 and ARM64. The request encoder accepts an absolute
deadline so a caller can share its time budget with transport I/O.

## Windows named pipes

The Windows transport provides one request and one reply per local named pipe
connection. The server creates an exclusive instance with a DACL for its own
user SID and rejects remote clients. The client inspects the owner SID and
single-user DACL on the connected handle before writing. Its security QoS
offers identification access to its token. The server checks the client's SID
after reading and returns to its process identity before invoking the handler.
The boundary trusts processes running as the same user and privileged Windows
principals that can act as that user.

One absolute deadline covers each endpoint's I/O. The caller supplies the
handler and its execution budget. Timed-out overlapped operations are cancelled
and collected before their storage is released. The server waits up to that
deadline for the client to read the reply and close. A caller that loses its
reply cannot tell whether the handler applied a mutation and must not replay it.

The Windows transport runs the protocol in isolation. Controller and plugin
integration still needs Windows ownership and ACL checks for plans and
persistent state, process supervision, and package validation.

## Unix sockets

On Unix, the public call functions use one private exchange with one absolute
three-second connect/write/read deadline, starting before bounded request
serialization. The complete request plus newline must fit MAX_FRAME (65536 bytes)
before any connection. A bounded socket2 connect is followed by one nonblocking
owned Unix descriptor and safe readiness polling. No per-I/O timeout option
updates, reconnect, request replay or refreshed time budgets. Partial writes
preserve offsets; EINTR/WouldBlock consume the same deadline. Readiness HUP/error
is not success: only a complete bounded newline frame can proceed to the existing
response decoder. Buffered final frames can complete after peer close; partial
EOF/malformed/oversized responses refuse. First-frame/suffix behavior matches the
unchanged server read_frame helper.

A failed or timed-out reply does **not** prove a command had no effects: the server
may already have committed a mutation. Clients never automatically resend.
Errors use static stage labels and IO kinds, not raw paths/payload/error chains.
This transport does not add peer authentication, socket path trust or current-state
authority. Existing daemon checks and the dashboard's stronger path/peer checks
are separate and unchanged. This change is not a forensic explanation for past
unrelated transport failures.

## Source components

Public imports remain at the crate root. Private `protocol` holds legacy envelopes
and request tags; `log_page`, `config_status`, `reload_check`, and `explain` group
each observation contract with its decoder/client wrapper and contract tests.
Private `validation` shares existing field checks. Private `wire` provides
portable framing and request encoding. Private `client` owns the Unix exchange.
