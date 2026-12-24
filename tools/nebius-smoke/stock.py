"""Owner-side stock Mesh qualification. No Nebius credentials enter the worker."""
import base64
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import select
import stat
import struct
import subprocess
import tarfile
import time
import urllib.parse
import urllib.request

MODEL = "unsloth/Qwen3.8-27B-GGUF@4ca720788d1e01f1bff70c033e0d0028fd02e502"
FILE = MODEL + "/Qwen3.8-27B-UD-Q4_K_M.gguf"
ALIAS = MODEL + ":UD-Q4_K_M"
SERVED = "local-gguf/sha256-7756e8943d5ec98b1cd76895d33d20b8c8bf7609a71540fc9b6fa512bdedd0de"
IMAGE = r"ghcr\.io/mesh-llm/[a-z0-9_-]+@sha256:[0-9a-f]{64}"
LOCAL = r"sha256:[0-9a-f]{64}"
VM = r"computeinstance-[A-Za-z0-9-]{1,112}"


def require(ok):
    if not ok:
        raise ValueError("Nebius stock qualification refused")


def private(path):
    path = Path(path)
    require(path.is_absolute() and path.resolve() == path)
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as f:
        m = os.fstat(f.fileno())
        require(stat.S_ISREG(m.st_mode) and m.st_uid == os.getuid()
                and m.st_nlink == 1 and not m.st_mode & 0o077)
        data = f.read(32769)
        require(len(data) <= 32768)
        return data


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        raise ValueError("redirect refused")


def local(port, path, body=None):
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    payload = json.dumps(body).encode() if body else None
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=payload,
                                 headers={"Content-Type": "application/json"})
    with opener.open(req, timeout=60 if body else 3) as response:
        data = response.read(1048577)
        require(response.status == 200 and len(data) <= 1048576)
        return json.loads(data)


def check(target, worker=None):
    status = local(target["console_port"], "/api/status")
    require(status["is_host"] is False and status["node_id"] == target["node_id"]
            and status["mesh_id"] == target["mesh_id"])
    peers = status["peers"]
    require(type(peers) is list)
    if not peers:
        return False
    require(worker and len(peers) == 1 and worker != target["node_id"]
            and peers[0].get("id", peers[0].get("node_id")) == worker)
    return True


def prepare(path, image):
    require(re.fullmatch(IMAGE, image) or re.fullmatch(LOCAL, image))
    target = json.loads(private(path))
    require(set(target) == {"schema", "admission", "join_file", "node_id", "mesh_id",
                            "api_port", "console_port"})
    require(target["schema"] == "m8s.token-target/v0"
            and target["admission"] == "token-only-provider-trusted"
            and re.fullmatch(r"[0-9a-f]{10}|[0-9a-f]{64}", target["node_id"])
            and re.fullmatch(r"[0-9a-f]{16}|[0-9a-f]{32}|[0-9a-f]{64}", target["mesh_id"]))
    for key in ("api_port", "console_port"):
        require(type(target[key]) is int and 0 < target[key] <= 65535)
    token = private(target["join_file"]).rstrip(b"\r\n")
    require(0 < len(token) <= 16384 and all(33 <= b <= 126 for b in token))
    check(target)
    require(local(target["api_port"], "/v1/models")["data"] == [])
    return target, token


def public_key(key):
    require(re.fullmatch(r"ssh-ed25519 [A-Za-z0-9+/]{68}", key))
    raw = base64.b64decode(key.split()[1], validate=True)
    require(raw.startswith(b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20"))
    return key


def archive_digest(path, image):
    path = Path(path)
    require(path.is_absolute() and path.resolve() == path and re.fullmatch(LOCAL, image))
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as f:
        m = os.fstat(f.fileno())
        require(stat.S_ISREG(m.st_mode) and m.st_uid == os.getuid() and not m.st_mode & 0o077
                and m.st_nlink == 1 and 0 < m.st_size <= 4 * 1024**3)
        with tarfile.open(fileobj=f, mode="r:") as tar:
            members = tar.getmembers()
            require(len(members) <= 128 and all(x.isfile() or x.isdir() for x in members))
            manifest = tar.getmember("manifest.json")
            require(manifest.size < 65536)
            entries = json.load(tar.extractfile(manifest))
            require(len(entries) == 1 and entries[0]["Config"] == "blobs/sha256/" + image[7:])
            config = tar.getmember(entries[0]["Config"])
            require(config.size < 1048576)
            raw = tar.extractfile(config).read()
            require(hashlib.sha256(raw).hexdigest() == image[7:])
            meta = json.loads(raw)
            require(meta["os"] == "linux" and meta["architecture"] == "amd64"
                    and meta["config"]["Cmd"] == ["serve-nebius"])
        f.seek(0)
        digest = hashlib.sha256()
        for block in iter(lambda: f.read(1024**2), b""):
            digest.update(block)
        return digest.hexdigest()


def receiver(plan, pub):
    # A fresh unprivileged account can write one bounded file. Only the root
    # boot script checks the previously committed hash and calls Docker.
    digest = plan["archive_sha256"]
    require(re.fullmatch("[0-9a-f]{64}", digest))
    require(re.fullmatch(LOCAL, plan["worker_image"]))
    return f"""useradd -M -d /opt/m8s-in -s /bin/sh -p '*' m8supload
install -d -m 700 -o m8supload /opt/m8s-in
install -d -m 755 /run/sshd
ssh-keygen -q -t ed25519 -N '' -f /run/m8s-host
echo 'restrict,command="/opt/receive-image" {pub}' >/run/m8s-upload-key
chmod 444 /run/m8s-upload-key
cat >/opt/receive-image <<'RECEIVE'
#!/bin/bash
set -euo pipefail
umask 077
cd /opt/m8s-in
mkdir once
head -c 4294967297 >once/archive
mv once/archive once/ready
RECEIVE
chmod 555 /opt/receive-image
cat >/run/m8s-upload.conf <<'CONFIG'
Port 2223
HostKey /run/m8s-host
PidFile /run/m8s-upload.pid
AuthorizedKeysFile /run/m8s-upload-key
AllowUsers m8supload
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
DisableForwarding yes
PermitTTY no
ForceCommand /opt/receive-image
CONFIG
/usr/sbin/sshd -f /run/m8s-upload.conf
key=$(cut -d' ' -f1-2 /run/m8s-host.pub)
echo "M8S_UPLOAD {plan['owner']} $vm {plan['worker_image']} $key" >/dev/ttyS0
timeout 600 bash -c 'until test -f /opt/m8s-in/once/ready; do sleep 1; done'
kill "$(cat /run/m8s-upload.pid)"
rm -f /run/m8s-upload-key /run/m8s-host
cd /opt/m8s-in/once
echo '{digest}  ready' | sha256sum -c -
docker load -i ready
rm ready
docker image inspect {plan['worker_image']} >/dev/null"""


def cloud(plan, directory):
    key = directory / "provision-key"
    subprocess.run(["/usr/bin/ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)],
                   check=True, capture_output=True, timeout=10)
    pub = public_key(" ".join(key.with_suffix(".pub").read_text().split()[:2]))
    image, owner = plan["worker_image"], plan["owner"]
    require(re.fullmatch(r"m8s-smoke-[a-f0-9]{24}", owner))
    if "archive_sha256" in plan:
        delivery = receiver(plan, pub)
    else:
        require(re.fullmatch(IMAGE, image))
        delivery = f"timeout 420 docker pull {image}"
    script = f"""#!/bin/bash
set -euo pipefail
systemd-run --unit=m8s-stop --on-active=18m /sbin/poweroff
vm=$(curl -fsS --noproxy '*' --max-time 5 -H 'Metadata: true' http://metadata.nebius.internal/v1/instance-data/id)
[[ "$vm" =~ ^computeinstance-[a-zA-Z0-9-]+$ ]]
[[ $(nvidia-smi --query-gpu=name --format=csv,noheader) == *B300* ]]
{delivery}
docker run -d --name m8s --gpus all -p 2222:2222 -p 40100:40100/udp \\
  -e CONTAINER_ID="$vm" -e M8S_PROVISION_SSH_KEY='{pub}' {image} serve-nebius
host=$(timeout 60 docker logs -f m8s 2>/dev/null | grep -m1 '^M8S_PROVISION_HOST_KEY_V1 ' || true)
[[ -n "$host" ]]
echo "M8S_STOCK {owner} $vm {image} $host" >/dev/ttyS0
# Require substantial GPU residency by a process in this exact container.
while docker inspect -f '{{{{.State.Running}}}}' m8s | grep -qx true; do
  pids=$(docker top m8s -eo pid | awk 'NR > 1 {{print $1}}')
  while read -r pid mib; do
    if [[ "$mib" =~ ^[0-9]+$ ]] && ((mib >= 8192)) && grep -qx "$pid" <<<"$pids"; then
      echo "M8S_GPU {owner} $vm {image} resident" >/dev/ttyS0
      exit 0
    fi
  done < <(nvidia-smi --query-compute-apps=pid,used_memory --format=csv,noheader,nounits | tr -d ',')
  sleep 2
done
"""
    return "#cloud-config\n" + json.dumps({"ssh_pwauth": False, "disable_root": True,
        "write_files": [{"path": "/opt/m8s.sh", "permissions": "0500", "content": script}],
        "runcmd": [["bash", "/opt/m8s.sh"]]})


def serial_lines(client, plan, vm, logs, prefix):
    query = '{__bucket__="sp_serial"} |= "' + plan["owner"] + '"'
    params = urllib.parse.urlencode({"query": query, "start": plan["started_at"] * 10**9,
                                    "end": int(time.time()) * 10**9, "limit": 100})
    data = client.call("/projects/" + plan["project"] + "/loki/api/v1/query_range?" + params,
                       origin=logs)["data"]
    for stream in data["result"]:
        for _, line in stream["values"]:
            if line.startswith("{"):
                line = json.loads(line).get("message", "")
            if line.startswith(prefix):
                labels = stream["stream"]
                require(vm in (labels.get("instance_id"), labels.get("resource_id")))
                yield line[len(prefix):].strip()


def host_key(client, plan, vm, logs, upload=False):
    prefix = f'M8S_STOCK {plan["owner"]} {vm} {plan["worker_image"]} M8S_PROVISION_HOST_KEY_V1 '
    if upload:
        prefix = f'M8S_UPLOAD {plan["owner"]} {vm} {plan["worker_image"]} '
    keys = {public_key(line) for line in serial_lines(client, plan, vm, logs, prefix)}
    require(len(keys) <= 1)
    return next(iter(keys), None)


def gpu_resident(client, plan, vm, logs):
    prefix = f'M8S_GPU {plan["owner"]} {vm} {plan["worker_image"]} '
    return "resident" in serial_lines(client, plan, vm, logs, prefix)


def canary(target, worker, child, deadline):
    while time.time() < deadline - 65:
        require(child.poll() is None)
        if check(target, worker):
            models = local(target["api_port"], "/v1/models")["data"]
            matches = [m["id"] for m in models if m["id"] in (ALIAS, SERVED)]
            if matches:
                require(check(target, worker))
                answer = local(target["api_port"], "/v1/chat/completions", {
                    "model": matches[0], "stream": False, "max_tokens": 48,
                    "chat_template_kwargs": {"enable_thinking": False},
                    "messages": [{"role": "user", "content": "Explain a mesh network in one sentence."}]})
                require(answer.get("error") is None and answer["model"] == SERVED
                        and len(answer["choices"]) == 1)
                choice = answer["choices"][0]
                require(type(choice["index"]) is int and choice["index"] == 0
                        and choice["finish_reason"] in ("stop", "length")
                        and choice["message"]["role"] == "assistant"
                        and type(choice["message"]["content"]) is str and choice["message"]["content"].strip()
                        and len(choice["message"]["content"].encode()) <= 32768)
                require(check(target, worker) and child.poll() is None and time.time() < deadline)
                return matches[0]
        time.sleep(2)
    raise TimeoutError()


def ssh(plan, directory, row, host, upload=False):
    vm = row["metadata"]["id"]
    require(re.fullmatch(VM, vm) and row["status"]["state"] == "RUNNING")
    require(row["metadata"]["parentId"] == plan["project"]
            and row["metadata"]["labels"]["m8s-owner"] == plan["owner"]
            and row["spec"]["resources"]["platform"] == plan["platform"]
            and row["spec"]["resources"]["preset"] == plan["preset"])
    interfaces = row["status"]["networkInterfaces"]
    require(len(interfaces) == 1)
    ip = ipaddress.IPv4Address(interfaces[0]["publicIpAddress"]["address"].split("/")[0])
    require(ip.is_global and not ip.is_multicast)
    port, user, action = ("2223", "m8supload", "upload") if upload else ("2222", "m8s", "join-v0")
    known = directory / ("upload_hosts" if upload else "known_hosts")
    with known.open("x") as f:
        f.write(f"[{ip}]:{port} {public_key(host)}\n")
    return ["/usr/bin/ssh", "-F", "/dev/null", "-T", "-oBatchMode=yes", "-oIdentitiesOnly=yes",
           "-oIdentityAgent=none", "-oStrictHostKeyChecking=yes", "-oGlobalKnownHostsFile=/dev/null",
           "-oUserKnownHostsFile=" + str(known), "-oConnectTimeout=10", "-oServerAliveInterval=10",
           "-i", str(directory / "provision-key"), "-p", port, user + "@" + str(ip), action]


def transfer(plan, directory, row, host, path):
    cmd = ssh(plan, directory, row, host, upload=True)
    remaining = int(plan["deadline"] - time.time() - 300)
    require(remaining > 0)
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW), "rb") as f:
        digest = hashlib.sha256()
        for block in iter(lambda: f.read(1024**2), b""):
            digest.update(block)
        require(digest.hexdigest() == plan["archive_sha256"])
        f.seek(0)
        subprocess.run(cmd, stdin=f, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                       check=True, timeout=min(remaining, 580))


def join(plan, directory, target, token, row, host):
    vm = row["metadata"]["id"]
    cmd = ssh(plan, directory, row, host)
    check(target)
    require(local(target["api_port"], "/v1/models")["data"] == [])
    deadline = plan["deadline"] - 150
    remaining = int(deadline - time.time())
    require(65 < remaining <= 1200)
    config = json.dumps({"schema": "m8s.token-join/v0", "instance_id": vm,
        "image_sha256": plan["worker_image"].split(":")[-1], "model": FILE,
        "mesh_id": target["mesh_id"], "lifetime_seconds": remaining}).encode()
    frame = b"M8S-TOKEN-JOIN-V0\n" + struct.pack(">I", len(config)) + config + struct.pack(">I", len(token)) + token
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, bufsize=0) as child:
        try:
            pending = memoryview(frame)
            while pending:
                written = child.stdin.write(pending)
                require(written)
                pending = pending[written:]
            child.stdin.close()
            raw = bytearray()
            while not raw.endswith(b"\n"):
                require(len(raw) < 1024 and select.select([child.stdout], [], [], max(0, deadline-time.time()))[0])
                part = child.stdout.read(1024)
                require(part)
                raw.extend(part)
            ack = json.loads(raw)
            worker = ack["node_id"]
            require(ack["schema"] == "m8s.token-worker/v0" and ack["certificate_verified"] is False
                    and ack["mesh_id"] == target["mesh_id"] and re.fullmatch(r"[a-f0-9]{10}|[a-f0-9]{64}", worker))
            discovered = canary(target, worker, child, deadline)
            return {"schema": "m8s.nebius-token-inference/v0", "success": True, "instance_id": vm,
                    "node_id": worker, "mesh_id": target["mesh_id"], "model": SERVED,
                    "discovered": discovered, "certificate_verified": False, "image": plan["worker_image"]}
        finally:
            if child.poll() is None:
                child.kill()
