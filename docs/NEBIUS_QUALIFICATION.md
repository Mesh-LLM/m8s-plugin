# Nebius token-only qualification, 2026-12-24

One live UK South 2 RTX PRO 6000 run completed through the plugin operator.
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

The final deletion completed at 16:01:27 UTC. A separate authenticated scan
at 16:01:46 UTC found zero instances, disks and IP allocations in each of
the three projects. All five provisioning private keys were absent. The
rebuilt plugin read the retained receipts and returned `inference_verified`
and `provider_confirmed_removed` with `ready` and `certificate_verified` false.

The full $10 authorization remains reserved. Settled charges were unavailable.
Using the [compute and storage rates](https://docs.nebius.com/compute/resources/pricing)
and [network rates](https://nebius.com/prices), the proxy from successful
CREATE completion to DELETE submission totals 1,019 RTX seconds at $1.80/hour.
Including 128 GiB of network SSD across all five windows gives about $0.52.
Charging every second of all five windows, even the failed B300 at $9.50/hour,
plus one second per attempt for rounding gives about $1.89. Both estimates
exclude taxes and are subject to provider billing.

## Remaining gates

- Rebuild from the [isolated context](../tools/nebius-smoke/README.md#stock-mesh-qualification)
  and run on native Linux amd64 with Landlock ABI 4 or later. The merged
  supervisor layer built locally. The translated amd64 environment refused
  the Landlock syscall, and the SSH fixture failed its stopped-state check.
  The guest now tests isolation before announcing the worker pin.
- Repeat the live flow with that exact hardened image under new authorization.
  The original setup passed isolated refusal, cancellation and deadline tests.
  Those results do not cover the new policy.
- This path runs one canary and tears down immediately. It does not support
  long-lived interactive bookings or certified admission. The experimental
  native agent still needs independently scoped IAM issuance and revocation.
  The stock path retains cloud authority on the owner throughout.
