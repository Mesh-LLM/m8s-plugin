# m8s Mesh plugin

Experimental `compute` tool for the versioned `m8s.operator/v0` interface, plus
legacy read-only controller `status`. The pinned stock-Mesh workflow passed
[live acceptance](../docs/V0_ACCEPTANCE.md).

`compute` accepts exactly one operation:

```json
{"operation":"offers"}
{"operation":"quote","offer_id":123,"machine_id":456}
{"operation":"launch","quote_id":"value returned by a fresh quote"}
{"operation":"status"}
{"operation":"remove"}
```

The plugin inherits `M8S_CLI` and `M8S_V0_PLAN` from its host. These must select an
owned executable and a private, explicit token-only launch plan; no request can
change credentials, target files, image or financial policy. One durable attempt
per control directory; a consumed intent is never reset by a tool call. Quotes
expire after 30 seconds. Quotes include a conservative full reserve estimate
and reject prices that exceed the selected plan, including transfer, cleanup
and contingency. Launch independently rechecks provider conditions and
budget before CREATE. Do not treat an offer/quote as a rental or readiness proof.

The standalone `m8s-plugin --request` mode reads the same operation JSON on stdin
and returns the same versioned response. The desktop uses this local adapter;
Mesh uses plugin IPC/MCP. They share the operation implementation rather than
separate rental logic. Raw controller errors and private files are never returned.

Build: `cargo build --manifest-path plugin/Cargo.toml --locked -j2`.
Release builds cover Linux x86-64 and ARM64 and Apple Silicon macOS. Windows
support requires a port of the local controller IPC and its Unix socket and
file ownership checks.

Package: `sh plugin/package.sh`, then install with stock Mesh:

```sh
mesh-llm plugins install --archive plugin/target/m8s-0.1.0.tar.gz --name m8s --version 0.1.0
```

Enable the installed plugin in the selected stock Mesh config:

```toml
[[plugin]]
name = "m8s"
enabled = true
```

Export `M8S_CLI` and `M8S_V0_PLAN` before starting that host. The plan can be
prepared from [the inert token-only template](../docs/v0-plan.template.json);
replace its placeholders only after reconciling the operator's budget and
selecting a qualified stock worker image. Keep the plan and join token private.
Start or select a model-free private client, bind the target file to that exact
node and mesh, then request offers and a fresh quote. `launch` consumes that quote
only once. Poll `status` for actual canary verification and use `remove` to
request cleanup; wait for provider-confirmed removal. Never retry a failed
launch by deleting its intent or accounting files. See the
[v0 runbook](../docs/V0_TOKEN_JOIN.md) for admission and cleanup limits.

The controller executable is configured separately. For legacy status only,
set `M8S_CONTROL_SOCKET` to the owner controller socket.

The SDK pin is upstream main `2809443345ea8134db62a8b433f5bb2bb5f1d123`.
Actual stock-main host registration and an MCP status call passed; see
[the validation checkpoint](../docs/V0_VALIDATION.md). The shared operation adapter
subsequently passed real app booking, canary, two chat turns and independently
confirmed cleanup; see [acceptance scope](../docs/V0_ACCEPTANCE.md).

## Nebius GPU qualification

Set `M8S_CLI` to a controller built with `prototype-nebius`. An explicit
private `M8S_V0_PLAN` with schema `m8s.nebius-qualification/v1` selects the
one-shot controller. This workflow performs a single canary and tears down
automatically. It cannot hold a worker open for interactive chat. Status
keeps `ready` false and projects `inference_verified` only after matching
the quote, owner, exact VM, mesh, image, GPU evidence and confirmed cleanup.

Use a new 0700 control directory and a nonexistent attempt directory in the
established private run root. Supply the following plan fields in private
0600 JSON. Never put key bytes or invitation values in the plan.

- Set `model` to `qwen3.8-27b`, `profile` to `b300`, `rtx6000` or `rtx6000-uk`, and
  `control_directory`, `directory`, `token_target` to their absolute paths.
- Supply `credential_file` (the owner PEM path), `service_account`, `key_id`,
  `project`, `tenant`, `image` (boot image ID), `subnet`, `worker_image` and
  optionally `worker_archive` as described in the
  [Nebius runbook](../tools/nebius-smoke/README.md#stock-mesh-qualification).
- Set `authorization` to a fresh claim ID and `budget_micro_usd` and
  `additional_micro_usd` to the explicitly authorized per-attempt ceiling
  and additional reserve. Account for all outstanding claims before choosing
  these numbers. The plugin enforces a 6,000,000 micro-USD per-attempt ceiling.

Use the existing operations. The numeric offer handles are 1 for B300,
2 for US RTX PRO 6000 and 3 for UK RTX PRO 6000. Set `machine_id` to 0 because Nebius assigns the VM at
creation. These handles never represent Nebius resource IDs. A preflight
does not reserve hardware. `launch` acknowledges controller dispatch only.
`remove` writes a cancellation request. If creation is still uncertain the
independent reaper retains responsibility until it can establish absence.
Once launch intent exists, repeating `remove` can restart a lost reaper.
Only the process holding the attempt lock can reconcile the retained journal.
The controller writes diagnostics to the private 0600 `operator.log` in the
control directory. Status never returns its contents. Keep the private
operation files for recovery even on failure.
