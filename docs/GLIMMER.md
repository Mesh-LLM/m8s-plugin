# Muse Glimmer 30B on one RTX 3090

**Experimental.** The [recorded Qwen run](V0_ACCEPTANCE.md) used Blackwell.
Glimmer still needs measured Metal and Ampere runs, an SM86 stock worker digest,
a live plugin handshake and a provider removal receipt.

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
The 48 GB M4 Pro and 24 GB RTX 3090 have enough nominal memory for the
weights. Measure actual usable memory, KV cache and compute buffers on each
host. Vision, speculative decoding and long context are outside this test.

## Mesh upgrade decision

The plugin SDK and stock build are pinned to Mesh 0.78.0 at `28094433`.
[Mesh 0.81.0](https://github.com/Mesh-LLM/mesh-llm/releases/tag/v0.81.0)
moves Skippy out of the repository and raises the plugin rmcp requirement
to 3.4. The standalone plugin already locks rmcp 3.8.0. The desktop uses a
separate lockfile for Goose. Keep those dependency trees separate.

`scripts/check-mesh-upgrade` tests the release commit in a temporary plugin
workspace. It leaves candidate lock and manifest files under
`plugin/target/sdk-candidate` on success. Before updating the source pin, check
the manifest and run the host handshake and MCP status test in [the validation
notes](V0_VALIDATION.md). Requalify the stock builder against external Skippy,
native ABI, model alias, join file, status and cancellation behavior independently.
Changing the plugin SDK alone cannot make a Blackwell image serve on Ampere.

## Prepare a live run

1. Follow the [worker recipe](../deploy/container/README.md). For the stock
   **builder** add `--build-arg M8S_CUDA_ARCH=86`. Verify SM86 in the resulting
   runtime manifest. Package the full stock product and updated provisioning
   scripts, test the worker locally and pin the qualified immutable digest.
   The two published SM120 images are refused for Glimmer. A different digest
   alone does not prove compatibility.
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
   paths. Use the desktop's **Start GPU** once. The plugin reads the model from
   the plan and rechecks the selected machine when quoting and launching.
   Verify one remote peer, the exact native response identity, a completed
   canary and two actual Goose chat turns. Record load time and per-turn
   latency. Token mode never claims an owner certificate.
5. Choose **End session** and wait for provider-confirmed removal. Independently
   inspect both inventories, retain the accounting ledger and reconcile charges.
   Never reuse a consumed attempt. If removal remains uncertain, follow the
   exact-resource recovery procedure in the [Vast guide](../crates/m8s-provider/src/vast/README.md).
