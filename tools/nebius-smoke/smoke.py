#!/usr/bin/env python3
"""One explicit Nebius GPU smoke attempt. No ambient credentials or create retries."""
from contextlib import contextmanager
import argparse
import base64
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

API = "https://api.nebius.cloud"
AUTH = "https://auth.eu.nebius.com/oauth2/token/exchange"
LOGS = "https://read.logging.api.nebius.cloud"
MARKER = "M8S_NEBIUS_GPU_SMOKE_V1 "
MODEL = "HuggingFaceTB/SmolLM2-135M-Instruct"
REVISION = "12fd25f77366fa6b3b4b768ec3050bf629380bac"


class Refused(Exception):
    pass


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        raise Refused("redirect refused")


def component(value):
    if value in (".", "..") or not isinstance(value, str) or not re.fullmatch(r"[a-zA-Z0-9._-]{1,128}", value):
        raise Refused("invalid identifier")
    return value


def write(path, value):
    # A crashed writer must not reserve the next retry's temporary name.
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix="." + path.name + ".")
    try:
        with os.fdopen(fd, "w") as f:
            json.dump(value, f, sort_keys=True)
            f.flush()
            os.fsync(f.fileno())
        os.replace(tmp, path)
    except BaseException:
        Path(tmp).unlink(missing_ok=True)
        raise
    fd = os.open(path.parent, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


class Client:
    def __init__(self, plan):
        self.plan = plan
        self.token = None
        self.expires = 0
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())

    def raw(self, url, method="GET", data=None, headers=None):
        if urllib.parse.urlparse(url).scheme != "https":
            raise Refused("HTTPS required")
        if urllib.parse.urlparse(url).netloc not in {
            urllib.parse.urlparse(x).netloc for x in [API, AUTH, LOGS]
        }:
            raise Refused("unexpected API origin")
        h = {"User-Agent": "curl/8.7.1", "Accept": "application/json"}
        h.update(headers or {})
        try:
            with self.opener.open(urllib.request.Request(url, data=data, method=method, headers=h), timeout=20) as f:
                body = f.read(8 * 1024 * 1024 + 1)
                if len(body) > 8 * 1024 * 1024:
                    raise Refused("oversized provider response")
                value = json.loads(body)
                if not isinstance(value, dict):
                    raise Refused("invalid provider envelope")
                return value
        except urllib.error.HTTPError as e:
            # Never print raw provider replies, headers, URLs, tokens, or causes.
            raise Refused("provider HTTP " + str(e.code)) from None
        except (OSError, ValueError):
            raise Refused("provider outcome unavailable or uncertain") from None

    def authenticate(self):
        if self.token and time.time() < self.expires:
            return
        key = Path(self.plan["private_key"])
        m = key.lstat()
        if not stat.S_ISREG(m.st_mode) or m.st_uid != os.getuid() or m.st_nlink != 1 or m.st_mode & 0o077:
            raise Refused("selected credential must be a private regular file")
        def b64(data):
            return base64.urlsafe_b64encode(data).rstrip(b"=")
        now = int(time.time())
        head = b64(json.dumps({"alg": "RS256", "typ": "JWT", "kid": self.plan["key_id"]}).encode())
        body = b64(json.dumps({"iss": self.plan["service_account"], "sub": self.plan["service_account"],
                               "iat": now, "exp": now + 300}).encode())
        payload = head + b"." + body
        signed = subprocess.run(["openssl", "dgst", "-sha256", "-sign", str(key)],
                                input=payload, capture_output=True, timeout=10)
        if signed.returncode:
            raise Refused("credential signing failed")
        jwt = (payload + b"." + b64(signed.stdout)).decode()
        data = urllib.parse.urlencode({"grant_type": "urn:ietf:params:oauth:grant-type:token-exchange",
            "requested_token_type": "urn:ietf:params:oauth:token-type:access_token",
            "subject_token": jwt, "subject_token_type": "urn:ietf:params:oauth:token-type:jwt"}).encode()
        value = self.raw(AUTH, "POST", data, {"Content-Type": "application/x-www-form-urlencoded"})
        self.token = value["access_token"]
        self.expires = now + min(int(value.get("expires_in", 300)), 3600) - 30

    def call(self, path, method="GET", body=None, origin=API):
        self.authenticate()
        data = json.dumps(body).encode() if body is not None else None
        return self.raw(origin + path, method, data,
                        {"Authorization": "Bearer " + self.token, "Content-Type": "application/json"})

    def inventory(self, kind, *, catalog_parent=None):
        prefix = "/vpc/v1/" if kind == "allocations" else "/compute/v1/"
        # Regional List defaults to a single region. An absence decision
        # needs every region even if a particular preset has only one.
        route = prefix + kind
        if kind in ("instances", "disks", "allocations"):
            route += "/list-aggregated"
        page = ""
        seen, ids, rows = set(), set(), []
        for _ in range(100):
            query = {"parentId": self.plan["project"], "pageSize": 100}
            if page:
                query["pageToken"] = page
            value = self.call(route + "?" + urllib.parse.urlencode(query))
            if set(value) - {"items", "nextPageToken"}:
                raise Refused("ambiguous inventory envelope")
            if not isinstance(value.get("items", []), list) or not isinstance(value.get("nextPageToken", ""), str):
                raise Refused("malformed inventory page")
            for row in value.get("items", []):
                md = row["metadata"]
                ident = component(md["id"])
                # The platform catalog belongs to the regional public image project.
                # The list request still selects the user's project.
                parent = self.plan["project"]
                if kind == "platforms" and catalog_parent:
                    parent = catalog_parent
                    if md.get("region") != self.plan["region"]:
                        raise Refused("unexpected platform region")
                if md["parentId"] != parent or ident in ids:
                    raise Refused("foreign or duplicate inventory row")
                ids.add(ident)
                rows.append(row)
            page = value.get("nextPageToken", "")
            if not page:
                return rows
            if page in seen:
                raise Refused("repeated inventory page")
            seen.add(page)
        raise Refused("incomplete inventory")


def owned(plan, row):
    md = row.get("metadata", {})
    return (md.get("parentId") == plan["project"]
            and md.get("labels", {}).get("m8s-owner") == plan["owner"])


def create_failed(operation):
    # A just-created VM can be STOPPED while create is still reconciling.
    # Only the terminal operation can declare provisioning failure.
    return "status" in operation and operation["status"].get("code", 0) != 0


@contextmanager
def submission_lock(directory):
    # Serialize only local transitions. Never hold this across provider I/O.
    with os.fdopen(os.open(directory / ".submission.lock",
                           os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600), "r+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def close_submission(plan, directory):
    with submission_lock(directory):
        intent = directory / "launch-intent.json"
        closed = directory / "submission-closed.json"
        if not closed.exists():
            write(closed, {"owner": plan["owner"]})
        if not intent.exists():
            return True
        record = json.loads(intent.read_text())
        if record.get("prepared") is not True and record.get("not_submitted") is not True:
            return False  # Includes legacy intents and lost responses.
        if record.get("owner") != plan["owner"] or (directory / "operation.json").exists():
            raise Refused("contradictory non-submission record")
        if record.pop("prepared", False):
            write(intent, dict(record, not_submitted=True))
        return True


def cleanup(client, plan, directory):
    """Only the reaper deletes. Acknowledgement never counts as absence."""
    known = {"instances": set(), "disks": set(), "allocations": set()}
    journal = directory / "cleanup-journal.json"
    if journal.exists():
        previous = json.loads(journal.read_text())
        known = {k: set(previous[k]) for k in known}
    settled = close_submission(plan, directory)
    operation_file = directory / "operation.json"
    if operation_file.exists():
        operation = json.loads(operation_file.read_text())
        op_id = component(operation["id"])
        current = client.call("/compute/v1/instances/operations/" + op_id)
        # A terminal failed operation still needs inventory reconciliation.
        if current.get("id") != op_id or (operation.get("resourceId") and
                current.get("resourceId") != operation["resourceId"]):
            raise Refused("unexpected operation identity")
        if current.get("resourceId"):
            known["instances"].add(component(current["resourceId"]))
        settled = isinstance(current.get("status"), dict)
    elif not settled:
        # Recover an uncertain create response, never resubmit it. Scope operation
        # discovery to the exact immutable owner/node labels in the original request.
        page = ""
        seen = set()
        for _ in range(100):
            query = {"parentId": plan["project"], "pageSize": 100}
            if page:
                query["pageToken"] = page
            response = client.call("/compute/v1/instances/list-operations-by-parent?" + urllib.parse.urlencode(query))
            for op in response.get("operations", response.get("items", [])):
                if owned(plan, op.get("request", {})):
                    write(operation_file, {k: op[k] for k in ["id", "resourceId", "status"] if k in op})
                    if op.get("resourceId"):
                        known["instances"].add(component(op["resourceId"]))
                    settled = isinstance(op.get("status"), dict)
                    break
            page = response.get("nextPageToken", "")
            if operation_file.exists() or not page:
                break
            if page in seen:
                raise Refused("incomplete operation inventory")
            seen.add(page)
    # Continue until explicit absence; a transient API error cannot discharge liability.
    for kind in ["instances", "disks", "allocations"]:
        rows = client.inventory(kind)
        exact = [row for row in rows if owned(plan, row)]
        if kind != "allocations" and len(exact) > 1:
            raise Refused("ambiguous owned inventory")
        for row in exact:
            ident = row["metadata"]["id"]
            if kind != "allocations" and known[kind] and ident not in known[kind]:
                raise Refused("label and resource identity disagree")
            known[kind].add(ident)
            if kind == "instances":
                for disk in row.get("status", {}).get("diskAttachments", []):
                    disk_id = disk.get("id", disk.get("diskId"))
                    if disk_id:
                        known["disks"].add(component(disk_id))
                for interface in row.get("status", {}).get("networkInterfaces", []):
                    for field in ["ipAddress", "publicIpAddress"]:
                        allocation = interface.get(field, {}).get("allocationId")
                        if allocation:
                            known["allocations"].add(component(allocation))
            write(journal, {k: sorted(v) for k, v in known.items()})
            # Dynamic IPs and managed disks follow instance deletion. Orphan disks
            # are deleted only with exact owner labels; unrelated resources stay untouched.
            if kind != "allocations":
                prefix = "/compute/v1/" + kind + "/" + component(ident)
                client.call(prefix, "DELETE")
    if not settled:
        # A complete empty snapshot cannot resolve an in-flight/invisible CREATE.
        return False
    # A second complete independent inventory, after acknowledgements.
    for kind in known:
        rows = client.inventory(kind)
        ids = {row["metadata"]["id"] for row in rows}
        # Stock runs start with an empty project. Dynamic IPs can be unlabelled
        # even if the VM disappeared before its attachments became observable.
        if plan.get("worker_image") and rows:
            return False
        if kind == "allocations" and ids - baseline_allocations(directory):
            # Never delete by set difference. Retain liability until any
            # unlabelled allocation missing from the initial snapshot clears.
            return False
        if any(owned(plan, row) for row in rows) or ids & known[kind]:
            return False
    write(directory / "cleanup-evidence.json", {
        "schema": "m8s.nebius-smoke-cleanup/v1", "owner": plan["owner"],
        "provider_confirmed_absent": True, "observed_at": int(time.time()),
        "exact_resources": {k: sorted(v) for k, v in known.items()},
    })
    return True


def cancelled(plan):
    return "control_directory" in plan and (Path(plan["control_directory"]) / "down-requested").exists()


def baseline_allocations(directory):
    path = directory / "baseline.json"
    if not path.exists():
        return set()
    ids = json.loads(path.read_text())["allocations"]
    if not isinstance(ids, list):
        raise Refused("invalid allocation baseline")
    return {component(ident) for ident in ids}


def reaper(directory, *, recover=False, control=None, quote_id=None):
    if (not directory.is_absolute() or directory.resolve() != directory or
            directory.stat().st_uid != os.getuid() or directory.stat().st_mode & 0o077):
        raise Refused("private canonical attempt directory required")
    # A second Remove or a restart racing a healthy worker must not create
    # two writers of the journal, or two independent deletion loops.
    with os.fdopen(os.open(directory / ".reaper.lock",
                           os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600), "r+") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            if recover:
                return
            raise Refused("cleanup worker already active")
        if (directory / "cleanup-evidence.json").exists():
            return
        raw = (directory / "plan.json").read_bytes()
        plan = json.loads(raw)
        digest = hashlib.sha256(raw).hexdigest()
        ready = directory / "reaper-ready.json"
        intent = directory / "launch-intent.json"
        if recover or ready.exists() or intent.exists():
            # Only a plan acknowledged before CREATE can be resumed. The
            # original receipt remains immutable, including the deadline.
            armed = json.loads(ready.read_text())
            if (armed.get("plan_sha256") != digest or armed.get("owner") != plan["owner"]
                    or armed.get("deadline") != plan["deadline"]
                    or json.loads(intent.read_text()).get("owner") != plan["owner"]):
                raise Refused("cleanup recovery identity mismatch")
            if control is not None and (plan.get("control_directory") != control or
                    plan.get("operator_quote") != quote_id or not cancelled(plan)):
                raise Refused("cleanup recovery control mismatch")
        else:
            client = Client(plan)
            client.authenticate()
            for kind in ("instances", "disks", "allocations"):
                rows = client.inventory(kind)
                expected = (baseline_allocations(directory)
                            if kind == "allocations" and not plan.get("worker_image") else set())
                if {row["metadata"]["id"] for row in rows} != expected:
                    raise Refused("inventory changed while arming cleanup")
            write(ready, {"owner": plan["owner"], "deadline": plan["deadline"],
                          "pid": os.getpid(), "plan_sha256": digest})
        reap_until_absent(Client(plan), plan, directory)


def reap_until_absent(client, plan, directory):
    while not (directory / "cleanup-requested.json").exists() and time.time() < plan["deadline"]:
        # No independent early exit before intent. A cancellation racing
        # CREATE must never make the reaper certify pre-CREATE emptiness.
        if cancelled(plan) and (directory / "operation.json").exists():
            break
        time.sleep(1)
    while True:
        try:
            if cleanup(client, plan, directory):
                if plan.get("worker_image"):
                    (directory / "provision-key").unlink(missing_ok=True)
                return
        except Exception:
            # Uncertainty retains responsibility. No raw exceptions or credentials in logs.
            pass
        time.sleep(5)


def cloud_config(owner, guest):
    component(owner)
    script = """#!/bin/bash
set -euo pipefail
exec > >(tee -a /var/log/m8s-smoke.log /dev/ttyS0) 2>&1
echo M8S_NEBIUS_SMOKE_STAGE_PREPARING
# This stops local compute on runaway setup; exact deletion belongs to the owner reaper.
systemd-run --unit=m8s-smoke-deadline --on-active=18m /sbin/poweroff
nvidia-smi
export DEBIAN_FRONTEND=noninteractive
timeout 180 apt-get update -qq
timeout 180 apt-get install -y -qq python3-venv
python3 -m venv /opt/m8s-smoke/venv
timeout 480 /opt/m8s-smoke/venv/bin/pip install --disable-pip-version-check --only-binary=:all: torch==2.9.0 --index-url https://download.pytorch.org/whl/cu130
timeout 180 /opt/m8s-smoke/venv/bin/pip install --disable-pip-version-check --only-binary=:all: transformers==4.57.1
echo M8S_NEBIUS_SMOKE_STAGE_INFERENCE
export M8S_SMOKE_OWNER=OWNER_VALUE
timeout 180 /opt/m8s-smoke/venv/bin/python /opt/m8s-smoke/guest.py
""".replace("OWNER_VALUE", owner)
    value = {"ssh_pwauth": False, "disable_root": True, "write_files": [
        {"path": "/opt/m8s-smoke/guest.py", "permissions": "0444", "content": guest},
        {"path": "/opt/m8s-smoke/run.sh", "permissions": "0500", "content": script},
    ], "runcmd": [["bash", "-c", "/opt/m8s-smoke/run.sh || echo M8S_NEBIUS_SMOKE_SETUP_FAILED"]]}
    return "#cloud-config\n" + json.dumps(value)


def log_result(client, plan, start, instance):
    query = '{__bucket__="sp_serial"} |= "' + plan["owner"] + '"'
    params = {"query": query, "start": str(start * 1_000_000_000),
              "end": str(int(time.time()) * 1_000_000_000), "limit": "100", "direction": "backward"}
    value = client.call("/projects/" + plan["project"] + "/loki/api/v1/query_range?"
                        + urllib.parse.urlencode(params), origin=LOGS)
    for stream in value.get("data", {}).get("result", []):
        for _, line in stream.get("values", []):
            if MARKER not in line:
                continue
            # Nebius serial ingestion may wrap a line in a JSON log envelope.
            try:
                wrapper = json.loads(line)
                if isinstance(wrapper, dict):
                    line = wrapper.get("message", line)
            except ValueError:
                pass
            marker = line.find(MARKER)
            result, _ = json.JSONDecoder().raw_decode(line[marker + len(MARKER):])
            if result.get("owner") != plan["owner"]:
                continue
            if type(result.get("success")) is not bool:
                raise Refused("invalid smoke status")
            if result.get("success") and result.get("instance_id") != instance:
                raise Refused("serial result has wrong instance identity")
            if result.get("success") and (
                result.get("schema") != "m8s.nebius-gpu-smoke/v1" or
                result.get("model") != MODEL or result.get("revision") != REVISION or
                "B300" not in result.get("gpu", "") or
                not isinstance(result.get("completion"), str) or not result["completion"].strip() or
                type(result.get("generated_tokens")) is not int or
                not 1 <= result["generated_tokens"] <= 32 or
                result.get("ready") is not False or result.get("authenticated_m8s_routing") is not False
            ):
                raise Refused("invalid GPU smoke result")
            return result
    return None


# Fixed one-GPU profiles. Region, device, quota and price change together.
PROFILES = {
    "b300": ("us-north1", "gpu-b300-sxm", "1gpu-24vcpu-346gb", "compute.instance.gpu.b300", 9_500_000),
    "rtx6000-uk": ("uk-south2", "gpu-rtx6000-a", "1gpu-24vcpu-218gb", "compute.instance.gpu.rtx6000", 1_800_000),
    "rtx6000": ("us-central1", "gpu-rtx6000", "1gpu-24vcpu-218gb", "compute.instance.gpu.rtx6000", 1_800_000),
}


def make_plan(args):
    for value in [args.service_account, args.key_id, args.project, args.tenant, args.image, args.subnet]:
        component(value)
    profile = getattr(args, "profile", "b300")
    region, platform, preset, quota_name, _ = PROFILES[profile]
    start = int(time.time())
    plan = {"schema": "m8s.nebius-smoke-plan/v1", "owner": "m8s-smoke-" + secrets.token_hex(12),
        "project": args.project, "tenant": args.tenant, "region": region, "profile": profile, "gpu_quota": quota_name,
        "service_account": args.service_account, "key_id": args.key_id,
        "private_key": str(Path(args.private_key).absolute()), "image": args.image,
        "subnet": args.subnet, "started_at": start, "deadline": start + 1200,
        "platform": platform, "preset": preset, "disk_gib": 128}
    return plan


def preflight(client, plan):
    # Re-read project resources. A historical run is never a current quota check.
    for field, prefix in [("subnet", "/vpc/v1/subnets/"), ("image", "/compute/v1/images/")]:
        resource = client.call(prefix + component(plan[field]))
        md = resource["metadata"]
        if md["id"] != plan[field] or (field == "subnet" and md["parentId"] != plan["project"]):
            raise Refused("unexpected image or subnet")
        if resource.get("status", {}).get("state") != "READY" or md.get("region") != plan["region"]:
            raise Refused("image or subnet not ready in selected region")
    platforms = [row for row in client.inventory("platforms", catalog_parent=component(md["parentId"]))
                 if row["metadata"]["name"] == plan["platform"]]
    if len(platforms) != 1:
        raise Refused("selected platform unavailable")
    spec = platforms[0]["spec"]
    presets = [p for p in spec["presets"] if p["name"] == plan["preset"]]
    if (len(presets) != 1 or presets[0]["resources"].get("gpuCount") != 1
            or spec.get("gpuCountQuotaType") != plan["gpu_quota"]):
        raise Refused("single GPU preset or quota type unavailable")
    for name, needed in ((plan["gpu_quota"], 1), ("compute.instance.count", 1),
                         ("compute.disk.count", 1), ("compute.disk.size.network-ssd", 128 * 1024**3),
                         ("vpc.ipv4-address.public.count", 1)):
        quota_path = "/quotas/v1/quota-allowances/get-by-name?" + urllib.parse.urlencode({
            "parentId": plan["tenant"], "region": plan["region"], "name": name})
        quota = client.call(quota_path)
        qs, qt = quota.get("spec", {}), quota.get("status", {})
        usage = qt.get("usage", 0 if qt.get("usageState") == "USAGE_STATE_NOT_USED" else None)
        if (qt.get("state") != "STATE_ACTIVE" or qt.get("usageState") not in
                ["USAGE_STATE_USED", "USAGE_STATE_NOT_USED"] or
                not re.fullmatch("[0-9]+", str(usage)) or
                not re.fullmatch("[0-9]+", str(qs.get("limit"))) or
                int(qs["limit"]) - int(usage) < needed):
            raise Refused("active tenant allowance unavailable for " + name)
    baseline = {k: [i["metadata"]["id"] for i in client.inventory(k)]
                for k in ["instances", "disks", "allocations"]}
    if baseline["instances"] or baseline["disks"]:
        raise Refused("smoke requires initially empty project VM and disk inventories")
    return baseline


def quote(budget, additional, profile="b300"):
    # Reserve 20 minutes of compute plus 10 minutes for delayed teardown.
    # Network SSD USD 0.071/GiB per 730 hours. Round up in micro-USD.
    # The additional reserve includes this floor, plus operator-priced contingencies.
    hourly = PROFILES[profile][-1]
    compute = (hourly * 1800 + 3599) // 3600
    storage = (71_000 * 128 * 1800 + 730 * 3600 - 1) // (730 * 3600)
    if not storage <= additional <= budget <= 2**63 - 1 or compute + additional > budget:
        raise Refused("insufficient or invalid all-in authorization")
    return {"compute_hourly_micro_usd": hourly, "compute_reserve_micro_usd": compute,
            "storage_floor_in_additional_micro_usd": storage,
            "additional_reserve_micro_usd": additional, "authorized_micro_usd": budget,
            "runtime_seconds": 1200, "cleanup_reserve_seconds": 600, "storage_gib": 128,
            "final_billing": "unreconciled"}


def launch(args):
    plan = make_plan(args)
    client = Client(plan)
    if args.command == "preflight":
        baseline = preflight(client, plan)
        print(json.dumps({"authenticated": True, "inventory_counts": {k: len(v) for k, v in baseline.items()},
                          "gpu_quota_available": True, "paid_request_submitted": False}))
        return
    if args.command == "mesh":
        plan["worker_image"] = args.worker_image
        plan["schema"] = "m8s.nebius-stock-plan/v0"
        if args.worker_archive:
            plan["archive_sha256"] = stock.archive_digest(args.worker_archive, args.worker_image)
        elif not re.fullmatch(stock.IMAGE, args.worker_image):
            raise Refused("local worker image requires private archive")
        args.selection = stock.prepare(args.token_target, args.worker_image)
        if getattr(args, "control_directory", None):
            control = Path(args.control_directory)
            target = args.selection[0]
            if (not control.is_absolute() or control.resolve() != control or not control.is_dir()
                    or control.stat().st_uid != os.getuid() or control.stat().st_mode & 0o077
                    or target["node_id"] != args.expected_node or target["mesh_id"] != args.expected_mesh):
                raise Refused("invalid operator control or changed target")
            plan.update(control_directory=str(control), operator_quote=component(args.operator_quote),
                        target_node=target["node_id"], target_mesh=target["mesh_id"])
            if cancelled(plan):
                raise Refused("cancelled before launch")
    reserve = quote(args.budget_micro_usd, args.additional_micro_usd, plan["profile"])
    directory = Path(args.directory)
    if not directory.is_absolute() or directory.resolve() != directory:
        raise Refused("canonical absolute attempt directory required")
    parent = directory.parent.stat()
    if parent.st_uid != os.getuid() or parent.st_mode & 0o077:
        raise Refused("private attempt parent required")
    # Serialize approvals in this private run root. A crashed launcher leaves
    # an unresolved intent behind even if the project temporarily lists no VM.
    with os.fdopen(os.open(directory.parent / ".nebius.lock",
                           os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600), "r+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        for intent in directory.parent.glob("*/launch-intent.json"):
            evidence = intent.with_name("cleanup-evidence.json")
            if not evidence.exists():
                raise Refused("unresolved previous launch")
            receipt = json.loads(evidence.read_text())
            if (receipt.get("provider_confirmed_absent") is not True or
                    receipt.get("owner") != json.loads(intent.read_text())["owner"]):
                raise Refused("unconfirmed previous cleanup")
        baseline = preflight(client, plan)
        if args.command == "mesh" and baseline["allocations"]:
            raise Refused("stock qualification requires empty allocation inventory")
        try:
            attempt(args, directory, plan, client, baseline, reserve)
        finally:
            if args.command == "mesh" and directory.is_dir() and (directory / "plan.json").exists():
                if json.loads((directory / "plan.json").read_text()) == plan:
                    (directory / "provision-key").unlink(missing_ok=True)


def attempt(args, directory, plan, client, baseline, reserve):
    # One exclusive claim per authorization. Retain it even after successful cleanup.
    claim = directory.parent / ("authorization-" + component(args.authorization))
    claim.mkdir(mode=0o700, exist_ok=False)
    write(claim / "reservation.json", dict(reserve, owner=plan["owner"], directory=str(directory)))
    directory.mkdir(mode=0o700, exist_ok=False)
    fd = os.open(directory.parent, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    start = plan["started_at"]
    write(directory / "plan.json", plan)
    write(directory / "quote.json", reserve)
    write(directory / "baseline.json", baseline)
    mesh = args.command == "mesh"
    if mesh:
        target, token = args.selection
        cloud = stock.cloud(plan, directory)
        stock.check(target)
    # Copy the exact reviewed source, not any credentials, into the private attempt.
    source = globals().get("EMBEDDED_SOURCE") or Path(__file__).read_text()
    (directory / "reaper.py").write_text(source)
    os.chmod(directory / "reaper.py", 0o500)
    with (directory / "reaper.log").open("xb") as log:
        child = subprocess.Popen([sys.executable, "-I", str(directory / "reaper.py"), "reaper", "--directory", str(directory)],
            stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True, close_fds=True)
    wait = time.monotonic() + 40
    while not (directory / "reaper-ready.json").exists():
        if child.poll() is not None or time.monotonic() >= wait:
            raise Refused("independent cleanup could not be armed; no create submitted")
        time.sleep(0.25)
    ready = json.loads((directory / "reaper-ready.json").read_text())
    expected = hashlib.sha256((directory / "plan.json").read_bytes()).hexdigest()
    if ready.get("pid") != child.pid or ready.get("owner") != plan["owner"] or ready.get("deadline") != plan["deadline"] or ready.get("plan_sha256") != expected:
        raise Refused("cleanup receipt mismatch")
    guest = globals().get("EMBEDDED_GUEST") or Path(__file__).with_name("guest.py").read_text()
    labels = {"m8s-owner": plan["owner"], "m8s-node-uid": plan["owner"], "m8s-tier": "stock-v0" if mesh else "gpu-smoke", "m8s-version": "1"}
    body = {"metadata": {"parentId": args.project, "name": plan["owner"], "labels": labels},
        "spec": {"resources": {"platform": plan["platform"], "preset": plan["preset"]},
            "recoveryPolicy": "FAIL", "onDemand": {}, "bootDisk": {"attachMode": "READ_WRITE", "managedDisk": {
                "name": plan["owner"] + "-boot", "labels": labels,
                "spec": {"type": "NETWORK_SSD", "sizeGibibytes": "128", "sourceImageId": args.image}}},
            "networkInterfaces": [{"name": "eth0", "subnetId": args.subnet, "ipAddress": {}, "publicIpAddress": {}}],
            "cloudInitUserData": cloud if mesh else cloud_config(plan["owner"], guest)}}
    result = None
    failure = None
    try:
        if cancelled(plan) or time.time() + 300 >= plan["deadline"] or child.poll() is not None:
            raise Refused("cleanup window no longer available; no create submitted")
        if mesh:
            stock.check(target)
        # Durable intent before the only create submission. No retry, including HTTP errors.
        intent = {"owner": plan["owner"], "submitted_at": int(time.time()),
                  "request_sha256": hashlib.sha256(json.dumps(body, sort_keys=True).encode()).hexdigest()}
        with submission_lock(directory):
            if (directory / "submission-closed.json").exists():
                raise Refused("submission already closed")
            write(directory / "launch-intent.json", dict(intent, prepared=True))
            if (cancelled(plan) or child.poll() is not None or time.time() + 300 >= plan["deadline"]
                    or (directory / "cleanup-evidence.json").exists()):
                write(directory / "launch-intent.json", dict(intent, not_submitted=True))
                raise Refused("lost cleanup custody before submission")
            # Beyond this durable boundary the request may reach Nebius.
            write(directory / "launch-intent.json", intent)
        op = client.call("/compute/v1/instances", "POST", body)
        write(directory / "operation.json", {k: op[k] for k in ["id", "resourceId", "status"] if k in op})
        if create_failed(op):
            raise Refused("provider rejected create operation")
        instance = op.get("resourceId")
        upload_pending = "archive_sha256" in plan
        print("Create submitted; independent cleanup armed", flush=True)
        while time.time() < plan["deadline"] - 150:
            if child.poll() is not None:
                raise Refused("lost cleanup custody")
            if cancelled(plan):
                raise Refused("operator requested removal")
            current = client.call("/compute/v1/instances/operations/" + component(op["id"]))
            if current.get("id") != op["id"]:
                raise Refused("create operation identity changed")
            if create_failed(current):
                raise Refused("provider create operation failed")
            instances = [i for i in client.inventory("instances") if owned(plan, i)]
            if len(instances) > 1:
                raise Refused("ambiguous owned instances; cleanup required")
            if instances:
                observed = instances[0]["metadata"]["id"]
                if instance and instance != observed:
                    raise Refused("create and inventory identities disagree")
                instance = observed
                write(directory / "instance.json", {"id": instance, "owner": plan["owner"]})
                try:
                    if mesh:
                        row = instances[0]
                        if current.get("resourceId") != instance or not isinstance(current.get("status"), dict):
                            time.sleep(5)
                            continue
                        if any(row["metadata"]["labels"].get(k) != v for k, v in labels.items()):
                            raise Refused("unexpected worker labels")
                        if row["status"].get("state") != "RUNNING":
                            time.sleep(5)
                            continue
                        if upload_pending:
                            pin = stock.host_key(client, plan, instance, LOGS, upload=True)
                            if pin:
                                if child.poll() is not None:
                                    raise Refused("lost cleanup custody")
                                stock.check(target)
                                print("Verified VM upload pin; transferring worker image", flush=True)
                                stock.transfer(plan, directory, row, pin, args.worker_archive)
                                print("Archive sent; waiting for worker pin", flush=True)
                                upload_pending = False
                            time.sleep(5)
                            continue
                        pin = stock.host_key(client, plan, instance, LOGS)
                        if pin:
                            if child.poll() is not None:
                                raise Refused("lost cleanup custody")
                            print("Verified worker pin; starting token-only qualification", flush=True)
                            def proof():
                                if child.poll() is not None or cancelled(plan):
                                    raise Refused("lost cleanup custody or cancelled")
                                try:
                                    return stock.gpu_resident(client, plan, instance, LOGS)
                                except Refused as e:
                                    if str(e) != "provider HTTP 404":
                                        raise
                                    return None
                            result = stock.join(plan, directory, target, token, row, pin, proof)
                            if result.get("gpu_residency_observed") is not True:
                                raise Refused("GPU proof missing")
                            print("Owner canary passed", flush=True)
                    else:
                        result = log_result(client, plan, start, instance)
                except Refused as e:
                    if str(e) != "provider HTTP 404":
                        raise
                if result:
                    write(directory / "inference-evidence.json", result)
                    if not result.get("success"):
                        raise Refused("guest GPU inference failed")
                    break
            time.sleep(10)
        else:
            raise Refused("GPU smoke deadline expired")
    except Exception as e:
        failure = str(e) if isinstance(e, Refused) else type(e).__name__
    finally:
        write(directory / "cleanup-requested.json", {"requested_at": int(time.time())})
        wait = time.monotonic() + 300
        restarted = False
        while not (directory / "cleanup-evidence.json").exists() and time.monotonic() < wait:
            if not restarted and child.poll() is not None and (directory / "launch-intent.json").exists():
                # One replacement if custody was lost after arming. Never
                # replay CREATE. The recovery process verifies the plan and
                # competes for the same lock as operator-triggered recovery.
                restarted = True
                with (directory / "recovery.log").open("xb") as log:
                    child = subprocess.Popen(
                        [sys.executable, "-I", "-B", "-", "recover", "--directory", str(directory)],
                        stdin=subprocess.PIPE, stdout=log, stderr=log, start_new_session=True, close_fds=True)
                    with child.stdin:
                        child.stdin.write(source.encode())
            time.sleep(2)
    if not (directory / "cleanup-evidence.json").exists():
        raise Refused("cleanup unconfirmed; reaper remains responsible, retain liability")
    receipt = json.loads((directory / "cleanup-evidence.json").read_text())
    if receipt.get("owner") != plan["owner"] or receipt.get("provider_confirmed_absent") is not True:
        raise Refused("cleanup receipt mismatch; retain liability")
    if failure:
        raise Refused(failure + "; provider-confirmed cleanup completed")
    print(json.dumps({"inference": result, "cleanup": receipt}), flush=True)


def main():
    embedded = "EMBEDDED_SOURCE" in globals()
    parser = argparse.ArgumentParser(prog="m8s prototype nebius" if embedded else None,
                                     description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    for command in ["preflight", "launch", "mesh"]:
        p = sub.add_parser(command, allow_abbrev=False)
        for name in ["private-key", "service-account", "key-id", "project", "tenant", "image", "subnet"]:
            p.add_argument("--" + name, required=True)
        if command in ("preflight", "mesh"):
            p.add_argument("--profile", choices=PROFILES, default="b300")
        if command == "mesh":
            p.add_argument("--worker-image", required=True)
            p.add_argument("--worker-archive")
            p.add_argument("--token-target", required=True)
            p.add_argument("--control-directory")
            p.add_argument("--expected-node")
            p.add_argument("--expected-mesh")
            p.add_argument("--operator-quote")
        if command in ("launch", "mesh"):
            p.add_argument("--directory", required=True)
            p.add_argument("--authorization", required=True)
            p.add_argument("--budget-micro-usd", type=int, required=True)
            p.add_argument("--additional-micro-usd", type=int, required=True)
    p = sub.add_parser("recover", allow_abbrev=False)
    p.add_argument("--directory", required=True)
    p.add_argument("--control-directory")
    p.add_argument("--operator-quote")
    if not embedded:
        p = sub.add_parser("reaper")
        p.add_argument("--directory", required=True)
    args = parser.parse_args()
    if args.command in ("launch", "preflight", "mesh"):
        global stock
        if args.command == "mesh" and not embedded:
            import stock
        launch(args)
    elif args.command == "recover":
        if embedded:
            os.setsid()
        reaper(Path(args.directory), recover=True, control=args.control_directory,
               quote_id=args.operator_quote)
    else:
        reaper(Path(args.directory))


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        print("Nebius smoke refused: " + (str(e) if isinstance(e, Refused) else type(e).__name__), file=sys.stderr)
        sys.exit(1)
