#!/usr/bin/env python3
"""Select and reserve work from the shared factory builder queue."""

import argparse
import json
import subprocess
import time
from pathlib import Path


WORKCTL = str(Path.home() / ".local/bin/workctl")
WORKSPACE = str(Path.home() / "atlassian")
BUILDER = "factory:resume:builder"
OUTCOME_FIELDS = ("baseline", "signal", "decision", "impact")


class IntakeError(Exception):
    pass


def factory(workspace, *args):
    try:
        process = subprocess.run(
            [WORKCTL, "--json", "factory", "--workspace", workspace, *args],
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=10,
        )
        result = json.loads(process.stdout)
    except (OSError, subprocess.TimeoutExpired, ValueError) as error:
        raise IntakeError(f"factory {args[0]}: {error}") from error
    if not isinstance(result, dict):
        raise IntakeError(f"factory {args[0]}: unexpected response")
    if process.returncode or result.get("error"):
        raise IntakeError(f"factory {args[0]}: {result.get('error') or 'command failed'}")
    return result


def queue(workspace, mode):
    items = {}
    states = ("active", "ready") if mode == "start" else ("active", "waiting", "blocked")
    for state in states:
        for offset in (0, 200, 400):
            page = factory(workspace, "list", "--owner", "resume", "--state", state, "--limit", "200", "--offset", str(offset)).get("items")
            if not isinstance(page, list) or len(page) > 200:
                raise IntakeError("unexpected factory work page")
            for item in page:
                if not isinstance(item, dict) or item.get("state") != state:
                    raise IntakeError("factory returned work outside the requested state")
                if item.get("owner") != "resume":
                    continue
                key = item.get("key")
                if (not isinstance(key, str) or not key or type(item.get("due")) is not int
                        or not isinstance(item.get("source"), str) or key in items):
                    raise IntakeError("invalid or duplicated coordinator work record")
                items[key] = item
            if len(page) < 200:
                break
        else:
            raise IntakeError(f"{state} coordinator work exceeded the read budget")

    now = int(time.time())
    active = sorted((item for item in items.values() if item["state"] == "active"), key=order)
    due = sorted((item for item in items.values() if item["due"] <= now), key=order)
    if mode == "start":
        selected = [] if active else due
        recheck = []
    else:
        selected = [item for item in due if item["state"] == "active"]
        recheck = [item for item in due if item["state"] in {"waiting", "blocked"}]
    return {"scanned": len(items), "active": [item["key"] for item in active],
            "runnable": [item for item in selected if runnable(item)],
            "recheck": recheck,
            "needs_readiness": [item for item in selected if not runnable(item)]}


def order(item):
    return item["source"] != "explicit", item["due"], item["key"]


def runnable(item):
    if item["source"] == "explicit":
        return True
    return item.get("admitted") is True and all(
        isinstance(item.get(field), str) and item[field].strip() for field in OUTCOME_FIELDS
    )


def reserve(workspace, mode, key, prerequisite_verified):
    lease = factory(workspace, "claim", BUILDER, f"factory-{mode}", "--seconds", "1800")
    token = lease.get("claim")
    if not isinstance(token, str) or not token or lease.get("resource") != BUILDER:
        raise IntakeError("unexpected builder claim receipt")
    try:
        current = queue(workspace, mode)
        available = current["runnable"]
        if mode == "resume" and prerequisite_verified and not current["active"]:
            available += [item for item in current["recheck"] if runnable(item)]
        item = next((item for item in available if item["key"] == key), None)
        if item is None:
            raise IntakeError("work is no longer runnable or another build owns the slot")
        if item["state"] != "active":
            fields = ("repo", "source", "criterion", "owner", "next_action", "capability", "due", "evidence")
            args = ["put", key, "--state", "active"]
            for field in fields:
                args.extend(("--" + field.replace("_", "-"), str(item[field])))
            result = factory(workspace, *args)
            if result.get("key") != key or result.get("state") != "active":
                raise IntakeError("unexpected work reservation receipt")
            item["state"] = "active"
    except (IntakeError, KeyError) as error:
        try:
            factory(workspace, "release", token)
        except IntakeError as release_error:
            raise IntakeError(f"{error}; {release_error}") from error
        raise IntakeError(str(error)) from error
    return {"claim": token, "expires": lease["expires"], "item": item}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", default=WORKSPACE)
    parser.add_argument("--mode", choices=("start", "resume"), default="resume")
    commands = parser.add_subparsers(dest="action", required=True)
    commands.add_parser("queue")
    reservation = commands.add_parser("reserve")
    reservation.add_argument("key")
    reservation.add_argument("--prerequisite-verified", action="store_true")
    args = parser.parse_args()
    try:
        if args.action == "queue":
            result = queue(args.workspace, args.mode)
            for field in ("runnable", "recheck", "needs_readiness"):
                result[f"{field}_count"] = len(result[field])
                result[field] = result[field][:5]
        else:
            result = reserve(args.workspace, args.mode, args.key, args.prerequisite_verified)
    except IntakeError as error:
        parser.exit(1, f"resume intake: {error}\n")
    print(json.dumps(result))


if __name__ == "__main__":
    main()
