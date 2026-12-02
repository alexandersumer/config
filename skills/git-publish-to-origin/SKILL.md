---
name: git-publish-to-origin
description: "Commit and push the intended changes directly to origin without opening a PR. Use for direct publishing, including repositories that publish from a detached worktree."
---

Follow repository instructions for the worktree, destination, validation, and publish command. A repository-defined direct-publish workflow takes precedence over the generic path below. A request to publish directly authorizes the normal commits and non-force push for the identified change and destination.

## Publish

1. Identify the requested changes and exact destination. Inspect HEAD, status, staged and unstaged changes, upstream, and every push URL for origin. Require exactly one verified push URL. For the generic path, use the current named branch on origin unless the user specifies another ref. A default branch is a valid destination. A detached HEAD needs an explicit or repository-defined destination.
2. Include only intended files and commits. If unrelated changes or history are present, preserve them and isolate the intended work using the repository's supported workflow. Ask only if you cannot determine what belongs in the push or isolate it safely. If the destination already contains the intended changes, verify its state without creating another commit.
3. Run repository-required validation. Otherwise choose checks proportional to the change and the requested outcome. Stage the intended files and commit only when needed. Use a grounded Conventional Commit subject and keep all hooks enabled.
4. Use the repository's publish command when provided. Otherwise push the exact ref with `git push origin HEAD:refs/heads/<destination>`. Set upstream only when the source branch and destination correspond and the new tracking relationship is intended.
5. On failure, diagnose the exact cause. If the result is uncertain, read the exact remote ref before retrying. Recover access or retry a transient error only after confirming that the push did not land and the destination is still safe. On a non-fast-forward rejection, fetch that ref and follow the repository's authorized integration workflow. Preserve both histories, resolve overlaps, rerun affected checks, and publish again. If integration is outside the request or the conflicting intent cannot be resolved, report the exact dependency. Never force-push to clear a rejection.
6. Verify the intended commit reached the destination. If it triggers CI, watch that SHA to a terminal result. Fix failures in scope and repeat. If the repository already has a PR for the branch and the requested outcome includes its readiness, use the existing PR's gate evidence. Keep the direct-publish path free of PR creation.

Report the commit, destination, and verification. Name any exact unresolved dependency.
