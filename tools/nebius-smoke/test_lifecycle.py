"""Exercise the full operator workflow with synthetic API and process boundaries."""
import contextlib
import hashlib
import io
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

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

    def inventory(self, kind, *, catalog_parent=None):
        if kind == "platforms":
            return [{"metadata": {"name": "gpu-b300-sxm"},
                     "spec": {"gpuCountQuotaType": "compute.instance.gpu.b300",
                              "presets": [{"name": "1gpu-24vcpu-346gb", "resources": {"gpuCount": 1}}]}}]
        return self.api.inventory(kind)

    def call(self, path, method="GET", body=None, origin=None):
        if path in ("/compute/v1/images/image", "/vpc/v1/subnets/subnet"):
            return {"metadata": {"id": path.split("/")[-1], "parentId": "project", "region": "us-north1"},
                    "status": {"state": "READY"}}
        if path.startswith("/quotas/"):
            return {"spec": {"limit": self.quota * (128 * 1024**3 if "network-ssd" in path else 1)},
                    "status": {"state": "STATE_ACTIVE", "usageState": "USAGE_STATE_NOT_USED"}}
        if method == "POST":
            self.assertEqual(path, "/compute/v1/instances")
            self.assertTrue((self.run / "launch-intent.json").is_file())
            self.assertTrue((self.run / "reaper-ready.json").is_file())
            self.assertNotIn("/synthetic/key", json.dumps(body))
            self.submit.append(body)
            self.api.rows["instances"].append({"metadata": dict(body["metadata"], id="vm"),
                                               "status": {"state": "RUNNING"}})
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

    def mesh(self):
        self.args.command = "mesh"
        self.args.worker_image = "ghcr.io/mesh-llm/m8s-worker@sha256:" + "d" * 64
        self.args.token_target = "fixture"
        self.args.worker_archive = None
        stock = Mock()
        stock.IMAGE = r"ghcr.io/mesh-llm/.*"
        stock.prepare.return_value = ({"mesh_id": "a"*16}, b"synthetic-invite")
        stock.cloud.return_value = "public-config"
        stock.host_key.return_value = "verified-host-key"
        stock.gpu_resident.return_value = True
        stock.join.return_value = {"success": True, "gpu_residency_observed": True, "certificate_verified": False}
        return stock

    def test_stock_one_shot_and_teardown(self):
        stock = self.mesh()
        with patch.object(smoke, "stock", stock, create=True):
            receipt = self.execute()
        self.assertTrue(receipt["cleanup"]["provider_confirmed_absent"])
        self.assertFalse(receipt["inference"]["certificate_verified"])
        self.assertTrue(receipt["inference"]["gpu_residency_observed"])
        self.assertEqual(len(self.submit), 1)
        self.assertNotIn("synthetic-invite", json.dumps(self.submit))
        self.assertEqual(self.submit[0]["spec"]["cloudInitUserData"], "public-config")
        stock.join.assert_called_once()
        for path in self.run.glob("*.json"):
            self.assertNotIn("synthetic-invite", path.read_text())

    def test_archive_is_sent_once_before_join(self):
        stock = self.mesh()
        self.args.worker_archive = "/private/synthetic.tar"
        stock.archive_digest.return_value = "e"*64
        def tick(seconds):
            if seconds != 5:
                self.tick(seconds)
        with patch.object(smoke, "stock", stock, create=True), patch.object(smoke, "Client", self.client), \
                patch.object(smoke.subprocess, "Popen", self.arm), patch.object(smoke.time, "sleep", tick), \
                contextlib.redirect_stdout(io.StringIO()):
            smoke.launch(self.args)
        stock.transfer.assert_called_once()
        stock.join.assert_called_once()
        calls = [call[0] for call in stock.method_calls]
        self.assertLess(calls.index("transfer"), calls.index("join"))
        self.assertNotIn(self.args.worker_archive, json.dumps(self.submit))

    def test_stock_failure_cleans_without_retry(self):
        stock = self.mesh()
        stock.join.side_effect = ValueError("synthetic-invite")
        with patch.object(smoke, "stock", stock, create=True):
            with self.assertRaisesRegex(smoke.Refused, "^ValueError; provider-confirmed cleanup completed$"):
                self.execute()
        self.assertFalse((self.run / "inference-evidence.json").exists())
        self.assertTrue((self.run / "cleanup-evidence.json").exists())
        stock.join.assert_called_once()

    def test_stock_requires_empty_allocation_inventory_before_claim(self):
        stock = self.mesh()
        self.api.rows["allocations"].append({"metadata": {"id": "unrelated"}})
        with patch.object(smoke, "stock", stock, create=True):
            with self.assertRaises(smoke.Refused):
                self.execute()
        self.assertFalse(self.submit)
        self.assertFalse(self.run.exists())

    def test_operator_cancellation_or_changed_mesh_prevents_create(self):
        stock = self.mesh()
        self.args.control_directory = str(self.root)
        self.args.expected_mesh = "a" * 16
        self.args.expected_node = "b" * 10
        self.args.operator_quote = "e" * 64
        target = {"node_id": self.args.expected_node, "mesh_id": "other"}
        stock.prepare.return_value = (target, b"synthetic-invite")
        with patch.object(smoke, "stock", stock, create=True):
            with self.assertRaisesRegex(smoke.Refused, "changed target"):
                self.execute()
            target["mesh_id"] = self.args.expected_mesh
            (self.root / "down-requested").touch()
            with self.assertRaisesRegex(smoke.Refused, "cancelled"):
                self.execute()
        self.assertFalse(self.submit)
        self.assertFalse(self.run.exists())

    def test_rtx6000_changes_price_region_and_quota_together(self):
        self.args.profile = "rtx6000"
        plan = smoke.make_plan(self.args)
        self.assertEqual((plan["region"], plan["gpu_quota"], plan["preset"]),
                         ("us-central1", "compute.instance.gpu.rtx6000", "1gpu-24vcpu-218gb"))
        self.assertEqual(smoke.quote(1_250_000, 350_000, "rtx6000")["compute_reserve_micro_usd"], 900_000)
        with self.assertRaises(smoke.Refused):
            smoke.quote(1_250_000, 350_000, "b300")
        with self.assertRaises(smoke.Refused):
            self.execute()
        self.assertFalse(self.submit)

    def test_storage_floor_included_once(self):
        floor = 6225
        self.assertEqual(smoke.quote(4_750_000 + floor, floor)["storage_floor_in_additional_micro_usd"], floor)
        with self.assertRaises(smoke.Refused):
            smoke.quote(10_000_000, floor - 1)

    def test_missing_usage_cannot_be_treated_as_zero_when_used(self):
        client = Mock()
        def read(path):
            if "compute.disk.count" in path:
                return {"spec": {"limit": "1"}, "status": {"state": "STATE_ACTIVE",
                                                             "usageState": "USAGE_STATE_USED"}}
            return self.call(path)
        client.call.side_effect = read
        client.inventory.side_effect = self.inventory
        with self.assertRaisesRegex(smoke.Refused, "compute.disk.count"):
            smoke.preflight(client, smoke.make_plan(self.args))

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

    def test_cleanup_closes_submission_before_launcher_can_commit(self):
        arm = self.arm
        def close_first(*args, **kwargs):
            child = arm(*args, **kwargs)
            self.assertTrue(smoke.close_submission(self.plan, self.run))
            return child
        with patch.object(self, "arm", close_first):
            with self.assertRaisesRegex(smoke.Refused, "submission already closed"):
                self.execute()
        self.assertFalse(self.submit)
        self.assertFalse((self.run / "launch-intent.json").exists())

    def test_final_guard_records_definite_non_submission(self):
        original = smoke.write
        def cancel_after_intent(path, value):
            original(path, value)
            if path.name == "launch-intent.json":
                self.plan["deadline"] = 0
        with patch.object(smoke, "write", cancel_after_intent):
            with self.assertRaisesRegex(smoke.Refused, "lost cleanup custody"):
                self.execute()
        self.assertFalse(self.submit)
        self.assertTrue(json.loads((self.run / "launch-intent.json").read_text())["not_submitted"])
        self.assertTrue((self.run / "cleanup-evidence.json").exists())

    def test_lost_response_is_never_recorded_as_not_submitted(self):
        old = self.call
        def lose_response(path, method="GET", *args, **kwargs):
            if method == "POST":
                raise smoke.Refused("uncertain")
            return old(path, method, *args, **kwargs)
        with patch.object(self, "call", lose_response), patch.object(self, "tick", side_effect=TimeoutError):
            with self.assertRaises(TimeoutError):
                self.execute()
        intent = json.loads((self.run / "launch-intent.json").read_text())
        self.assertNotIn("not_submitted", intent)
        self.assertFalse(smoke.cleanup(self.api, self.plan, self.run))

    def test_dead_after_post_starts_one_cleanup_only_replacement(self):
        arm = self.arm
        calls = []
        def spawn(argv, **kwargs):
            calls.append(argv)
            if len(calls) == 1:
                child = arm(argv, **kwargs)
                child.poll = lambda: 1 if self.submit else None
                return child
            self.assertEqual(argv[4], "recover")
            self.assertTrue(kwargs["start_new_session"])
            return SimpleNamespace(stdin=io.BytesIO())
        with patch.object(self, "arm", spawn):
            with self.assertRaisesRegex(smoke.Refused, "lost cleanup custody"):
                self.execute()
        self.assertEqual(len(calls), 2)
        self.assertEqual(len(self.submit), 1)
        self.assertTrue((self.run / "cleanup-evidence.json").exists())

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
