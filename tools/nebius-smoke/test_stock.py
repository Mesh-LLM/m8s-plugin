"""Synthetic token-only Mesh and provider boundaries."""
import base64
import hashlib
import io
import json
import tarfile
from pathlib import Path
import subprocess
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

import stock
from test_smoke import Fake, smoke


class StockTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.worker = "c" * 10
        self.target = {"schema": "m8s.token-target/v0", "admission": "token-only-provider-trusted",
                       "node_id": "a" * 10, "mesh_id": "b" * 16, "api_port": 9337,
                       "console_port": 3131, "join_file": str(self.root / "join")}
        self.owner = {"is_host": False, "node_id": self.target["node_id"],
                      "mesh_id": self.target["mesh_id"], "peers": [{"id": self.worker}]}
        self.answer = {"model": stock.SERVED, "choices": [{"index": 0, "finish_reason": "stop",
                       "message": {"role": "assistant", "content": "A mesh connects peers."}}]}
        self.image = "ghcr.io/mesh-llm/m8s-worker@sha256:" + "d" * 64
        self.plan = {"owner": "m8s-smoke-" + "a" * 24, "project": "project",
                     "started_at": 1, "worker_image": self.image}
        self.key = "ssh-ed25519 " + base64.b64encode(
            bytes.fromhex("0000000b") + b"ssh-ed25519" + bytes.fromhex("00000020") + b"k"*32).decode()

    def test_target_refuses_wrong_policy_shared_token_and_mutable_image(self):
        token = self.root / "join"
        token.write_bytes(b"synthetic")
        token.chmod(0o600)
        path = self.root / "target"
        path.write_text(json.dumps(self.target))
        path.chmod(0o600)
        with patch.object(stock, "local", side_effect=[dict(self.owner, peers=[]), {"data": []}]):
            self.assertEqual(stock.prepare(path, self.image), (self.target, b"synthetic"))
        with self.assertRaises(ValueError):
            stock.prepare(path, "ghcr.io/mesh-llm/test:latest")
        token.chmod(0o644)
        with self.assertRaises(ValueError):
            stock.prepare(path, self.image)
        token.chmod(0o600)
        path.write_text(json.dumps(dict(self.target, admission="certified")))
        with self.assertRaises(ValueError):
            stock.prepare(path, self.image)

    def test_serial_pin_requires_exact_instance_stream_and_unique_key(self):
        vm = "computeinstance-fixture"
        prefix = f'M8S_STOCK {self.plan["owner"]} {vm} {self.image} M8S_PROVISION_HOST_KEY_V1 '
        stream = {"stream": {"sp_resource_id": vm}, "values": [["1", prefix + self.key]]}
        client = Mock()
        client.call.return_value = {"data": {"result": [stream]}}
        self.assertEqual(stock.host_key(client, self.plan, vm, smoke.LOGS), self.key)
        self.assertFalse(stock.gpu_resident(client, self.plan, vm, smoke.LOGS))
        stream["values"].append(["2", f'M8S_GPU {self.plan["owner"]} {vm} {self.image} resident {stock.BLOB} {self.image[-64:]}'])
        self.assertTrue(stock.gpu_resident(client, self.plan, vm, smoke.LOGS))
        stream["stream"]["sp_resource_id"] = "foreign"
        with self.assertRaises(ValueError):
            stock.host_key(client, self.plan, vm, smoke.LOGS)
        stream["stream"]["sp_resource_id"] = vm
        stream["values"].append(["2", prefix + self.key[:-1] + "A"])
        with self.assertRaises(ValueError):
            stock.host_key(client, self.plan, vm, smoke.LOGS)

    def test_cuda_check_requires_restricted_context_before_delivery(self):
        import sys
        policy = Mock()
        gpu = "GPU-00000000-0000-0000-0000-000000000000"
        for count, init, retain, release, success in [
                (1, 0, 0, 0, True), (0, 0, 0, 0, False), (2, 0, 0, 0, False),
                (1, 100, 0, 0, False), (1, 0, 999, 0, False), (1, 0, 0, 1, False)]:
            driver = Mock()
            driver.cuInit.return_value = init
            def enumerate_devices(ptr):
                ptr._obj.value = count
                return 0
            driver.cuDeviceGetCount.side_effect = enumerate_devices
            driver.cuDeviceGet.return_value = 0
            driver.cuDeviceGetUuid_v2.return_value = 0
            driver.cuDevicePrimaryCtxRetain.return_value = retain
            driver.cuDevicePrimaryCtxRelease_v2.return_value = release
            policy.reset_mock()
            with patch.object(sys, "argv", ["-", "restricted", gpu, "0"]), patch.object(sys, "path", sys.path[:]), \
                    patch("os.open", return_value=42), patch("os.close"), patch("os.fstat", return_value=Mock(st_mode=0o20666)), \
                    patch.dict(sys.modules, vast_provision=policy), patch("ctypes.CDLL", return_value=driver), \
                    patch("builtins.print"):
                if success:
                    exec(stock.CUDA_CHECK, {})
                else:
                    with self.assertRaises(SystemExit):
                        exec(stock.CUDA_CHECK, {})
            policy.restrict_worker.assert_called_once_with(status_probe=True, cuda_task=True)
            self.assertEqual(driver.cuDevicePrimaryCtxRelease_v2.called,
                             count == 1 and init == 0 and retain == 0)

    def test_gpu_mount_selection_and_identity(self):
        import sys
        gpu = "GPU-01234567-89ab-cdef-0123-456789abcdef"
        for output, ok in [(gpu, True), ("", False), (gpu + "\n" + gpu, False), ("GPU-123", False)]:
            command = 'set -eu\nnvidia-smi() { echo "$1" >/dev/null; echo "$OUTPUT"; }\n'
            result = subprocess.run(["/bin/bash", "-c", command + stock.GPU_SELECT.split("nodes=")[0]],
                                    env={"OUTPUT": output})
            self.assertEqual(result.returncode == 0, ok)
        for denied in [True, False]:
            driver = Mock()
            driver.cuInit.return_value = 0
            driver.cuDeviceGetCount.side_effect = lambda ptr: setattr(ptr._obj, "value", 1) or 0
            driver.cuDeviceGet.return_value = 0
            driver.cuDeviceGetUuid_v2.return_value = 0
            with patch.object(sys, "argv", ["-", "baseline", gpu, "0"]), \
                    patch("os.open", side_effect=PermissionError(13, "denied") if denied else None, return_value=42), \
                    patch("os.close"), patch("os.fstat", return_value=Mock(st_mode=0o20666)), \
                    patch("ctypes.CDLL", return_value=driver), patch("builtins.print") as log:
                with self.assertRaises(SystemExit):
                    exec(stock.CUDA_CHECK, {})
                self.assertEqual(log.call_args.args[2], "nvidiactl" if denied else "wrong_device")
            driver.cuDevicePrimaryCtxRetain.assert_not_called()

    def test_cloud_contains_only_public_material(self):
        def generate(args, **kwargs):
            Path(args[-1] + ".pub").write_text(self.key)
        with patch.object(stock.subprocess, "run", generate):
            cloud = stock.cloud(dict(self.plan, private_key="private.pem", key_id="sensitive"), self.root)
        script = json.loads(cloud.split("\n", 1)[1])["write_files"][0]["content"]
        subprocess.run(["/bin/bash", "-n"], input=script.encode(), check=True)
        self.assertLess(script.index("--user 65532:65532"), script.index("restrict_worker("))
        self.assertLess(script.index("restrict_worker("), script.index("echo \"M8S_STOCK"))
        self.assertIn('--runtime=nvidia --gpus "device=$gpu_uuid"', script)
        self.assertNotIn("--gpus all", script)
        self.assertIn('nvidia-smi -i "$gpu_uuid" --query-compute-apps', script)
        for forbidden in ["private.pem", "sensitive", "CONTAINER_API_KEY", "join_file", "access_token"]:
            self.assertNotIn(forbidden, cloud)
        for required in [self.image, self.key, "serve-nebius", "40100/udp", "2222:2222", "poweroff"]:
            self.assertIn(required, cloud)

    def canary(self, answer, final):
        child = Mock()
        child.poll.return_value = None
        with patch.object(stock, "local", side_effect=[self.owner, {"data": [{"id": stock.ALIAS}]},
                                                       self.owner, answer, final]) as calls:
            result = stock.canary(self.target, self.worker, child, time.time() + 120)
            self.assertEqual(calls.call_args_list[3].args[:2], (9337, "/v1/chat/completions"))
            return result

    def test_canary_requires_exact_response_and_continuous_sole_peer(self):
        self.assertEqual(self.canary(self.answer, self.owner), stock.ALIAS)
        with self.assertRaises(ValueError):
            self.canary(dict(self.answer, model=stock.ALIAS), self.owner)
        for state in [dict(self.owner, is_host=True), dict(self.owner, mesh_id="foreign"),
                      dict(self.owner, peers=[]), dict(self.owner, peers=[{"id": "other"}]),
                      dict(self.owner, peers=self.owner["peers"]*2)]:
            with self.assertRaises(ValueError):
                self.canary(self.answer, state)

    def test_response_must_equal_hosted_name_bound_to_verified_blob(self):
        child = Mock()
        child.poll.return_value = None
        name = "unsloth/Qwen3.8-27B-GGUF:UD-Q4_K_M"
        for expected in (name, "another-runtime-name"):
            evidence = {}
            replies = [self.owner, {"data": [{"id": stock.ALIAS}]},
                       self.owner, dict(self.answer, model=name), self.owner]
            with patch.object(stock, "local", side_effect=replies):
                args = (self.target, self.worker, child, time.time()+120, evidence,
                        hashlib.sha256(expected.encode()).hexdigest())
                if expected == name:
                    self.assertEqual(stock.canary(*args), stock.ALIAS)
                    self.assertEqual(evidence["gguf_sha256"], stock.BLOB)
                else:
                    with self.assertRaises(ValueError):
                        stock.canary(*args)

    def test_canary_rejects_reasoning_only_and_diagnostics_omit_raw_text(self):
        message = self.answer["choices"][0]["message"]
        message.update(reasoning_content="private reasoning", content=None)
        facts = stock.completion_facts(self.answer)
        self.assertTrue(facts["reasoning_present"])
        self.assertEqual(facts["answer_bytes"], 0)
        self.assertNotIn("private reasoning", json.dumps(facts))
        with self.assertRaises(ValueError):
            self.canary(self.answer, self.owner)
        self.assertEqual(stock.completion_facts({"model": "untrusted string"})["response_model"], "unknown")

    def test_archive_and_cloud_are_bound_to_config_and_content(self):
        config = json.dumps({"os": "linux", "architecture": "amd64",
                             "config": {"Cmd": ["serve-nebius"]}}).encode()
        ident = hashlib.sha256(config).hexdigest()
        blob = "blobs/sha256/" + ident
        path = self.root / "worker.tar"
        with tarfile.open(path, "w") as tar:
            for name, data in [(blob, config), ("manifest.json", json.dumps([{"Config": blob}]).encode())]:
                member = tarfile.TarInfo(name)
                member.size = len(data)
                tar.addfile(member, io.BytesIO(data))
        path.chmod(0o600)
        digest = stock.archive_digest(path, "sha256:" + ident)
        self.assertEqual(digest, hashlib.sha256(path.read_bytes()).hexdigest())
        with self.assertRaises(ValueError):
            stock.archive_digest(path, "sha256:" + "f"*64)
        plan = dict(self.plan, worker_image="sha256:" + ident, archive_sha256=digest)
        script = stock.receiver(plan, self.key)
        subprocess.run(["/bin/bash", "-n"], input=script.encode(), check=True)
        self.assertLess(script.index(digest), script.index("docker load"))
        self.assertIn("PermitRootLogin no", script)
        self.assertIn("DisableForwarding yes", script)
        self.assertIn("ForceCommand /opt/receive-image", script)

    def test_ssh_requires_owned_running_vm_and_uses_separate_pins(self):
        plan = dict(self.plan, platform="gpu-b300-sxm", preset="preset")
        row = {"metadata": {"parentId": "project", "id": "computeinstance-test",
                            "labels": {"m8s-owner": plan["owner"]}},
               "status": {"state": "RUNNING", "networkInterfaces": [
                   {"publicIpAddress": {"address": "8.8.8.8/32"}}]},
               "spec": {"resources": {"platform": plan["platform"], "preset": "preset"}}}
        for upload, port in [(True, "2223"), (False, "2222")]:
            cmd = stock.ssh(plan, self.root, row, self.key, upload)
            self.assertIn(port, cmd)
            self.assertIn("-oStrictHostKeyChecking=yes", cmd)
            self.assertIn("-oIdentityAgent=none", cmd)
            self.assertNotIn("synthetic-invite", str(cmd))
        row["status"]["state"] = "STOPPED"
        with self.assertRaises(ValueError):
            stock.ssh(plan, self.root, row, self.key)

    def test_unknown_allocation_blocks_cleanup_without_broad_delete(self):
        api = Fake()
        api.rows["allocations"] = [{"metadata": {"id": "ip", "parentId": "project"}}]
        self.assertFalse(smoke.cleanup(api, self.plan, self.root))
        self.assertFalse(api.calls)
        self.assertFalse((self.root / "cleanup-evidence.json").exists())
