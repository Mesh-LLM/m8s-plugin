# Muse Glimmer 30B on one RTX 3090

The [previous Qwen run](V0_ACCEPTANCE.md) used a Blackwell-only worker.
The current generic [worker](../deploy/container/worker-image.json) uses the
stock Mesh host with an external CUDA 12 runtime. It downloads the selected
model after boot. The controller restricts this profile to the tested
text-only GGUF and a single RTX 3090.

## Live result on December 23, 2026

[Watch the 50-second run](assets/glimmer-demo.mp4). Setup and idle waits
are shortened. The two recorded chat responses run at their original speed.
The final card reports separate timed requests on the same rental.

| Observation | Result |
| --- | --- |
| Vast offer | One RTX 3090 with 24 GB, 64 GB disk |
| Hourly rates | $0.197778 GPU + $0.019048 storage, plus $0.003907/GB transfer |
| Launch to verified chat | 8 min 44 s, including image pull and cold model download |
| Goose app responses | 7.347 s and 2.617 s end to end |
| Additional timed responses | 107 tokens at 18.07 tokens/s and 189 at 17.80 tokens/s |
| Launch to confirmed removal | 9 min 23 s |

The app used AAIF Goose's OpenAI adapter with two user messages and retained
the first answer for the follow-up. Only one peer was present. A separate
pair of non-streaming requests through the passive client used the local
benchmark prompts, low reasoning effort, no draft, one slot and 4,096 tokens.
The 3090 host averaged 39% higher decode throughput than the two direct Metal
runs. These short runs use different serving software. They establish usable
remote inference, not peak GPU throughput or a guarantee for other hosts.
Provider utilization sampling did not establish individual layer placement.

The first attempt terminated before inference because Mesh rejected the
GPU bundle inside a CPU product directory. The corrected worker keeps
Skippy separate. For each attempt, the independent watchdog armed before
CREATE, bound the exact instance, and recorded provider-confirmed absence.
Fresh account inventory checks also found zero instances and zero volumes.
The successful controller recorded owner-routed inference and removal, with
no certificate claim. Both attempts retained their accounting reservations
($1.191926 and $1.354848). The observed balance fell by about $0.075 across
the tests. This is provisional and can change as transfer charges settle.
No Nebius resources were used.

## Run locally first

Use [Meta's text GGUF](https://huggingface.co/meta-models/Muse-Glimmer-30B-GGUF)
with llama.cpp b10353 or newer. The model download is 16,756,683,904 bytes.
The local smoke test checks the executable version and download integrity,
starts a loopback-only server with one 4,096-token slot, asks two questions,
and stops its child. It reports load time, end-to-end latency and the server's
decode rate when available. It does not access a provider.

```sh
scripts/glimmer-local "$HOME/Library/Caches/m8s-glimmer" --download
```

Use `--server /absolute/path/to/llama-server` for a non-default binary.
Without `--download`, the test requires the exact existing file in that directory.
On the 48 GB M4 Pro, llama.cpp b13678 loaded the model in 13.08 s.
The two complete replies took 12.12 s and 6.25 s with native decode rates
of 12.90 and 12.85 tokens/s. A separate 0.81.0 Mesh worker on that Mac
answered through a second, passive Mesh client at 12.60 tokens/s. Vision, speculative decoding and long context are outside this test.

## Mesh upgrade decision

The plugin SDK moved from Mesh 0.78.0 to 0.81.0 at `ad237997`.
[Mesh 0.81.0](https://github.com/Mesh-LLM/mesh-llm/releases/tag/v0.81.0)
moves Skippy out of the repository and raises the plugin rmcp requirement
to 3.4. The standalone plugin already locks rmcp 3.8.0. The desktop uses a
separate lockfile for Goose. Keep those dependency trees separate.

`scripts/check-mesh-upgrade` tests the release commit in a temporary plugin
workspace. The 0.81.0 host registered `m8s.compute` and `m8s.status` and
returned a Glimmer status through MCP. The release supplies a CPU runtime
even in the Linux CUDA archive. Keep Skippy 0.80.13 in a separate directory
as documented in the [worker recipe](../deploy/container/README.md).

The Metal run and a separate two-node Mesh run returned full answers.
Mesh 0.81.0 advertises the exact revision-qualified alias in `/v1/models` but
returns `meta-models/Muse-Glimmer-30B-GGUF:Q4_K_M` in the completion.
Require the revision during discovery and the exact returned name afterward.
Neither is a cryptographic attestation of the provider.

## Prepare a live run

1. Select a [compatible image by digest](../examples/README.md). The
   [recorded demo build](../deploy/container/worker-image.json) predates
   the current isolation changes. Qualify your own build separately.
   The recorded build passed local rejection, cancellation and deadline
   checks. An isolated local container joined an ephemeral Mesh client and
   began the model download before the live trial.
2. Build the CLI and plugin as described in the [README](../README.md).
   From [the inert plan](v0-plan.template.json), set both `model` and `tier` to
   `glimmer-30b`, set `disk_gb` to 64–128, and use the new worker digest.
   Use [token-only v0](V0_TOKEN_JOIN.md) with an isolated passive client.
   The provider can inspect the token and prompts. Keep the plan, target and
   join files private. Reconcile prior liabilities and set a fresh all-in cap
   within the available prepaid balance. The desktop accepts at most $5 per
   session. Leave enough time and funds for download, cleanup and contingency.
3. Use the read-only command below with the operator-selected account and file.
   No offer is guaranteed. The profile requires a single verified RTX 3090,
   at least 24,000 MiB GPU and 32,000 MiB host RAM, CUDA 12.8 driver support
   and at least 500 Mbps download. The advertised compute ceiling is $0.40/h.
   The transfer rate ceiling is $0.004/GB. Budgeting reserves 64 GB of
   traffic in addition to compute, storage, cleanup and contingency.

```sh
m8s prototype vast-preflight --credential-file "$SELECTED_ENV" --account "$ACCOUNT_ID" --disk-gb 64 --model glimmer-30b
```

4. Set `M8S_CLI`, `M8S_PLUGIN` and `M8S_V0_PLAN` to the canonical absolute
   paths, and set `M8S_GLIMMER=1` in m8s-app. Use the desktop's **Start GPU** once. The plugin reads the model from
   the plan and rechecks the selected machine when quoting and launching.
   Verify one remote peer, the expected completion alias, a completed
   canary and two actual Goose chat turns. Record load time and per-turn
   latency. Token mode never claims an owner certificate.
5. Choose **End session** and wait for provider-confirmed removal. Independently
   inspect both inventories, retain the accounting ledger and reconcile charges.
   Never reuse a consumed attempt. If removal remains uncertain, follow the
   exact-resource recovery procedure in the [Vast guide](../crates/m8s-provider/src/vast/README.md).
