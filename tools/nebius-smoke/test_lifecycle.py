"""Exercise the full operator workflow with synthetic API and process boundaries."""
import contextlib
import hashlib
import io
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from test_smoke import Fake, smoke


class Lifecycle(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.run = self.root / "run"
        self.args = SimpleNamespace(command="launch", directory=str(self.run),
            private_key="/synthetic/key", service_account="account", key_id="key",
            project="project", tenant="tenant", image="image", subnet="subnet",
            authorization="approval", budget_micro_usd=10_000_000, additional_micro_usd=5_250_000)
        self.api = Fake(op={"id": "operation", "resourceId": "vm", "status": {}})
        self.submit = []
        self.dead = False
        self.quota = 1

    def client(self, plan):
        self.plan = plan
        return self

    def inventory(self, kind):
        if kind == "platforms":
            return [{"metadata": {"name": "gpu-b300-sxm"},
                     "spec": {"gpuCountQuotaType": "compute.instance.gpu.b300",
                              "presets": [{"name": "1gpu-24vcpu-346gb", "resources": {"gpuCount": 1}}]}}]
        return self.api.inventory(kind)

    def call(self, path, method="GET", body=None, origin=None):
        if path in ("/compute/v1/images/image", "/vpc/v1/subnets/subnet"):
            return {"metadata": {"id": path.split("/")[-1], "parentId": "project"}}
        if path.startswith("/quotas/"):
            return {"spec": {"limit": self.quota},
                    "status": {"state": "STATE_ACTIVE", "usageState": "USAGE_STATE_NOT_USED"}}
        if method == "POST":
            self.assertEqual(path, "/compute/v1/instances")
            self.assertTrue((self.run / "launch-intent.json").is_file())
            self.assertTrue((self.run / "reaper-ready.json").is_file())
            self.assertNotIn("/synthetic/key", json.dumps(body))
            self.submit.append(body)
            self.api.rows["instances"].append({"metadata": dict(body["metadata"], id="vm")})
        if origin == smoke.LOGS:
            result = {"schema": "m8s.nebius-gpu-smoke/v1", "owner": self.plan["owner"],
                      "instance_id": "vm", "success": True, "model": smoke.MODEL,
                      "revision": smoke.REVISION, "gpu": "NVIDIA B300", "completion": "Hello!",
                      "generated_tokens": 2, "ready": False, "authenticated_m8s_routing": False}
            return {"data": {"result": [{"values": [["1", smoke.MARKER + json.dumps(result)]]}]}}
        return self.api.call(path, method, body)

    def arm(self, argv, **kwargs):
        self.assertTrue(kwargs["start_new_session"])
        smoke.write(self.run / "reaper-ready.json", {"pid": 42, "owner": self.plan["owner"],
            "deadline": self.plan["deadline"],
            "plan_sha256": hashlib.sha256((self.run / "plan.json").read_bytes()).hexdigest()})
        return SimpleNamespace(pid=42, poll=lambda: 1 if self.dead else None)

    def tick(self, seconds):
        self.assertTrue((self.run / "cleanup-requested.json").exists())
        self.assertTrue(smoke.cleanup(self.api, self.plan, self.run))

    def execute(self):
        with patch.object(smoke, "Client", self.client), patch.object(smoke.subprocess, "Popen", self.arm), \
                patch.object(smoke.time, "sleep", self.tick), contextlib.redirect_stdout(io.StringIO()) as output:
            smoke.launch(self.args)
        return json.loads(output.getvalue().splitlines()[-1])

    def test_preflight_never_submits_or_claims(self):
        self.args.command = "preflight"
        self.assertFalse(self.execute()["paid_request_submitted"])
        self.assertEqual(list(self.root.iterdir()), [])
        self.assertFalse(self.submit)

    def test_complete_then_refuse_replay(self):
        receipt = self.execute()
        self.assertFalse(receipt["inference"]["ready"])
        self.assertEqual(receipt["cleanup"]["exact_resources"]["instances"], ["vm"])
        self.assertEqual(self.api.rows["instances"], [])
        self.args.directory = str(self.root / "new")
        with self.assertRaises(FileExistsError):
            self.execute()
        self.assertEqual(len(self.submit), 1)

    def test_budget_too_small(self):
        self.args.budget_micro_usd -= 1
        with self.assertRaises(smoke.Refused):
            self.execute()
        self.assertFalse(self.submit)

    def test_quota_exhausted(self):
        self.quota = 0
        with self.assertRaises(smoke.Refused):
            self.execute()
        self.assertFalse(self.submit)

    def test_dead_reaper(self):
        self.dead = True
        with self.assertRaises(smoke.Refused):
            self.execute()
        self.assertFalse(self.submit)

    def test_uncertain_prior_launch_blocks_even_empty_inventory(self):
        previous = self.root / "previous"
        previous.mkdir()
        smoke.write(previous / "launch-intent.json", {"owner": "prior"})
        with self.assertRaises(smoke.Refused):
            self.execute()
        self.assertFalse(self.submit)

    def test_foreign_operation_cannot_settle_create(self):
        self.run.mkdir()
        smoke.write(self.run / "launch-intent.json", {})
        smoke.write(self.run / "operation.json", {"id": "other"})
        with self.assertRaises(smoke.Refused):
            smoke.cleanup(self.api, smoke.make_plan(self.args), self.run)
        self.assertFalse((self.run / "cleanup-evidence.json").exists())

    def test_copied_label_does_not_authorize_foreign_id(self):
        self.run.mkdir()
        plan = smoke.make_plan(self.args)
        smoke.write(self.run / "operation.json", self.api.op)
        self.api.rows["instances"].append({"metadata": {"id": "other", "parentId": plan["project"],
                                             "labels": {"m8s-owner": plan["owner"]}}})
        with self.assertRaises(smoke.Refused):
            smoke.cleanup(self.api, plan, self.run)
        self.assertFalse(any(method == "DELETE" for method, _ in self.api.calls))
