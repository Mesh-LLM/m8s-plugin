# Nebius token-only qualification, 2026-12-24

The [hardened worker retest](#hardened-worker-retest) failed GPU
qualification despite a successful diagnostic response. The following
earlier UK South 2 RTX PRO 6000 run completed through the plugin operator.
The owner verified inference and removal. The worker used in that run
predates the isolation changes on canonical main at `d5ada16`. Release
acceptance remains open.

## Verified path

The plugin's private [qualification plan](../plugin/README.md#nebius-gpu-qualification)
selected an isolated, model-free Mesh v0.80.0 client. The operator checked
authentication, the selected public image and subnet, quotas and empty
inventories. It returned a quote and dispatched one CREATE after the detached
reaper acknowledged the exact plan. The owner checked VM-specific SSH pins
through authenticated serial logs before uploading the image and sending
the disposable invite. No Nebius API credential went to the VM.

The client discovered the pinned Qwen revision on its only peer. The worker
reported at least 8192 MiB of GPU memory in use by a container process.
The sole hosted name was stable while the worker hashed the GGUF. The owner
matched the completion model to that name and verified a single finished
assistant answer of 148 bytes. The worker and provider are trusted in this
mode. These observations do not establish certification or kernel-level
profiling.

| Evidence | Value |
| --- | --- |
| Live worker image config SHA-256 | `0d65264810dc1a0467bd993c178df4de824415474b66980f925b7b936586152b` |
| Mesh CUDA 13 release archive SHA-256 | `e9e79d911be46ae7d2ca8697c01518c1599dd1198960f22c057b1326f7ab62e6` |
| Discovered model | `unsloth/Qwen3.8-27B-GGUF@4ca720788d1e01f1bff70c033e0d0028fd02e502:UD-Q4_K_M` |
| Completion model | `unsloth/Qwen3.8-27B-GGUF:UD-Q4_K_M` |
| GGUF SHA-256 | `322e194ff79741c7baa497c240f677f54b201b0efab44ca8e50f122b39123482` |
| Answer SHA-256 | `43fc14a46dc2bf169f68c4d5d3c483dd60095c8d2c4cae6ee1ad1a94cc4842b9` |

## Cleanup and accounting

All attempts ran sequentially. Each has its own retained authorization,
intent, VM identity, completed deletion and owner-matched cleanup receipt.
Times span plan creation to confirmed absence, including setup and removal.

| Attempt | Seconds | Reserved USD | Outcome |
| --- | ---: | ---: | --- |
| US North 1 B300 | 364 | 5.00 | Insufficient capacity |
| US Central 1 RTX 1 | 174 | 1.25 | Unrecognized serial identity field |
| US Central 1 RTX 2 | 429 | 1.25 | Model identity rejected |
| US Central 1 RTX 3 | 654 | 1.25 | Completion received, identity rejected |
| UK South 2 RTX | 580 | 1.25 | Verified token-only inference and teardown |

The fifth deletion completed at 16:01:27 UTC. A separate authenticated scan
at 16:01:46 UTC found zero instances, disks and IP allocations in each of
the three projects. All five provisioning private keys were absent. The
rebuilt plugin read the retained receipts and returned `inference_verified`
and `provider_confirmed_removed` with `ready` and `certificate_verified` false.

The first five reservations total $10. Settled charges were unavailable.
Using the [compute and storage rates](https://docs.nebius.com/compute/resources/pricing)
and [network rates](https://nebius.com/prices), the proxy from successful
CREATE completion to DELETE submission totals 1,019 RTX seconds at $1.80/hour.
Including 128 GiB of network SSD across all five windows gives about $0.52.
Charging every second of all five windows, even the failed B300 at $9.50/hour,
plus one second per attempt for rounding gives about $1.89. Both estimates
exclude taxes and are subject to provider billing.

## Hardened worker retest

Canonical main `e580c90` pins the certified Vast image. That image cannot
serve the Nebius token protocol. Instead, the additional UK South 2 run
used the local CUDA 13 worker with the hardened supervisor layer. The three
installed supervisor scripts matched the merged checkout byte for byte.

| Artifact | SHA-256 |
| --- | --- |
| Hardened Linux amd64 config | `02ef414f0b33285d1a8f8da560bacd83a3663de89c1637bd82b4e80a7560a829` |
| Exported worker archive | `2ddb636205c2768159914b06deae2915c31aa841a334b19301f90a52c625e8cb` |

The native VM passed the unprivileged Landlock probe before the invitation
was delivered. The worker joined the selected mesh, downloaded Qwen and
reported serving one model. The owner discovered the pinned alias on its
only peer. A separate diagnostic request returned the expected five-byte
answer. The owner observed zero GPUs and zero VRAM on the peer. No
container GPU residency proof arrived. The plugin correctly kept
`inference_verified` false. The cause of the missing GPU remains unknown.

The operator requested removal rather than waiting out the deadline.
Provider deletion completed at 17:50:36 UTC. The reaper tracked one VM,
one managed disk and two IP allocations. A fresh scan at 17:50:53 UTC
confirmed zero instances, disks and allocations across all three projects.
All six per-attempt private provisioning keys were absent.

The additional $1.25 reservation brought cumulative reservations to $11.25.
The CREATE-completion to DELETE-submission interval was 485 seconds.
Including disk costs gives about $0.24 for this attempt, or $0.32 counting
the full 634-second window plus one rounding second. Cumulative estimates
are $0.76 and $2.21 respectively. Actual settled charges remain unknown.

## Exact GPU mount and CUDA isolation

A seventh attempt on the same hardened image selected the sole UK South 2
RTX PRO 6000 by UUID. The launcher checked the host's GPU, control and UVM
device nodes and passed the UUID to Docker's NVIDIA runtime. As UID 65532,
the container opened all three devices for read and write, verified the
same CUDA UUID, and retained and released a primary context. The serial
markers were `M8S_CUDA_OK baseline` and `M8S_CUDA_FAILED restricted init 304`.
The mount worked. The restricted process failed at CUDA initialization
before receiving any mesh invitation. The reaper removed the VM, managed
disk and both IPs. Deletion completed at 18:20:21 UTC and the follow-up
scan at 18:20:37 UTC found all three projects empty.

This attempt reserved $1.25 and had 336 seconds between successful CREATE
and DELETE submission. Including storage, this estimates $0.17 or $0.21
over the entire 425-second window. Seven attempts reserved $12.50, with
cumulative estimates of $0.93 and $2.43. Settled billing is unconfirmed.

### Worker policy revision

CUDA can write thread names under `/proc/self/task/<tid>/comm` during
initialization, as described in [NVIDIA's issue tracker](https://github.com/NVIDIA/NemoClaw/issues/4016).
The serial code alone does not identify the denied operation. The updated
Nebius worker allows file writes and truncation within its own task tree.
This covers more than the individual thread name files. The rule stays
bound to the process that installs it. A native Linux arm64 Landlock test
reproduced the prior denial and verified thread naming after exec under the
new rule. Writes to the parent process, ordinary files outside the worker
home and disallowed TCP operations remained blocked.

## Remaining gates

The local six-layer export has config SHA-256
`fbdb578bbe71d4872119a5ea5cbd0d9762737e69a3fa291f901946969aa0eae6`.
Verify the revised policy on a real GPU. Keep the matching device UUID,
GPU residency, model digest and owner completion gates in place.

The workflow performs one canary and tears down immediately. Interactive
bookings and certified admission remain open. The experimental native agent
still needs independently scoped IAM issuance and revocation. The stock
path retains cloud authority on the owner throughout.
