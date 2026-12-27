# One-shot Nebius GPU smoke

This separate operator tool provisions one B300 VM, runs a pinned 135M model on
CUDA, reads its completion through authenticated Nebius serial logs, and deletes
the VM. It does not change `m8s_provider::nebius::ReadonlyHttps` into a live mutation
transport, test authenticated m8s model routing, or advertise Ready.

The private October 23, 2026 receipt records a B300 completion of
**Hello!**, PyTorch 2.9.0/CUDA 13.0, and confirmed removal of the VM, managed boot
disk and both IP allocations. Final project inventories were empty. It also
retains the initial, prematurely aborted attempt and its confirmed cleanup;
neither attempt's accounting or identity was reset. Billing remains unreconciled.

Supply an explicitly selected private-key path, authorized-key/service-account
IDs, project/tenant IDs, and freshly observed subnet and immutable public image
IDs. No credential values go in argv, output, cloud-init, tests or the repository.
The VM receives no service account, private account key, or SSH access. Only
public model/test code goes into cloud-init.

Before using `launch`, verify tenant/project quota, current all-in prices, physical
capacity eligibility, and complete initially empty instance/disk inventories. The
tool deliberately selects one `gpu-b300-sxm` / `1gpu-24vcpu-346gb`, a 128 GiB managed
boot disk, and a dynamic public IP in `us-north1`. Hardware is region-dependent;
this preset is for an explicitly authorized B300 smoke, not cheapest-GPU discovery.
Use the provider's recommended CUDA 13 image, pinned by its current image ID.

## Operator CLI

Build from the workspace root on Unix with `/usr/bin/python3` and OpenSSL.
The CLI embeds the runner and guest. Preflight exchanges a token and reads
the image, subnet, project platform, tenant GPU, VM, disk count, Network SSD byte capacity and public IPv4 allowances, and inventories. It cannot
verify capacity, delete permission, or final billing.

```sh
cargo build --locked -j 2 -p m8s-cli --features prototype-nebius --bin m8s
target/debug/m8s prototype nebius preflight \
  --private-key /absolute/selected/private.pem \
  --service-account SERVICE_ACCOUNT_ID --key-id AUTHORIZED_KEY_ID \
  --project PROJECT_ID --tenant TENANT_ID --image IMAGE_ID --subnet SUBNET_ID
```

For a separately authorized paid run, replace `preflight` with `launch` and
supply all four arguments below. The same options apply to `smoke.py launch`.

| Argument | Meaning |
| --- | --- |
| `--directory` | New canonical absolute path under the same private (0700) runs directory for every attempt |
| `--authorization` | Unique approval ID, retained once per runs directory, including after cleanup |
| `--budget-micro-usd` | Total authorized amount in millionths of USD |
| `--additional-micro-usd` | Positive reserve for storage, networking and other charges |

The operator must confirm the [compute rate](https://docs.nebius.com/compute/resources/pricing)
and additional exposure before launch. At $9.50 per GPU-hour the runner reserves
4,750,000 micro-USD for 20 minutes plus 10 minutes of cleanup. The Network SSD floor for that window is 6,225 micro-USD, included once in the additional reserve at $0.071/GiB per 730 hours. A $10 authorization
leaves at most 5,250,000 micro-USD for additional charges. This local admission
check cannot impose a provider billing cap during an outage. Keep the runs
directory intact. Reusing a claim or finding a prior launch without matched
cleanup evidence blocks launch. Other hosts or independent run roots do not
share this lock.

The launcher durably records intent before its single create submission. It never
retries create. A detached process authenticates and acknowledges the exact plan
before create, survives launcher process-group loss, and cleans at completion or
the original 20-minute deadline. The guest also schedules power-off at 18 minutes;
stopped is not deleted, so that timer does not replace owner cleanup. Managed disks
and dynamic IPs follow VM deletion and are independently checked afterward.
Cleanup scans only exact owner labels, retains known resource identities, and
reads every page of the project-wide `list-aggregated` routes for VMs, disks
and IP allocations. A new allocation absent from `baseline.json` blocks
confirmation even without a matching label. Only the provider can establish
its absence. The reaper never deletes an IP based on that difference alone.

A submitted CREATE needs a terminal operation and confirmed absence before
the reaper writes `cleanup-evidence.json`. The reaper can close an interrupted
`prepared` intent under the same lock the launcher uses to commit submission.
After that commit a crash immediately before POST is indistinguishable from a
lost response and retains liability. If the last local guard refuses
before the POST, the launcher records `not_submitted` in the intent. A lost
response stays uncertain even when inventory is empty. Never resubmit it.

The run uses PyTorch 2.9.0 CUDA 13 wheels and Transformers 4.57.1, with binary-only
installation (no compilation on the rental). Model:
`HuggingFaceTB/SmolLM2-135M-Instruct` at
`12fd25f77366fa6b3b4b768ec3050bf629380bac`, safetensors only, no remote model code.
Both a CUDA kernel and model parameters/output must execute on the GPU. The result
includes provider metadata instance ID and exact run owner, checked against the
owner's authenticated provider inventory. Serial logs are read over verified
HTTPS, not through an unauthenticated public model endpoint.

If cleanup is unconfirmed, preserve the run directory and reaper; do not infer
absence from HTTP errors, delete acknowledgements, guest shutdown, or local exit.
The detached process continues retrying cleanup rather than silently releasing
responsibility. Credentials remain at the explicitly selected original path for
token renewal; do not remove that key until cleanup is confirmed.

### Resume cleanup

If the detached reaper exits after launch, the launcher tries one replacement
while waiting for cleanup. Plugin `remove` can also restart cleanup after the
launcher has exited. For a retained attempt with an acknowledged plan and
launch intent, run the current controller with its original private directory.

```sh
target/debug/m8s prototype nebius recover --directory /absolute/private/attempt
```

Recovery takes the same exclusive lock, verifies the original plan digest,
owner and deadline, and resumes the journal without submitting CREATE.
It honors the original deadline unless cleanup has already been requested.
A healthy worker retains custody. Always check the owner-matched receipt
and fresh inventories before treating the resources as gone.

Synthetic checks (no credentials/provider calls):

```sh
python3 -B -m unittest discover -s tools/nebius-smoke -v
```

References: [image compatibility](https://docs.nebius.com/compute/storage/boot-disk-images),
[serial logs](https://docs.nebius.com/compute/monitoring/serial-logs),
[log authentication](https://docs.nebius.com/observability/logs/logcli),
[managed-disk deletion](https://docs.nebius.com/compute/virtual-machines/delete).

## Stock Mesh qualification

This is an experimental operator command. See the [live qualification
record](../../docs/NEBIUS_QUALIFICATION.md) for the tested image and
outstanding gates. The plugin selects this path only with an explicit
Nebius plan. The normal daemon keeps its launch gate closed.

The [stock recipe](../../deploy/container/Dockerfile.nebius-stock) consumes the
[official Mesh v0.80.0 release](https://github.com/mesh-llm/mesh-llm/releases/tag/v0.80.0),
`mesh-llm-x86_64-unknown-linux-gnu-cuda-13.tar.gz`. The pinned product includes
SM103, cuBLAS and libcudart. Use the matching Mac client for this qualification.
This release differs from the earlier accepted Vast main revision and the
plugin SDK pin. The inspected v0.81.0 CUDA 13 download declared a CPU product.
Do not silently substitute it.

Build from an empty private context outside the checkout. Copy only the
recipe, the archive renamed to `stock-product.tar.gz`, and
`token_provision.py`, `token_status.py`, `vast_provision.py` from
`deploy/container`. Place the image ID file and export outside the context.

```sh
umask 077
docker build --platform linux/amd64 --iidfile "$PRIVATE/iid" \
  -f "$CONTEXT/Dockerfile.nebius-stock" "$CONTEXT"
python3 -B deploy/container/qualify_stock_ssh.py --nebius "$(cat "$PRIVATE/iid")"
docker save --platform linux/amd64 "$(cat "$PRIVATE/iid")" > "$PRIVATE/worker.tar"
python3 -c 'import json,sys,tarfile
with tarfile.open(sys.argv[1]) as archive:
    print("sha256:" + json.load(archive.extractfile("manifest.json"))[0]["Config"].split("/")[-1])' "$PRIVATE/worker.tar"
```

Use the printed **config digest** for `--worker-image` with
`--worker-archive /absolute/private/worker.tar`. The archive must be a
trusted single-image export. The owner validates its config, records its
SHA-256 and streams it over pinned SSH. The VM restricts TCP 2223 to a
one-shot unprivileged receiver. The boot script closes that listener and
checks the hash before loading the image. The worker uses TCP 2222 with
a separate host pin and direct UDP 40100. An alternative already published
public `ghcr.io/mesh-llm/NAME@sha256:…` needs no archive. Never pass registry
credentials to the VM.

Before a paid attempt, confirm active tenant/project, disk capacity and IP
quota, current [compute and disk rates](https://docs.nebius.com/compute/resources/pricing),
[network rates](https://nebius.com/prices), taxes, and outstanding liabilities.
Use a fresh CUDA 13 GPU image with Docker, NVIDIA Container Toolkit, SSH,
curl and systemd. Verify the actual serial stream labels bind the VM ID and
that owner upload bandwidth fits the 580-second transfer deadline. A local
archive of 1.85 GB needs over 26 Mbps before overhead. The run requires
empty project VM, disk and allocation inventories. Keep the key valid and
the owner awake and online through cleanup.

The `preflight` and `mesh` commands accept three fixed single-GPU profiles.
Choose the same profile for both steps and select the project, public image
and subnet in its exact region. The standalone historical `launch` stays B300-only.

| Profile | Region | Platform | Preset | Compute reserve including cleanup |
| --- | --- | --- | --- | --- |
| `--profile b300` (default) | us-north1 | gpu-b300-sxm | 1gpu-24vcpu-346gb | $4.75 |
| `--profile rtx6000` | us-central1 | gpu-rtx6000 | 1gpu-24vcpu-218gb | $0.90 |
| `--profile rtx6000-uk` | uk-south2 | gpu-rtx6000-a | 1gpu-24vcpu-218gb | $0.90 |

Serial markers must match the attempt owner, exact instance and digest.
Nebius supplies the VM identity in the `sp_resource_id` stream label.
Missing or conflicting identity evidence prevents SSH delivery.

Use `mesh` in place of `launch` with the same account, image, subnet,
private attempt directory, unique authorization and budget arguments above.
Add `--worker-image`, the optional archive, and `--token-target` pointing to
a [private token-only selection](../../docs/V0_TOKEN_JOIN.md). Keep the
model-free client alive. Never put the invitation in command arguments.
The single CREATE follows a detached cleanup acknowledgement. The owner
checks the running resource, image-bound serial pin, selected mesh, sole
remote peer, Qwen discovery and exact native completion identity. A separate
serial observation requires a container process with at least 8192 MiB of
GPU memory. The worker hashes the unique 16,464,440,224-byte GGUF and
checks its sole hosted name before and after hashing. The owner checks the
pinned file digest and requires the returned model name to hash to the
worker's reported name. GPU residency alone cannot prove execution. The run
requests destruction immediately after the canary or on failure, then
requires all three inventories empty. Retire the disposable owner mesh
after use. Deleting a local token file does not revoke an invite.

Use a native Linux amd64 host with Landlock ABI 4 or later. The launcher
requires one full GPU, checks its UUID and device nodes and requests that
exact GPU through Docker's NVIDIA runtime. Both container probes open the
control, UVM and GPU device files and compare CUDA's UUID with the host.
The worker and its one optional download retry each install Landlock before
exec. Only the active process receives the one-byte startup signal. The
worker's own task directory has write and truncate permission for CUDA
thread naming. The supervisor retains the default policy.

Before publishing
the SSH pin, the guest checks CUDA under UID and GID 65532 in two separate
processes, first without and then with the worker policy. Both must initialize
the driver, find exactly one device and acquire and release a primary context.
Check the exact VM serial stream for `M8S_CUDA_OK` or `M8S_CUDA_FAILED`,
the phase, the failed stage and its numeric result. A missing library uses
-1. A wrong device count uses 1. Driver calls use their CUDA return codes.
The supervisor applies it again to the actual worker. Unsupported kernels
or container profiles fail closed. Run the isolated refusal, cancellation
and deadline checks against the exact image intended for launch.
