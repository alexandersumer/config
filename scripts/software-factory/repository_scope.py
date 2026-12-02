#!/usr/bin/env python3
"""Read the workspace's shared Agent Platform repository inventory."""

import argparse
import json
import re
from pathlib import Path

LANES = {"intake", "merge", "reliability", "review", "rollout"}
SLUG = re.compile(r"[a-z0-9_.-]+")


def repository_scope(workspace, lane):
    path = Path(workspace) / ".artifacts/software-factory/repositories.json"
    try:
        scope = json.loads(path.read_text())
        provider_workspace = scope["bitbucket_workspace"]
        repositories = scope["repositories"]
        if not SLUG.fullmatch(provider_workspace) or not isinstance(repositories, dict):
            raise ValueError("invalid Bitbucket workspace or repository map")
        for repo, lanes in repositories.items():
            if (not SLUG.fullmatch(repo) or not isinstance(lanes, list) or not lanes
                    or any(value not in LANES for value in lanes)):
                raise ValueError(f"invalid discovery lanes for {repo}")
        return {
            "bitbucket_workspace": provider_workspace,
            "repositories": [repo for repo, lanes in repositories.items() if lane in lanes],
        }
    except (OSError, ValueError, TypeError, KeyError) as error:
        raise ValueError(f"read repository scope at {path}: {error}") from error


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", type=Path, required=True)
    parser.add_argument("--lane", choices=sorted(LANES), required=True)
    args = parser.parse_args()
    try:
        print(json.dumps(repository_scope(args.workspace, args.lane)))
    except ValueError as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
