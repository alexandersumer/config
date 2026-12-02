#!/usr/bin/env python3
"""Sample Agent Platform robustness signals and keep a private triage checkpoint."""

import argparse
from collections import defaultdict
from datetime import datetime
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

from repository_scope import repository_scope


TWG = str(Path.home() / ".local/bin/twg")
WORKCTL = str(Path.home() / ".local/bin/workctl")
FOCUS_AREAS = (
    "release and main-branch health",
    "settled journey outcomes and SLO coverage",
    "capacity, latency and backlog headroom",
    "recovery and recurring incidents",
    "missing or misleading outcome telemetry",
)
MINUTE = 60_000
WINDOW = 90 * MINUTE
OVERLAP = 10 * MINUTE
PAGE_SIZE = 100
MAX_PAGES = 5
URGENT = {"P1", "P2"}
ACTIVE = {"open", "acked"}
PRIORITIES = {"P1", "P2", "P3", "P4", "P5"}
ID = re.compile(r"[A-Za-z0-9-]{10,100}")


class IncompleteScan(Exception):
    pass


def millis(value):
    if not isinstance(value, str):
        raise ValueError("alert time is missing")
    parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
    if parsed.tzinfo is None:
        raise ValueError("alert time has no timezone")
    return int(parsed.timestamp() * 1000)


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()[:24]


def provider_json(args):
    result = subprocess.run(
        [TWG, *args, "-o", "json", "--output-summary", "none"],
        env={**os.environ, "TWG_AGENT_DEFAULTS": "1", "NO_COLOR": "1", "TERM": "dumb"},
        stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=12,
    )
    try:
        payload = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise IncompleteScan(f"TWG returned no JSON (exit {result.returncode})") from error
    failed = isinstance(payload, dict) and (payload.get("error") or payload.get("ok") is False)
    if result.returncode or failed:
        error = payload.get("error") if isinstance(payload, dict) else None
        code = error.get("code", "provider error") if isinstance(error, dict) else "provider error"
        raise IncompleteScan(f"{code} (exit {result.returncode})")
    return payload


def normalize(row):
    alert_id = row["id"]
    if not ID.fullmatch(alert_id) or row["priority"] not in PRIORITIES:
        raise ValueError("invalid alert ID or priority")
    status = row["status"]
    if status not in ACTIVE | {"closed"}:
        raise ValueError("unknown alert status")
    source = row.get("source") or "unknown"
    title = (row.get("message") or "").splitlines()[:1]
    if source.startswith("Pollinator Check:"):
        family = source
    else:
        # SignalFx alert aliases identify occurrences, not the detector family.
        environment = sorted(tag for tag in row.get("tags", []) if tag.startswith("environment:"))
        if not environment:
            environment = re.findall(r"^Environment: ([\w-]+)$", row.get("message", ""), re.M)
        family = [source, title, environment]
    created = millis(row["createdAt"])
    received = max(created, millis(row.get("lastOccuredAt") or row["createdAt"]))
    count = row.get("count", 1)
    if type(count) is not int or count < 1:
        raise ValueError("invalid alert occurrence count")
    return {"id": alert_id, "group": digest(family), "priority": row["priority"],
            "status": status, "created": created, "last": received, "count": count}


def query(scope, route, name, expression, validate):
    alerts = {}
    total = None
    offset = 0
    source = f"{route} / {name}"
    try:
        for _ in range(MAX_PAGES):
            payload = provider_json(
                ["jsm", "alert", "query", "--site", scope["site"], "--query", f'responders: "{route}" AND {expression}',
                 "--limit", str(PAGE_SIZE), "--offset", str(offset), "--sort", "createdAt",
                 "--order", "asc"],
            )
            meta = payload["meta"]
            data = payload["data"]
            rows = data["values"]
            reported_total = meta["totalCount"]
            if (type(reported_total) is not int or reported_total < 0 or not isinstance(rows, list)
                    or len(rows) > PAGE_SIZE or meta.get("resultCount") != len(rows)
                    or meta.get("partial") or meta.get("truncated")):
                raise IncompleteScan("provider returned invalid or partial coverage metadata")
            if name == "recent alerts" and reported_total > MAX_PAGES * PAGE_SIZE:
                return alerts, {"source": source, "complete": False, "scanned": len(alerts),
                                "reason": "alert burst exceeds page budget", "too_wide": True}
            if total is not None and reported_total != total:
                raise IncompleteScan("provider count changed during pagination")
            total = reported_total
            for row in rows:
                alert = normalize(row)
                responders = {item["id"] for item in row["responders"] if item["type"] == "team"}
                if not responders.intersection(scope["routes"][route]):
                    raise IncompleteScan("alert responder differs from verified route")
                if not validate(alert) or alert["id"] in alerts:
                    raise IncompleteScan("duplicate or out-of-scope alert during pagination")
                alerts[alert["id"]] = alert
            offset += len(rows)
            next_page = data["links"]["next"]
            if offset == total and not next_page:
                return alerts, {"source": source, "complete": True, "scanned": offset}
            if not rows or not next_page or offset >= total:
                raise IncompleteScan("provider count and next-page link disagree")
        raise IncompleteScan("page budget exhausted")
    except subprocess.TimeoutExpired:
        reason = "TWG timed out after 12 seconds"
    except IncompleteScan as error:
        reason = str(error)
    except (KeyError, TypeError, AttributeError, ValueError, OSError):
        reason = "unexpected provider schema or unavailable TWG executable"
    return alerts, {"source": source, "complete": False, "scanned": len(alerts), "reason": reason}


def settled_builds(scope, repo, pattern):
    source = f"{repo} / {pattern} build sample"
    builds = []
    try:
        rows = provider_json(["bb", "pipeline", "query", "--workspace", scope["bitbucket_workspace"], "--repo", repo,
                              "--branch", "main", "--pattern", pattern, "--state", "COMPLETED", "--limit", "4"])
        if not isinstance(rows, list) or len(rows) > 4:
            raise ValueError("expected a bounded build sample")
        seen = set()
        for row in rows:
            number = row["build_number"]
            target = row["target"]
            revision = target["commit"]["hash"]
            status = row["state"]["result"]["name"]
            if (type(number) is not int or number < 1 or number in seen or target["ref_name"] != "main"
                    or target["selector"]["pattern"] != pattern or row["state"]["name"] != "COMPLETED"
                    or not re.fullmatch(r"[0-9a-f]{40}", revision)
                    or not re.fullmatch(r"[A-Z_]{3,24}", status)):
                raise ValueError("build differs from requested branch, selector, or state")
            seen.add(number)
            builds.append({"number": number, "revision": revision, "result": status,
                           "completed_ms": millis(row["completed_on"]),
                           "url": f"https://bitbucket.org/{scope['bitbucket_workspace']}/{repo}/pipelines/results/{number}"})
        coverage = {"source": source, "complete": True, "scanned": len(builds)}
        if not builds:
            coverage.update(complete=False, reason="no settled runs returned for configured selector")
    except subprocess.TimeoutExpired:
        coverage = {"source": source, "complete": False, "scanned": len(builds), "reason": "TWG timed out"}
    except IncompleteScan as error:
        coverage = {"source": source, "complete": False, "scanned": len(builds), "reason": str(error)}
    except (KeyError, TypeError, AttributeError, ValueError, OSError):
        coverage = {"source": source, "complete": False, "scanned": len(builds), "reason": "unexpected pipeline schema or scope"}
    return {**coverage, "builds": sorted(builds, key=lambda build: -build["completed_ms"])}


def recent_alerts(scope, route, last_checkpoint, now):
    start = min(now - WINDOW, last_checkpoint - OVERLAP) if last_checkpoint is not None else now - WINDOW
    end = now
    coverage = []
    if now - start > 24 * 60 * MINUTE:
        coverage.append({"source": f"{route} / catch-up", "complete": False, "scanned": 0,
                         "reason": "outage exceeded the 24-hour catch-up limit",
                         "unscanned_ms": [start, now - WINDOW]})
        start = now - WINDOW
    elif now - start > 2 * WINDOW:
        end = start + 2 * WINDOW
    for attempt in range(3):
        recent, recent_result = query(scope, route, "recent alerts", f"createdAt >= {start} AND createdAt < {end}",
                                      lambda alert: start <= alert["created"] < end)
        if not recent_result.pop("too_wide", False) or end - start <= MINUTE or attempt == 2:
            break
        checkpoint_overlap = last_checkpoint - OVERLAP if last_checkpoint is not None else start
        if start < checkpoint_overlap < end:
            start = checkpoint_overlap
        else:
            end = start + (end - start) // 2
    coverage.append({**recent_result, "window_ms": [start, end]})
    if end < now:
        coverage.append({"source": f"{route} / catch-up", "complete": False, "scanned": 0,
                         "reason": "catch-up window remains", "unscanned_ms": [end, now]})
    checkpoint = max(end, last_checkpoint or end) if recent_result["complete"] else last_checkpoint
    return recent, coverage, checkpoint


def active_urgent(alert):
    return alert["priority"] in URGENT and alert["status"] in ACTIVE


def scan(state, now, scope, work=None):
    main_repos = scope["main_repos"]
    repo_index = state.get("next_repo", 0) % len(main_repos)
    focus_index = state.get("next_focus", 0)
    focus = FOCUS_AREAS[focus_index]
    soak = settled_builds(scope, scope["soak_repo"], scope["soak_pattern"])
    if soak["complete"] and soak["builds"][0]["completed_ms"] < now - 4 * 60 * MINUTE:
        soak.update(complete=False, reason="latest settled soak is over four hours old")
    samples = [soak, settled_builds(scope, main_repos[repo_index], "main")]
    state["next_repo"] = (repo_index + 1) % len(main_repos)
    state["next_focus"] = (focus_index + 1) % len(FOCUS_AREAS)
    coverage = [{key: value for key, value in sample.items() if key != "builds"} for sample in samples]
    owned_work = work["items"] if work else []
    if work:
        coverage.append(work["coverage"])
    found = {}
    watermarks = state.setdefault("watermarks", {})
    ongoing_complete = True
    ongoing_ids = set()
    for route in scope["routes"]:
        recent, results, checkpoint = recent_alerts(scope, route, watermarks.get(route), now)
        opened, ongoing = query(scope, route, "open P1/P2", "status:open AND (priority:P1 OR priority:P2)",
                                lambda alert: alert["priority"] in URGENT and alert["status"] in ACTIVE)
        ongoing_complete &= ongoing["complete"]
        ongoing_ids.update(opened)
        watermarks[route] = checkpoint
        coverage.extend([*results, ongoing])
        found.update(recent | opened)

    groups = defaultdict(list)
    for alert in found.values():
        groups[alert["group"]].append(alert)
    pending = {}
    for key, item in state.get("pending", {}).items():
        if active_urgent(item):
            current = found.get(item["alert_id"])
            if current is not None and not active_urgent(current):
                continue
            if ongoing_complete and item["alert_id"] not in ongoing_ids:
                continue
        elif item["expires"] <= now:
            continue
        pending[key] = item
    for group, alerts in groups.items():
        top = min(alerts, key=lambda alert: (not active_urgent(alert), alert["priority"],
                                             alert["status"] not in ACTIVE, -alert["last"]))
        is_urgent = top["priority"] in URGENT
        latest = max(alert["last"] for alert in alerts if not active_urgent(top) or active_urgent(alert))
        active = top["status"] in ACTIVE
        repeated = sum(alert["count"] for alert in alerts)
        fresh = latest >= now - 48 * 60 * MINUTE
        actionable_recent = is_urgent or (top["priority"] in {"P3", "P4"} and (
            repeated >= 3 or (active and top["created"] <= now - 30 * MINUTE)))
        if not active_urgent(top) and not (fresh and actionable_recent):
            continue
        previous = pending.get(group, {})
        if latest < previous.get("last_ms", 0):
            continue
        version_fields = [top["id"], top["priority"], top["status"], latest]
        version = "v2:" + digest([*version_fields, top["count"]])
        legacy_version = digest([*version_fields, previous.get("occurrences")])
        due = previous.get("due", 0) if previous.get("version") in (version, legacy_version) else 0
        pending[group] = {"group": group, "version": version, "alert_id": top["id"],
                          "priority": top["priority"], "status": top["status"], "last_ms": latest,
                          "occurrences": repeated, "due": due, "expires": latest + 48 * 60 * MINUTE}

    ranked = sorted(pending.values(), key=lambda item: (item["priority"], item["status"] not in ACTIVE,
                                                        item["due"] > now, -item["last_ms"]))
    urgent = [item for item in ranked if active_urgent(item)]
    other = [item for item in ranked if not active_urgent(item)]
    retained = urgent + other[:max(0, 256 - len(urgent))]
    if len(retained) < len(ranked):
        coverage.append({"source": "triage queue", "complete": False, "scanned": len(ranked),
                         "reason": "triage backlog exceeded the 256-group limit"})
    state["pending"] = {item["group"]: item for item in retained}
    candidates = [item for item in retained if item["due"] <= now]
    complete = all(result["complete"] for result in coverage)
    outcome = "complete" if complete else "partial" if any(result["complete"] for result in coverage) or found else "failed"
    carried = sum(item["alert_id"] not in found for item in retained)
    builds_scanned = sum(sample["scanned"] for sample in samples)
    adverse_builds = sum(
        bool(sample["builds"] and sample["builds"][0]["result"] in {"FAILED", "ERROR"}
             and sample["builds"][0]["completed_ms"] > now - 4 * 60 * MINUTE)
        for sample in samples
    )
    actionable_work = [item for item in owned_work if item["state"] != "blocked"]
    receipt = {"at_ms": now, "outcome": outcome, "coverage": coverage,
               "focus": focus, "distinct_alerts": len(found), "due_groups": len(candidates),
               "scanned": len(found) + builds_scanned + carried + len(owned_work),
               "eligible": len(candidates) + adverse_builds + len(actionable_work)}
    state["receipts"] = [*state.get("receipts", [])[-47:], receipt]
    return {**receipt, "candidates": candidates[:3], "build_samples": samples, "due_work": owned_work[:3]}


def save(state, checkpoint):
    with tempfile.NamedTemporaryFile(mode="w", dir=checkpoint.parent, prefix=".checkpoint-", delete=False) as stream:
        temp = Path(stream.name)
        try:
            json.dump(state, stream, separators=(",", ":"))
            stream.flush()
            os.fsync(stream.fileno())
            os.replace(temp, checkpoint)
        finally:
            temp.unlink(missing_ok=True)


def factory(workspace, *args):
    operation = f"workctl factory {args[0]}"
    try:
        process = subprocess.run(
            [WORKCTL, "--json", "factory", "--workspace", str(workspace), *args],
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=8,
        )
        result = json.loads(process.stdout)
        if process.returncode:
            raise ValueError(result.get("error") or f"exit {process.returncode}")
        return result
    except (OSError, subprocess.TimeoutExpired, ValueError, AttributeError) as error:
        raise IncompleteScan(f"{operation}: {str(error).splitlines()[0][:250]}") from error


def due_work(workspace):
    source = "workctl / due sweep criteria"
    owned = {}
    order = {"active": 0, "ready": 1, "waiting": 2, "blocked": 3}
    try:
        for offset in (0, 200, 400):
            page = factory(workspace, "list", "--owner", "robustness", "--due", "--limit", "200", "--offset", str(offset))["items"]
            if not isinstance(page, list) or len(page) > 200:
                raise ValueError("unexpected work list")
            for item in page:
                if item["owner"] != "robustness":
                    continue
                key = item["key"]
                if (not isinstance(key, str) or not key or item["state"] not in order
                        or type(item["due"]) is not int):
                    raise ValueError("invalid owned work record")
                if key in owned:
                    raise IncompleteScan("work list changed during pagination")
                owned[key] = item
            if len(page) < 200:
                coverage = {"source": source, "complete": True, "scanned": len(owned)}
                break
        else:
            raise IncompleteScan("work list exceeded the page budget")
    except (KeyError, TypeError, ValueError, IncompleteScan) as error:
        reason = str(error) if isinstance(error, IncompleteScan) else "unexpected factory work list"
        coverage = {"source": source, "complete": False, "scanned": len(owned), "reason": reason}
    return {"coverage": coverage, "items": sorted(owned.values(),
                                                 key=lambda item: (order[item["state"]], item["due"], item["key"]))}


def scan_with_receipt(state, now, workspace, checkpoint):
    run = None
    issue = None
    try:
        receipt = factory(workspace, "begin", "robustness")
        if type(receipt.get("run")) is not int or receipt["run"] < 1:
            raise IncompleteScan("workctl factory begin: invalid run receipt")
        run = str(receipt["run"])
    except IncompleteScan as error:
        issue = str(error)
    try:
        result = scan(state, now, read_scope(checkpoint.with_name("scope.json"), workspace), due_work(workspace))
        if run:
            result["factory_run"] = int(run)
            state["receipts"][-1]["factory_run"] = int(run)
        save(state, checkpoint)
    except Exception:
        if run:
            try:
                factory(workspace, "finish", run, "failed", "--detail", "Robustness scanner could not finish or save its checkpoint")
            except IncompleteScan as error:
                print(error, file=sys.stderr)
        raise

    if run:
        gaps = [f"{item['source']}: {item['reason']}" for item in result["coverage"] if not item["complete"]]
        detail = "; ".join(gaps) if gaps else "Read due sweep work, alert routes, settled ALTA soak, and rotating main-branch samples"
        try:
            factory(workspace, "finish", run, result["outcome"], "--scanned", str(result["scanned"]),
                    "--eligible", str(result["eligible"]), "--detail", detail[:550])
        except IncompleteScan as error:
            issue = str(error)
    if issue:
        result["factory_error"] = issue
    return result


def read_scope(path, workspace):
    try:
        scope = json.loads(path.read_text())
        for key in ("site", "soak_repo", "soak_pattern"):
            if not re.fullmatch(r"[a-zA-Z0-9_.-]+", scope[key]):
                raise ValueError(key)
        inventory = repository_scope(workspace, "reliability")
        repos = inventory["repositories"]
        routes = scope["routes"]
        if not repos or scope["soak_repo"] not in repos:
            raise ValueError("reliability scope needs main repositories and its soak repository")
        if not isinstance(routes, dict) or not routes or any(
            not re.fullmatch(r"[a-zA-Z0-9 _.()-]+", route)
            or not isinstance(teams, list) or not teams
            or any(not ID.fullmatch(team) for team in teams)
            for route, teams in routes.items()
        ):
            raise ValueError("routes")
        return {**scope, "bitbucket_workspace": inventory["bitbucket_workspace"], "main_repos": repos}
    except (OSError, ValueError, TypeError, KeyError) as error:
        raise IncompleteScan(f"read robustness scope at {path}: {error}") from error


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", type=Path, default=Path.home() / "atlassian")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("scan")
    record = commands.add_parser("record")
    record.add_argument("group")
    record.add_argument("version")
    record.add_argument("minutes", type=int, choices=(30, 60, 240))
    args = parser.parse_args()
    os.umask(0o077)
    root = args.workspace / ".artifacts/software-factory/reliability"
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    checkpoint = root / "checkpoint.json"
    with (root / "checkpoint.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            parser.exit(75, "Agent Platform alert checkpoint is in use\n")
        state = json.loads(checkpoint.read_text()) if checkpoint.exists() else {"version": 1}
        if state.get("version") != 1:
            parser.exit(1, "Unrecognized Agent Platform alert checkpoint\n")
        now = int(time.time() * 1000)
        if args.command == "scan":
            try:
                outcome = scan_with_receipt(state, now, args.workspace, checkpoint)
            except IncompleteScan as error:
                parser.exit(1, f"{error}\n")
        else:
            item = state.get("pending", {}).get(args.group)
            if item is None or item["version"] != args.version:
                parser.exit(1, "Agent Platform alert group changed or is no longer pending\n")
            item["due"] = now + args.minutes * MINUTE
            outcome = {"group": args.group, "recheck_ms": item["due"]}
            save(state, checkpoint)
        print(json.dumps(outcome))


if __name__ == "__main__":
    main()
