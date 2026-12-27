# Worker container recipes

Stock-Mesh token-only v0 is experimental. The pinned stock-main rental, owner-routed
canary, two app chats and independent cleanup passed; see
[live acceptance](../../docs/V0_ACCEPTANCE.md). This does not establish owner-certified admission.
Historical build/run receipts and accounting notes were preserved privately and
removed from this source guide. [Historical evidence scope](../../docs/HISTORICAL_EVIDENCE.md)
explains the earlier certified private-fork demonstrations. They are not v0 proof.

## Generic Mesh 0.81 worker

[Example Dockerfile](../../examples/cuda-worker/Dockerfile) · [Historical build](worker-image.json) · [Glimmer instructions](../../docs/GLIMMER.md)

Run `deploy/container/build-worker /absolute/path/to/release-cache` from the
repository root. The helper stages only the two public release archives,
the Dockerfile and three scripts. The Dockerfile verifies both digests.
No baked-in GGUF, token, model cache or provider credential is needed.
The controller selects the pinned Hugging Face reference in the encrypted
join frame. Only pinned top-level text GGUF filenames are accepted.

Mesh's Linux CUDA archive carries a CPU product manifest. Put the matching
Skippy CUDA bundle under `/opt/skippy/native-runtimes` and pass it through
`MESH_LLM_NATIVE_RUNTIME_BUNDLE_DIR`. Do not place it beside the CPU
bundle. The Mesh runtime validates the single adjacent product path at
startup, even when `runtime list` discovers both bundles. The original
digest beginning `3cb48cd1` failed that check and must not be used.
Verify a real isolated join in addition to the local SSH refusal, cancel
and deadline checks before promoting a new digest.

## Worker isolation

The launcher checks the running instance's port map before provisioning and
again after pinning the SSH host key. Only TCP 2222 and UDP 40100 are allowed.
After a positive observation the launcher records the owned instance ID
before permitting network access. An extra mapping, even a null entry,
blocks provisioning and preserves the ID for cleanup. If a required mapping
is missing or malformed without an extra entry, the launcher retries the
initial observation until its deadline. Without a positive observation it
records no ID and retains the independent watchdog and reservation. Removal
requires provider-confirmed absence. Unknown billing retains its reservation.

Both images require Linux amd64, Landlock ABI 4 or later, access to the
Landlock system calls and an ephemeral port range starting at 16384 or higher.
Unsupported hosts fail closed. Existing digests retain their previous behavior.
Qualify a rebuilt image on the intended kernel before paid use.

| Access path | Certified prototype | Stock token-only v0 |
| --- | --- | --- |
| SSH on TCP 2222 | The first authenticated provisioning claim stops the listener and removes its keys. Only the established session continues. | The launch key permits one join and repeated read-only status polls. The SSH listener stays up for those polls. |
| UDP 40100 | Bootstrap and control require the launching client's exact iroh identity. | Stock Mesh uses its join token. This mode cannot guarantee admission of only the client and the worker. |
| Model and console | The agent checks the native owner ID against its signing key and rejects extra trusted owners. | The supervisor checks mesh and node identity through the local console. |
| Instance credential | A root broker checks the local receiver's UID and GID, waits for SSH shutdown and sends the credential over a socket on request from the protected agent. | The entrypoint discards the credential before starting SSH. Independent owner cleanup is required. |

SSH accepts only the launch Ed25519 key, disables forwarding, PTYs, startup
scripts and root login, and forces the image's receiver command. The provider
still injects the instance key into the initial environment. Neither image
writes it to a file or passes it to the model.

Workers require UID and GID 65532 with no extra groups or active capabilities.
They disable core dumps and privilege gains on exec and use umask 077.
[Landlock](https://docs.kernel.org/userspace-api/landlock.html) confines file
writes to the worker home, shared memory and existing device I/O. TCP connects
are limited to 53, 443, 9337 and the kernel ephemeral range. Stock also needs
3131 for the supervisor's status probe. TCP binds allow 9337, 3131, port zero
and the ephemeral range for Mesh's dynamic local HTTP backend.

The certified agent disables process dumping before requesting the credential.
It checks the container's IPv4 and IPv6 TCP tables under `/proc/self/net`
before bootstrap and every second during supervision. Any non-loopback listener,
a listener on 2222, or an unreadable or malformed table triggers shutdown and
cleanup. This cannot prevent brief exposure between checks. Rebuild the agent
and provisioner together.

`Dockerfile.agent` updates both files and preserves the base image's user and
startup command. Deploy that overlay directly only on a qualified Vast base
that already starts the root broker with OpenSSH and the m8s account. A
non-SSH base such as `Dockerfile.source` remains a non-SSH runtime. For CPU
packaging, pass the overlay's immutable digest as `AGENT_IMAGE` to
`Dockerfile.vast`, which supplies the SSH runtime. The pinned Qwen recipe
`Dockerfile.agent-update` checks broker prerequisites at build time.

**Limits.** Mapped ports remain reachable at the network layer. TCP rules
filter port numbers across destinations. They do not filter hostnames, IP
addresses or UDP. The certified native mesh trusts certificates from its
issuer. Dedicated launches generate a fresh signing key. An attached owner
may already have signed other devices. These controls assume a trusted GPU
host and provider.

## Historical 0.78 stock worker

`Dockerfile.stock` packages a complete unmodified upstream Linux CUDA product,
`token_provision.py`, `token_status.py`, and the shared restricted SSH setup in `vast_provision.py`.
It contains no model weights or owner signing key. Default plugin loading is
disabled on the worker; the owner runs the m8s plugin. Mesh downloads the pinned
Qwen or Glimmer artifact after receiving the join token over host-key-verified SSH stdin.

Build the full native runtime, host, console and product archive using upstream
`just` recipes from an exact main commit. The Linux builder needs the upstream
Rust toolchain, CUDA toolkit, C/C++ compiler, CMake, Ninja, just, sccache,
Node/pnpm, Python, and **patchelf**. Limit compilation to two jobs. Preserve the
builder filesystem across failures: native compilation can finish before a
packaging dependency failure. Do not edit ABI or architecture metadata to force
acceptance, or substitute a private-fork runtime.

The experimental [stock builder recipe](Dockerfile.stock-builder) records the
current main/toolchain pins and the single-GPU `GGML_CUDA_NCCL=OFF` build option.
The CUDA devel base auto-enables NCCL otherwise, but upstream's package validator
does not include NCCL in its reviewed redistributables. The recipe keeps that
validator unchanged. Its `product` target exports the upstream archives; it is
not the worker image. It targets Linux x86_64 and CUDA 12. SM120 is the default. For an experimental RTX 3090 build add `--build-arg M8S_CUDA_ARCH=86` to the builder command. See [Glimmer qualification](../../docs/GLIMMER.md). Export
from an empty build context (the recipe fetches only public source/dependencies):

```sh
docker buildx build --platform linux/amd64 --target product \
  --output "type=local,dest=$PRODUCT_OUTPUT" \
  -f deploy/container/Dockerfile.stock-builder "$EMPTY_BUILD_CONTEXT"
```

The [recorded image build contract](stock-image.json) identifies the published
stock worker and exact source/product pins. Local product and SSH checks and
anonymous digest access passed. The recorded live-accepted image also passed
remote GPU inference and independent cleanup; see the exact pins in the acceptance
summary. Later supervisor-only image qualifications are identified separately.

Prepare a minimal context containing only:

- `Dockerfile.stock`, `vast_provision.py`, `token_provision.py`, and `token_status.py`;
- the complete product archive copied as `stock-product.tar.gz`.

Supply `RUNTIME_BASE` as an explicitly selected immutable image digest with
compatible native dependencies, and `STOCK_PRODUCT_SHA256` as the archive hash.
The archive must contain its host executable, native runtime manifest/libraries,
console assets and required licenses. No checkout, `.git`, credentials, caches,
private keys, run receipts or weights belong in the context.

```sh
docker buildx build --platform linux/amd64 -f Dockerfile.stock \
  --build-arg RUNTIME_BASE="$PINNED_RUNTIME_DIGEST" \
  --build-arg STOCK_PRODUCT_SHA256="$PRODUCT_SHA256" \
  --load -t m8s-stock-worker:qualification "$BUILD_CONTEXT"
```

Before renting, check the product source/version, ABI, SM120 support, dynamic
libraries, final image size, private provisioning, host-key rejection, token
redaction, cancellation and bounded shutdown. The image must fit the launch
plan's disk and transfer reserves. Pin the published worker by digest. A worker
acknowledgement is not admission or inference proof. The live acceptance gates
and independent exact-resource cleanup remain in the [v0 runbook](../../docs/V0_TOKEN_JOIN.md).

The worker limits inference to one slot, a 4096-token context and no draft model.
It requests zero Hub/Xet request retries. A reported download failure may restart
the same stock worker once with its partial cache, unchanged identity and original
deadline; this remains within the two-path transfer reserve. Reproduce the synthetic Xet failure checks
against an already built stock binary with:

```sh
node deploy/container/qualify_stock_download.mjs /absolute/mesh-llm cas
node deploy/container/qualify_stock_download.mjs /absolute/mesh-llm payload
```

These test failed reconstruction/payload requests using local synthetic services,
not a real model transfer. Metadata fallback resolvers can still retry; keep the
transfer reserve and independent cleanup. The supervisor stops the worker at its
deadline; stopping a process does not destroy the billable provider instance.

## Retained certified prototype recipes

These remain for the legacy certified mode, not as stock-main qualification:

| Recipe | Purpose |
| --- | --- |
| `Dockerfile.source` | Full native CPU/CUDA product from hash-pinned source archives and prepared offline bases. |
| `Dockerfile.smoke` | Online dependency preparation followed by offline CPU product compilation. |
| `Dockerfile.flint` | CUDA runtime and agent without weights; Mesh downloads the pinned model. |
| `Dockerfile.agent`, `Dockerfile.agent-update` | Refresh the agent over an immutable existing runtime image, retaining its model/provisioning contract. |
| `Dockerfile`, `Dockerfile.vast` | Earlier packaged-product/provisioning recipes. |

Source recipes take clean `git archive` inputs and their SHA256 values. Their
base images must contain all required tools/dependencies; missing inputs fail
rather than fetching or substituting during offline compilation. The model
contracts are public artifact metadata, not run receipts. Keep `check-model`
limits scoped to the selected recipe: the small CPU fixture's 2 GiB bound does
not apply to the separate pinned Qwen 27B download profile.

The certified path retains its required certificate, actual-container binding,
nonce burn, canonical TLS, native node-key binding and exact-resource teardown.
Do not remove these gates to make a legacy recipe run. Images use Tini rather
than running the agent or SSH supervisor directly as PID 1.

[RELEASE.md](RELEASE.md) documents the legacy release tooling: source archives,
layer keys, checksums, unsigned provenance, digest comparisons and context audit.
Its existing private-fork pins do not describe a stock-main v0 image.

## Source checks

```sh
python3 -B -m unittest discover -s deploy/container/tests -v
```

These use synthetic files, archives and fake programs; they make no provider
calls and do not establish real GPU inference or provider cleanup.

### Offline isolation checks

Run `scripts/test-vast-isolation` on Linux amd64 with Docker. Four disposable
containers run with networking disabled. They check inherited restrictions,
SSH refusal and retirement, agent startup with a synthetic credential and stock
status polling after a failed join. The Linux provider tests also exercise
loopback TLS with an unrelated peer on both certified protocols.

### Certified inference qualification

To check actual inference, use the hardened CPU image containing the small
GGUF and a MeshLLM binary supporting certificate-required client mode. Create
a fresh private fixture with `cargo run --locked -j2 -p m8s-cli --features
prototype-vast --example native_model_fixture -- /absolute/new-fixture`.
Mount it read-only at `/fixture` and this directory's `tests` read-only at
`/checks` in a disposable `--network none --user 0:0` container. Use
`--entrypoint /usr/bin/python3` with `/checks/qualify_native_model.py` as
the argument after the image name. The check needs root to prepare the
fixture and drop privileges before starting the worker and clients.
The check requires a real completion through the certified client. An unsigned
client and one certified by another issuer receive the same invite. Neither
may discover the model or receive a completion. The worker must log the
corresponding owner-policy rejection for each client. A timeout
or missing log is inconclusive and fails the check. Remove the temporary
fixture after use. Neither the fixture nor test image belongs in a release.

## Local SSH qualification

After building the worker, test its exact local image ID or immutable digest:

```sh
python3 deploy/container/qualify_stock_ssh.py "$EXACT_IMAGE"
python3 deploy/container/qualify_stock_ssh.py "$EXACT_IMAGE" cancel "$EPHEMERAL_TARGET"
python3 deploy/container/qualify_stock_ssh.py "$EXACT_IMAGE" deadline "$EPHEMERAL_TARGET"
```

The latter checks accept a private token-target JSON file for a disposable local
mesh, not a production invite. They observe the worker before checking shutdown.
The harness runs server and SSH client on an internal Docker network, uses only
synthetic instance credentials, and removes its containers, network and temporary
client key. Private diagnostic output stays in a newly created temporary directory.
These checks do not rent hardware or establish GPU/provider-cleanup acceptance.
