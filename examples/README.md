# Bring your own worker

Set the private launch plan's `image` to a registry reference pinned by
SHA-256. The plugin copies it into the quote and checks the plan again at
launch. A tool caller cannot substitute another image. The digest identifies
the bytes you chose. You still need to trust the publisher and qualify the build.

| Example | What to use it for |
| --- | --- |
| [CUDA worker](cuda-worker/Dockerfile) | Build a stock Mesh 0.81 worker with a separate CUDA 12 Skippy runtime. |
| [Custom worker](custom-worker/README.md) | Adapt an existing image to the token-only provisioning protocol. |
| [Glimmer 30B](glimmer-30b/profile.json) | Request a single RTX 3090 with 64 GB disk. See [Glimmer setup](../docs/GLIMMER.md). |
| [Qwen 27B](qwen-27b/profile.json) | Use the Qwen3.8 token-only profile with 80 GB disk. See [v0 setup](../docs/V0_TOKEN_JOIN.md). |

## Make a plan offline

From the repository root, set `WORKER_IMAGE` to your qualified reference
(`registry.example/team/worker@sha256:<64 hex digits>`). Choose one profile.
This example requires jq and writes a new file outside the checkout.

```sh
profile=examples/glimmer-30b/profile.json
plan=$(mktemp)
jq -s --arg image "${WORKER_IMAGE:?set a digest-pinned reference}" \
  '.[0] + .[1] + {image: $image}' docs/v0-plan.template.json "$profile" > "$plan"
export M8S_V0_PLAN="$plan"
```

This is an inert template. The account, private paths, owner and request IDs,
reconciled liabilities and budget still need operator input. Follow the
[v0 runbook](../docs/V0_TOKEN_JOIN.md) before use. Keep the plan private.
Changing the image does not add new model profiles or grant certified admission.

## Build the CUDA example

Run `deploy/container/build-worker /absolute/path/to/release-cache` with
GitHub CLI and Docker installed. The helper stages the Dockerfile, three
supervisor scripts and two public archives. It builds the local tag
`m8s-worker:mesh-0.81.0-cuda12`. Use the registry manifest digest after
publishing your build. A local tag or Docker image ID cannot identify a rental.

The [recorded demo image](../deploy/container/worker-image.json) predates
the [current isolation requirements](../deploy/container/README.md#worker-isolation).
A rebuild needs fresh qualification. Never copy an earlier digest or its
qualification claims onto a new build.
