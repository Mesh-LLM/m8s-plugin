# Worker container recipes

Stock-Mesh token-only v0 is experimental. The pinned stock-main rental, owner-routed
canary, two app chats and independent cleanup passed; see
[live acceptance](../../docs/V0_ACCEPTANCE.md). This does not establish owner-certified admission.
Historical build/run receipts and accounting notes were preserved privately and
removed from this source guide. [Historical evidence scope](../../docs/HISTORICAL_EVIDENCE.md)
explains the earlier certified private-fork demonstrations. They are not v0 proof.

## Generic Mesh 0.81 worker

[Worker contract](worker-image.json) · [Glimmer instructions](../../docs/GLIMMER.md)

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
