# Stock Mesh with separately distributed Skippy. No model or provider state.
FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09 AS unpack
COPY mesh-llm-x86_64-unknown-linux-gnu-cuda-12.tar.gz skippy-v0.80.13-linux-x86_64-cuda12.tar.gz /tmp/
RUN cd /tmp && echo "f6fab93db43efab0c9cead1928cfd6c0c97af47b57764cfe0fa872112c525eb2  mesh-llm-x86_64-unknown-linux-gnu-cuda-12.tar.gz" | sha256sum -c - \
    && echo "4132e5306f8365c650718779cb75ea3bddc2fbaa0735e61e4c887eb48c017de5  skippy-v0.80.13-linux-x86_64-cuda12.tar.gz" | sha256sum -c - \
    && mkdir -p /opt/mesh \
    && tar -xzf mesh-llm-x86_64-unknown-linux-gnu-cuda-12.tar.gz --strip-components=1 -C /opt/mesh \
    && mkdir -p /opt/skippy && tar -xzf skippy-v0.80.13-linux-x86_64-cuda12.tar.gz -C /opt/skippy ./native-runtimes ./LICENSE
FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09
ENV NVIDIA_VISIBLE_DEVICES=all NVIDIA_DRIVER_CAPABILITIES=compute,utility
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libgomp1 libdbus-1-3 openssh-server python3 tini \
    && rm -f /etc/ssh/ssh_host_* && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 65532 m8s \
    && useradd --uid 65532 --gid 65532 --no-create-home --home-dir /var/lib/m8s --shell /bin/sh --password '*' m8s \
    && mkdir -p /run/sshd
COPY --from=unpack /opt /opt
COPY --chmod=0555 vast_provision.py token_provision.py token_status.py /usr/local/lib/m8s/
EXPOSE 2222/tcp 40100/udp
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/bin/python3", "-I", "/usr/local/lib/m8s/token_provision.py", "serve"]
