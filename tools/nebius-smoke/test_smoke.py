import importlib.util
import json
import hashlib
from unittest.mock import Mock, patch
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("smoke", Path(__file__).with_name("smoke.py"))
smoke = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke)


class Fake:
    def __init__(self, rows=None, op=None, delayed=False):
        self.rows = rows or {"instances": [], "disks": [], "allocations": []}
        self.op = op if op is not None else {"id": "operation-fixture", "status": {}}
        self.delayed = delayed
        self.calls = []

    def inventory(self, kind):
        return list(self.rows[kind])

    def call(self, path, method="GET", body=None, origin=smoke.API):
        self.calls.append((method, path))
        if method == "DELETE":
            if not self.delayed:
                ident = path.rsplit("/", 1)[1]
                for kind in self.rows:
                    self.rows[kind] = [r for r in self.rows[kind] if r["metadata"]["id"] != ident]
            return {"id": "operation-delete"}
        if "list-operations" in path:
            return {"operations": []}
        return self.op


class SafetyTests(unittest.TestCase):
    def setUp(self):
        self.plan = {"project": "project-fixture", "owner": "m8s-smoke-fixture"}
        self.tmp = tempfile.TemporaryDirectory()
        self.directory = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def row(self, ident, owner=None):
        return {"metadata": {"id": ident, "parentId": "project-fixture",
                             "labels": {"m8s-owner": owner or self.plan["owner"]}}}

    def test_failed_journal_sync_keeps_previous_state_and_can_retry(self):
        path = self.directory / "cleanup-journal.json"
        smoke.write(path, {"previous": True})
        stale = path.with_suffix(".new")
        stale.write_text("left by older reaper")
        with patch.object(smoke.os, "fsync", side_effect=OSError("disk full")):
            with self.assertRaises(OSError):
                smoke.write(path, {"previous": False})
        self.assertEqual(json.loads(path.read_text()), {"previous": True})
        self.assertEqual(set(self.directory.iterdir()), {path, stale})
        smoke.write(path, {"retried": True})
        self.assertEqual(json.loads(path.read_text()), {"retried": True})
        self.assertEqual(path.stat().st_mode & 0o777, 0o600)

    def test_new_unlabelled_ip_blocks_historical_cleanup_but_baseline_can_remain(self):
        smoke.write(self.directory / "baseline.json", {"allocations": ["old"]})
        f = Fake()
        f.rows["allocations"] = [self.row("old", "other"), self.row("new", "other")]
        self.assertFalse(smoke.cleanup(f, self.plan, self.directory))
        self.assertEqual(f.calls, [])
        f.rows["allocations"].pop()
        self.assertTrue(smoke.cleanup(f, self.plan, self.directory))

    def test_cross_region_inventory_includes_later_pages(self):
        for kind in ("instances", "disks", "allocations"):
            client = smoke.Client(self.plan)
            row = self.row("owned")
            row["metadata"]["region"] = "non-default"
            client.call = Mock(side_effect=[{"nextPageToken": "next&x"}, {"items": [row]}])
            self.assertEqual(client.inventory(kind), [row])
            for call in client.call.call_args_list:
                self.assertIn("/" + kind + "/list-aggregated?", call.args[0])
            self.assertIn("pageToken=next%26x", client.call.call_args.args[0])

    def retained_attempt(self):
        d = self.directory.resolve()
        plan = dict(self.plan, deadline=1)
        smoke.write(d / "plan.json", plan)
        smoke.write(d / "launch-intent.json", {"owner": plan["owner"]})
        smoke.write(d / "operation.json", {"id": "operation-fixture", "resourceId": "vm"})
        smoke.write(d / "reaper-ready.json", dict(owner=plan["owner"], deadline=1,
                    plan_sha256=hashlib.sha256((d / "plan.json").read_bytes()).hexdigest()))
        return d

    def test_restart_uses_acknowledged_attempt_even_with_live_assets(self):
        d = self.retained_attempt()
        f = Fake(op={"id": "operation-fixture", "resourceId": "vm", "status": {}})
        f.rows["instances"] = [self.row("vm")]
        f.rows["disks"] = [self.row("boot")]
        with patch.object(smoke, "Client", return_value=f):
            smoke.reaper(d, recover=True)
            smoke.reaper(d, recover=True)
        self.assertEqual([path for method, path in f.calls if method == "DELETE"],
                         ["/compute/v1/instances/vm", "/compute/v1/disks/boot"])
        self.assertTrue(json.loads((d / "cleanup-evidence.json").read_text())["provider_confirmed_absent"])

    def test_recovery_rejects_concurrent_writer_and_changed_plan(self):
        d = self.retained_attempt()
        with patch.object(smoke, "Client") as client:
            with (d / ".reaper.lock").open("w") as lock:
                smoke.fcntl.flock(lock, smoke.fcntl.LOCK_EX)
                smoke.reaper(d, recover=True)
            smoke.write(d / "plan.json", dict(self.plan, deadline=2))
            with self.assertRaises(smoke.Refused):
                smoke.reaper(d, recover=True)
            client.assert_not_called()

    def test_new_reaper_cannot_arm_with_existing_vm(self):
        d = self.directory.resolve()
        smoke.write(d / "plan.json", dict(self.plan, deadline=1))
        f = Fake()
        f.authenticate = Mock()
        f.rows["instances"] = [self.row("vm")]
        with patch.object(smoke, "Client", return_value=f):
            with self.assertRaises(smoke.Refused):
                smoke.reaper(d)
        self.assertFalse((d / "reaper-ready.json").exists())
        self.assertEqual(f.calls, [])

    def test_cleanup_only_deletes_exact_owner_and_verifies_absence(self):
        foreign = self.row("instance-foreign", "m8s-smoke-fixture-other")
        f = Fake({"instances": [self.row("instance-owned"), foreign],
                  "disks": [self.row("disk-owned")], "allocations": []})
        self.assertTrue(smoke.cleanup(f, self.plan, self.directory))
        self.assertEqual(f.rows["instances"], [foreign])
        self.assertEqual([c[1] for c in f.calls],
                         ["/compute/v1/instances/instance-owned", "/compute/v1/disks/disk-owned"])
        evidence = json.loads((self.directory / "cleanup-evidence.json").read_text())
        self.assertTrue(evidence["provider_confirmed_absent"])

    def test_delete_acknowledgement_is_not_absence(self):
        f = Fake({"instances": [self.row("instance-owned")], "disks": [], "allocations": []}, delayed=True)
        self.assertFalse(smoke.cleanup(f, self.plan, self.directory))
        self.assertFalse((self.directory / "cleanup-evidence.json").exists())
        journal = json.loads((self.directory / "cleanup-journal.json").read_text())
        self.assertEqual(journal["instances"], ["instance-owned"])

    def test_cleanup_closes_interrupted_preparation_without_post(self):
        path = self.directory / "launch-intent.json"
        smoke.write(path, {"owner": self.plan["owner"], "prepared": True})
        client = Fake()
        self.assertTrue(smoke.cleanup(client, self.plan, self.directory))
        self.assertTrue(json.loads(path.read_text())["not_submitted"])
        self.assertTrue((self.directory / "submission-closed.json").exists())
        self.assertFalse(client.calls)

    def test_empty_inventory_cannot_resolve_unknown_create(self):
        smoke.write(self.directory / "launch-intent.json", {})
        self.assertFalse(smoke.cleanup(Fake(), self.plan, self.directory))
        self.assertFalse((self.directory / "cleanup-evidence.json").exists())

    def test_inflight_operation_cannot_release_liability(self):
        smoke.write(self.directory / "launch-intent.json", {})
        smoke.write(self.directory / "operation.json", {"id": "operation-fixture"})
        self.assertFalse(smoke.cleanup(Fake(op={"id": "operation-fixture"}), self.plan, self.directory))

    def test_inflight_create_is_not_failed_by_transient_stopped_vm(self):
        self.assertFalse(smoke.create_failed({"id": "operation-fixture"}))
        self.assertFalse(smoke.create_failed({"id": "operation-fixture", "status": {}}))
        self.assertTrue(smoke.create_failed({"id": "operation-fixture", "status": {"code": 10}}))

    def test_completed_operation_and_independent_inventory_allow_absence(self):
        smoke.write(self.directory / "launch-intent.json", {})
        smoke.write(self.directory / "operation.json", {"id": "operation-fixture"})
        self.assertTrue(smoke.cleanup(Fake(), self.plan, self.directory))

    def test_bound_unlabelled_allocation_must_disappear(self):
        smoke.write(self.directory / "cleanup-journal.json",
                    {"instances": [], "disks": [], "allocations": ["allocation-owned"]})
        f = Fake({"instances": [], "disks": [], "allocations": [self.row("allocation-owned", "other")]})
        self.assertFalse(smoke.cleanup(f, self.plan, self.directory))

    def test_live_attachment_identity_is_retained_before_managed_disk_disappears(self):
        row = self.row("instance-owned")
        row["status"] = {"diskAttachments": [{"id": "disk-owned", "isManaged": True}]}
        f = Fake({"instances": [row], "disks": [], "allocations": []})
        self.assertTrue(smoke.cleanup(f, self.plan, self.directory))
        journal = json.loads((self.directory / "cleanup-journal.json").read_text())
        self.assertEqual(journal["disks"], ["disk-owned"])

    def test_shared_catalog_parent_never_authorizes_project_resources(self):
        client = smoke.Client(dict(self.plan, region="us-north1"))
        row = {"metadata": {"id": "platform", "parentId": "public", "region": "us-north1"}}
        client.call = lambda path: {"items": [row]}
        self.assertEqual(client.inventory("platforms", catalog_parent="public"), [row])
        for kind in ("instances", "disks", "allocations"):
            with self.assertRaises(smoke.Refused):
                client.inventory(kind, catalog_parent="public")
        row["metadata"]["region"] = "other"
        with self.assertRaises(smoke.Refused):
            client.inventory("platforms", catalog_parent="public")

    def test_partial_inventory_and_duplicates_fail_closed(self):
        for value in [{"error": "fixture"}, {"items": [self.row("id"), self.row("id")]}]:
            client = smoke.Client(self.plan)
            client.call = lambda path: value
            with self.assertRaises(smoke.Refused):
                client.inventory("instances")

    def test_repeated_inventory_page_refused(self):
        client = smoke.Client(self.plan)
        client.call = lambda path: {"nextPageToken": "repeated"}
        with self.assertRaises(smoke.Refused):
            client.inventory("instances")

    def test_cloud_init_has_no_provider_credentials_or_ssh(self):
        text = smoke.cloud_config("m8s-smoke-fixture", "# synthetic guest")
        config = json.loads(text.split("\n", 1)[1])
        self.assertFalse(config["ssh_pwauth"])
        for bad in ["private.pem", "access_token", "serviceaccount-", "authorized_keys", "BEGIN PRIVATE"]:
            self.assertNotIn(bad, text)
        self.assertIn("--only-binary=:all:", text)

    def test_serial_success_is_bound_to_instance_model_and_actual_output(self):
        result = {"schema": "m8s.nebius-gpu-smoke/v1", "owner": self.plan["owner"],
                  "instance_id": "instance-fixture", "success": True, "model": smoke.MODEL,
                  "revision": smoke.REVISION, "gpu": "NVIDIA B300", "completion": "Hello!",
                  "generated_tokens": 2, "ready": False, "authenticated_m8s_routing": False}
        class Logs:
            def call(self, *args, **kwargs):
                return {"data": {"result": [{"values": [["1", smoke.MARKER + json.dumps(result)]]}]}}
        self.assertTrue(smoke.log_result(Logs(), self.plan, 0, "instance-fixture")["success"])
        for key, bad in [("instance_id", "foreign"), ("model", "other"),
                         ("completion", ""), ("generated_tokens", 0), ("ready", True)]:
            previous = result[key]
            result[key] = bad
            with self.assertRaises(smoke.Refused):
                smoke.log_result(Logs(), self.plan, 0, "instance-fixture")
            result[key] = previous


if __name__ == "__main__":
    unittest.main()
