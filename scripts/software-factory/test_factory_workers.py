#!/usr/bin/env python3
"""Regression cases for the scheduler entry points with read-only provider fixtures."""

import json
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parent
RESUME = runpy.run_path(str(ROOT / "resume-intake.py"))
ROBUSTNESS = runpy.run_path(str(ROOT / "robustness-scan.py"))
NOW = 1796092812
MINUTE = 60_000


class ResumeTests(unittest.TestCase):
    def test_directly_authorized_work_does_not_wait_for_intake_scoring(self):
        queue = RESUME["queue"]
        record = {
            "state": "ready", "key": "direct-fix", "due": NOW, "owner": "resume",
            "source": "explicit", "criterion": "The reported regression is fixed",
            "next_action": "Reproduce the failure", "evidence": "User request",
        }
        unmeasured = {**record, "key": "discovered", "source": "jira", "admitted": True}

        def factory(_workspace, *args):
            return {"items": [record, unmeasured] if args[4] == "ready" else []}

        with patch.dict(queue.__globals__, factory=factory), patch.object(RESUME["time"], "time", return_value=NOW):
            result = queue("/fixture", "start")
        self.assertEqual(result["runnable"], [record])
        self.assertEqual(result["needs_readiness"], [unmeasured])

    def test_due_gate_visible_while_builder_has_active_work(self):
        queue = RESUME["queue"]
        reserve = RESUME["reserve"]
        checks = {
            "state": "waiting", "key": "approval", "due": NOW - 60, "owner": "resume",
            "source": "explicit", "baseline": "unapproved", "signal": "approval",
            "decision": "resume", "impact": "delivery",
        }
        build = {**checks, "state": "active", "key": "build", "due": NOW + 3600}
        calls = []

        def factory(workspace, command, *args):
            calls.append(command)
            if command == "claim":
                return {"claim": "claim", "resource": RESUME["BUILDER"], "expires": NOW + 1800}
            if command == "release":
                return {"released": True}
            if command == "list":
                self.assertEqual(args[:3], ("--owner", "resume", "--state"))
                return {"items": [item for item in (checks, build) if item["state"] == args[3]]}
            self.fail(f"unexpected factory write: {command}")

        with patch.dict(queue.__globals__, factory=factory), patch.object(RESUME["time"], "time", return_value=NOW):
            result = queue("/fixture", "resume")
            self.assertEqual(result["active"], ["build"])
            self.assertEqual(result["runnable"], [])
            self.assertEqual([item["key"] for item in result["recheck"]], ["approval"])
            with self.assertRaisesRegex(RESUME["IntakeError"], "another build owns the slot"):
                reserve("/fixture", "resume", "approval", True)
        self.assertEqual(calls[-1], "release")
        self.assertNotIn("put", calls)

    def test_incomplete_outcome_metadata_does_not_hide_a_due_gate(self):
        queue = RESUME["queue"]
        gate = {"state": "blocked", "key": "access", "due": NOW, "owner": "resume", "source": "explicit"}

        def factory(workspace, command, *args):
            self.assertEqual(command, "list")
            self.assertEqual(args[:3], ("--owner", "resume", "--state"))
            return {"items": [gate] if args[3] == "blocked" else []}

        with patch.dict(queue.__globals__, factory=factory), patch.object(RESUME["time"], "time", return_value=NOW):
            self.assertEqual(queue("/fixture", "resume")["recheck"], [gate])


class RobustnessTests(unittest.TestCase):
    def setUp(self):
        self.scan = ROBUSTNESS["scan"]
        self.now = NOW * 1000
        self.alert = {
            "id": "older-p1", "group": "one-signal", "priority": "P1", "status": "acked",
            "created": self.now - 49 * 60 * MINUTE, "last": self.now - 49 * 60 * MINUTE,
            "count": 1,
        }
        self.state = {}

    def test_due_work_filters_owner_before_pagination(self):
        due_work = ROBUSTNESS["due_work"]
        item = {"owner": "robustness", "key": "alert", "state": "ready", "due": NOW}

        def factory(workspace, command, *args):
            self.assertEqual(command, "list")
            self.assertEqual(args[:3], ("--owner", "robustness", "--due"))
            return {"items": [item]}

        with patch.dict(due_work.__globals__, factory=factory):
            result = due_work("/fixture")
        self.assertTrue(result["coverage"]["complete"])
        self.assertEqual(result["items"], [item])

    def observe(self, opened, *, complete=True, recent=None):
        scope = {"main_repos": ["test"], "soak_repo": "test", "soak_pattern": "soak", "routes": {"test": []}}
        def settled_builds(scope, repo, pattern):
            return {"complete": True, "scanned": 1, "builds": [
                {"completed_ms": self.now - MINUTE, "result": "SUCCESS"},
            ]}

        def recent_alerts(scope, route, last_checkpoint, now):
            return recent or {}, [{"complete": True}], now

        def query(scope, route, *args):
            return opened, {"complete": complete}

        with patch.dict(self.scan.__globals__, settled_builds=settled_builds, recent_alerts=recent_alerts, query=query):
            return self.scan(self.state, self.now, scope)

    def test_scope_requires_verified_responder_ids(self):
        scope = {
            "site": "ops",
            "soak_repo": "test", "soak_pattern": "soak",
            "routes": {"Platform": ["team-0000000000"]},
        }
        with tempfile.TemporaryDirectory() as workspace:
            inventory = Path(workspace) / ".artifacts/software-factory/repositories.json"
            inventory.parent.mkdir(parents=True)
            inventory.write_text(json.dumps({
                "bitbucket_workspace": "acme",
                "repositories": {"test": ["reliability"], "agent-memory": ["intake", "review"]},
            }))
            path = Path(workspace) / "scope.json"
            path.write_text(json.dumps(scope))
            self.assertEqual(ROBUSTNESS["read_scope"](path, workspace), {
                **scope, "bitbucket_workspace": "acme", "main_repos": ["test"],
            })
            subprocess_result = subprocess.check_output([
                sys.executable, ROOT / "repository_scope.py", "--workspace", workspace, "--lane", "intake",
            ])
            self.assertEqual(json.loads(subprocess_result), {
                "bitbucket_workspace": "acme", "repositories": ["agent-memory"],
            })
            scope["routes"]["Platform"] = []
            path.write_text(json.dumps(scope))
            with self.assertRaisesRegex(ROBUSTNESS["IncompleteScan"], "routes"):
                ROBUSTNESS["read_scope"](path, workspace)

    def test_acknowledged_p1_stays_due_after_48_hours(self):
        result = self.observe({self.alert["id"]: self.alert})
        self.assertEqual(result["outcome"], "complete")
        self.assertEqual([item["alert_id"] for item in result["candidates"]], [self.alert["id"]])

    def test_keeps_recheck_on_partial_read_and_retires_on_complete_read(self):
        opened = {self.alert["id"]: self.alert}
        self.observe(opened)
        self.state["pending"][self.alert["group"]]["due"] = self.now + 30 * MINUTE
        self.assertEqual(self.observe(opened)["due_groups"], 0)
        result = self.observe({}, complete=False)
        self.assertEqual(result["outcome"], "partial")
        self.assertEqual(result["due_groups"], 0)
        self.assertIn(self.alert["group"], self.state["pending"])
        self.now += 31 * MINUTE
        self.assertEqual(self.observe({}, complete=False)["due_groups"], 1)
        self.assertEqual(self.observe({})["due_groups"], 0)
        self.assertEqual(self.state["pending"], {})

    def test_closed_alert_cannot_hide_an_unresolved_urgent_alert_in_same_group(self):
        ongoing = {**self.alert, "priority": "P2"}
        closed = {**self.alert, "id": "closed-p1", "status": "closed", "last": self.now - MINUTE}
        result = self.observe({ongoing["id"]: ongoing}, recent={closed["id"]: closed})
        self.assertEqual([item["alert_id"] for item in result["candidates"]], [ongoing["id"]])


if __name__ == "__main__":
    unittest.main()
