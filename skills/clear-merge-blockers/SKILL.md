---
name: clear-merge-blockers
description: "Clear PR merge blockers by persistently driving one concrete blocker at a time until provider-proven green CI or an exact human/policy/tooling blocker: failed CI, actionable review comments/tasks, conflicts, branch update requirements, or pending gates. Use also when asked to address or fix review comments on a pull request."
---

## Proof policy

Reuse proof only when it is visible, same-scope, after the last relevant edit, and not invalidated by touched files, config, dependencies, fixtures, generated output, runtime state, or environment. Otherwise run the narrowest check that proves the claim, artifact, or behavior; broaden only when risk or policy requires it. Final reports must separate reused proof, new commands, and checks not run.

Clear merge blockers for `$ARGUMENTS` or the current branch's review. Work the next actionable blocker. Put a held action aside while independent fixes, gate checks, or authorized task closures can proceed.

## Authorization

A read-only request permits evidence gathering. A request to clear blockers authorizes the normal fixes and verification for that PR: isolated edits, coherent commits, repository-supported integration of the exact PR target, non-force pushes to the verified source branch, and required-check reruns when allowed. Follow the task and metadata rules below for provider updates.

Do not create branches, open reviews, merge PRs, force-push, reset, discard, stash, rebase a published branch, resolve review threads, dismiss reviews, approve, post replies, or merge/restart a merge queue unless explicitly requested. Stop before any write on `main`, `master`, or the resolved remote default branch unless the user named it as the write target.

## Claims and persistence

Never say or imply `done`, `cleared`, `unblocked`, `merge-ready`, `all green`, `passing`, or `no blockers` unless the terminal state gate proves `green` from current provider data. `CI is green` requires current-sha CI gates proven terminal-success; pair it with the merge-blocker state when non-CI blockers remain. Local checks never prove hosted CI, required gates, mergeability, approvals, or policy.

A clear/fix/iterate request ends only at provider-proven `green` or when a human/policy/tooling blocker makes safe progress impossible. "No local changes left" is not an exit. Do not give a final response while `needs-local-fix` or `waiting` has a safe next action. If the host has an active-goal mechanism and the user asked to keep going until green, complete it only at `green` and block it only on a repeated exact blocker or a hard execution limit.

A bounded wait is sized to the gate's expected remaining runtime, not a tight poll, and happens inside the turn: block on a watch command or a sleep-and-check loop, and hand it to a background job only on a host that resumes you by itself when the job exits. Ending the turn is not a wait. A gate with no provider progress well beyond its normal runtime is stuck: report `waiting` with gate, SHA, and elapsed time. New user input claiming CI changed is fresh evidence: end the wait, refresh the exact gate, and do not report from older data.

## Blocking native tasks and holds

Read the current PR description and native tasks before classifying readiness. A request to clear blockers includes resolving a completed native task when repository rules and task ownership allow it. Verify the fix on the published head and read back the task's resolved state, even when the fix was already present. A dependency or release hold clears on the exact milestone and by its named authority. A manual hold stays open for its named actor. Use the shared factory guide to retain the due action for unresolved tasks while continuing independent fixes and CI work.

## Provider reconciliation

Current-sha red wins. Any merge-relevant `FAILED`, `ERROR`, rejected, or timed-out signal for the latest source SHA means `needs-local-fix` until proven stale, superseded by a newer green run of the same gate, or unrelated with evidence; pending or missing signals elsewhere do not override it. When surfaces disagree, query the exact gate and reconcile by SHA, gate name/key, build number/UUID, and completion time. If logs are unavailable but a current red summary exists, keep it as the active blocker and report the log-access gap.

For Bitbucket, collect both PR `_statuses` and the pipeline runs for the source branch/SHA. Save the PR with `twg bb prs get <id> --statuses -o json --output-file <pr.json>`; terminal output may be a YAML summary rather than JSON. A `FAILED` status with a pipeline URL or build number is red evidence; fetch pipeline detail and logs next.

## Terminal state gate

Each refresh ends in exactly one state:

- `needs-local-fix`: a current conflict, update requirement, failed check, or correct unresolved review comment has a safe local action.
- `waiting`: a required or user-relevant gate is queued, pending, running, missing, skipped, or canceled, and a bounded wait/refresh or one safe rerun remains.
- `human-blocked`: approval, draft, changes-requested, Jira, compliance, ownership, permission, or policy needs human/system action.
- `tooling-blocked`: provider data, logs, the required-gate list, the current SHA, or auth cannot be obtained after the allowed retry/auth step.
- `green`: every merge-relevant gate is current and terminal-success, with nothing red, pending, missing, skipped, canceled, stale, or unknown.

CI state (`green`, `red`, `waiting`, `unknown`) covers current-sha CI gates only; CI can be `green` while merge-blocker state is `human-blocked`.

Before claiming `green`, prove from provider data: the review id, source/target branches, source SHA, and any merge queue or synthetic-merge SHA; that every checked status belongs to the latest of those SHAs; that every visible current-sha check, pipeline, merge queue run, synthetic-merge run, and custom gate is terminal success or evidenced non-applicable/superseded (include non-required ones if the user asked for all pipelines); that mergeability, update, and conflict state are satisfied; and that required comments/tasks, approvals, draft/changes-requested, Jira/compliance/custom gates, and permissions are satisfied or explicitly absent. If the required-gate set cannot be enumerated, the state is `tooling-blocked`.

### CI green helper

Run the bundled helper on the CI snapshot before a final classification. A partial snapshot can prove red; only a complete one can prove green. It does not check approvals, policy, or mergeability. Resolve the skill directory from the loaded `clear-merge-blockers/SKILL.md`, not the target repository:

```bash
python3 <skill-directory>/scripts/ci_green_gate.py <snapshot.json>
```

If the path resolved inside the target repo, fix the path and rerun; do not report the helper as absent.

The snapshot is a JSON object. A saved provider payload works as-is for proving red; add the completeness flags only after verifying what they assert:

- `head_sha`: the latest source SHA (Bitbucket `source.commit.hash` is also read).
- `merge_sha`, `synthetic_sha`, `merge_queue_sha`: include every identified latest alternate SHA that must be green; a gate entry on that SHA is not a substitute for declaring it here.
- `relevant_shas_complete: true`: only after identifying the complete relevant SHA set and declaring every alternate SHA above.
- `provider_snapshot_complete: true`: only after enumerating the provider gate set for those SHAs.
- `checks`, `pipelines`, `statuses`, `gates`, or Bitbucket `_statuses`: entries with `name`, `state` or `conclusion`, `sha` or `commit` when available, and `required` when known. Pipeline `target.commit.hash` is read too.
- `scoped_to_head: true`: only when the query was scoped to the latest SHA and gates expose no SHAs, as with PR `_statuses`.

```json
{"head_sha": "abc1234", "relevant_shas_complete": true, "provider_snapshot_complete": true, "scoped_to_head": true, "statuses": [{"name": "build", "state": "SUCCESSFUL", "required": true}]}
```

Exit 0 means complete and green for the latest SHA; nonzero output is blocker evidence. If the helper cannot run after resolving the path, apply its same SHA, completeness, and terminal-state checks directly to fresh provider evidence. Only missing evidence limits the classification.

## One active blocker

Before deep investigation or editing, name exactly one active blocker: type (`conflict`, `update-required`, `failed-check`, `comment-task`, `missing-or-pending-gate`, `human-policy`, `tooling-blocked`), id (PR plus check/pipeline UUID, comment/task id, conflict path, or gate), latest relevant SHA(s), the original provider evidence, and the next action. If the exact gate or identity is still unknown, use the first evidence-backed diagnostic that can identify it. Distinguish a diagnostic result from a fix or provider-state change.

## Blocker snapshot

1. If `$ARGUMENTS` names a PR, check, comment, file, conflict, pasted failure, or gate, make it the active blocker and inspect only enough surrounding state to act safely.
2. Otherwise take one bounded snapshot: branch, upstream, remote default, working tree, unpushed commits, PR id, source/target branches, latest source SHA, mergeability/conflict/update state, current-sha checks and gates with required flags, unresolved comments and tasks, approval/draft state, and Jira/compliance messages. Read code, diffs, and logs only for the active blocker.
3. Before any local write, resolve the review source repository, branch, head SHA, and the remote and destination ref that would receive the push. Prove that the selected remote has exactly one push URL identifying the review source repository, the destination ref is the review source branch, and the working revision is the provider head or includes it with only coherent local commits ahead. Reuse a matching task worktree, or use an isolated worktree from the verified source revision when the current checkout is dirty, on another branch, or unavailable. Check for newer source work or an active writer before editing. This skill does not authorize switching branches in the user's checkout.
4. Ignore stale, resolved, outdated, or other-branch signals unless they still describe the active blocker. When the target or evidence is missing, try the exact provider or local source that can recover it. If it remains missing, finish the independent paths and name the missing evidence.

Pick the first actionable blocker in this order unless the user named a narrower focus: conflicts or update-required; failed required or merge-blocking checks, including merge queue and synthetic-merge runs; actionable unresolved comments (people or bots) and required tasks; missing/skipped/canceled/pending required gates. Track unresolved human, policy, and tooling dependencies while working the rest. Refresh only the evidence affected by a push, rerun, target update, or completed wait. Recheck comments when fresh activity may affect the next action.

## Playbooks

### Conflict or update required

1. Use the exact remote target branch from the PR, else the resolved remote default. Never merge a local target branch.
2. Preserve unrelated changes. Finish the intended batch or perform the merge in an isolated worktree from the verified source revision.
3. Fetch the remote target. Take the update strategy from repo docs, branch policy, or sibling practice. If it requires rebase, linear history, or force-push, stop unless authorized; otherwise merge.
4. Resolve conflicts preserving branch intent and incoming changes; never pick a side wholesale. Read both sides' history (`git log --merge -p -- <file>`). Accept incoming removals of flags, dead code, or deprecated APIs this branch did not introduce, and adapt branch code.
5. Search for remaining markers, run the most relevant check on the merge result, fix merge-caused failures, require `git ls-files -u` to be empty, then commit.

### Failed check

1. Capture the failing source before editing: gate, URL/UUID, SHA, command, step, exit code, diagnostic, and key log lines. If logs are inaccessible, recover the exact credential and retry once. Try a supported equivalent provider view or reproduce the failing step locally. If the cause remains unknown, retain that blocker and work other actionable items.
2. Timeouts, worker loss, outages, rate limits, or known nondeterminism without branch-caused evidence are infrastructure: one safe rerun or bounded wait, no code edits.
3. Reproduce with the closest local command when feasible; otherwise work from CI evidence and state the gap.
4. Fix the root cause. No suppressions, baselines, skipped/weakened tests, sleeps, broad catches, silent fallbacks, fake success exits, or retry wrappers that hide deterministic defects.
5. Prove the fix with the check tied to the original diagnostic; a broad command counts only if it demonstrably covers it. Do not rerun a required check already green for the latest SHA.

### Review comment or task

Fetch unresolved comments once per source SHA and classify each from evidence:

- `correct`: a real defect, missing requirement, broken contract, repo convention violation, or meaningful test gap.
- `unclear`: the requested change is ambiguous after reading the code, diff, tests, and requirements.
- `subjective`: a preference without a repo rule, product requirement, or concrete risk.
- `wrong`: contradicted by code, tests, requirements, accepted branch intent, or a newer change.
- `YAGNI`: ceremony, options, abstraction, or polish this change does not need.
- `already-addressed`: the effective diff or a later commit already satisfies it.

Fix `correct` comments in the smallest coherent batch, grouped by root cause, with correctness, test, build, and API-contract problems first. Add or update a targeted test when a comment identifies a realistic regression that existing coverage misses. Ask one concise question for `unclear` ones. For a native task classified `already-addressed`, take the authorized closure action above. Leave other findings unless the user chooses otherwise. Do not resolve review threads, reply, or dismiss reviews unless asked.

### Missing, skipped, canceled, or pending gate

Identify the gate, SHA, state, and whether it is required. Rerun a missing, skipped, or canceled gate once for that unchanged state when allowed; otherwise wait. Never rerun the same unchanged state twice. After each wait, refresh every surface that fed the active blocker and reconcile red against pending. Stop at `waiting` only for a status-only request, an explicit limit, a stuck gate, blocked provider access, or a state that needs human action.

### Human, policy, or tooling blocker

Verify that the named action is actually required, then request it through the authorized route. For a missing approval without permission to contact the reviewer, draft the exact request using `write-review-request`. Continue work that the approval does not gate.

## Publish and refresh

1. Commit and push only when the intended source changes. Stage the blocker-fix or target-update changes and isolate them from unrelated work. Ask only when their scope cannot be separated safely.
2. Commit with a grounded Conventional Commit subject; the default merge message is fine for a target merge.
3. Push with `git push <selected-remote> HEAD:<review-source-branch>`. Set upstream only for the matching named local branch when needed. If the pushed fixes change what the PR does, regenerate its title and description with `branch-description` and update the PR within the existing authorization, carrying forward active holds.
4. After a push, update, rerun, or wait, refresh one bounded snapshot for the latest SHAs across every previously observed surface. Close proven complete native tasks when authorized, then refresh the affected gates. Never collapse `waiting`, red non-required CI, or unknown data into "no local-fixable blockers" without naming the remaining state.

Each loop must follow a fix, target update, rerun, bounded wait, narrowed hypothesis, or new evidence; never blindly refetch, rerun, repush, or restart merge queues.

## Final

Finish only at `green`, `human-blocked`, `tooling-blocked`, or `waiting` under a stop condition above. Lead with CI state and merge-blocker state together. Report the target, latest checked SHAs, remaining gates or human actions, helper and provider evidence, fixes and proof, comments addressed or left with reasons, commit/push/rerun results, and evidence gaps. Keep it concise.
