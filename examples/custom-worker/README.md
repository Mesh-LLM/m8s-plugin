# Custom token-only worker

Start with the [CUDA Dockerfile](../cuda-worker/Dockerfile) or adapt your own
Linux amd64 image. Preserve the entrypoint and the runtime paths expected by
[the supervisor](../../deploy/container/token_provision.py). To try a different
base, edit the final stage in your checkout and run the
[staged build](../README.md#build-the-cuda-example). Keep the build context
free of credentials, private plans, join files and model caches.

Before using a custom digest, check the following.

1. Verify the provider can pull the exact manifest without registry credentials.
   Check GPU architecture, driver, disk and download costs for your profile.
2. Expose only SSH on TCP 2222 and Mesh on UDP 40100. Preserve the restricted
   launch key, host-key verification and [worker isolation](../../deploy/container/README.md#worker-isolation).
3. Accept the single token join over SSH stdin, keep the join file private,
   and support read-only [status polling](../../deploy/container/token_status.py).
   Exercise rejection, cancellation, deadline and shutdown paths.
4. Test an isolated join with the pinned model. Check discovery, the actual
   completion and cleanup independently. A running container proves none of these.

The worker receives a mesh token and can see prompts. Use an isolated mesh
and a trusted provider. The certified prototype uses a separate protocol.
