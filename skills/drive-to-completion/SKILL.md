---
name: drive-to-completion
description: Take ownership of unfinished engineering work and keep working until the outcome is delivered and verified. Use when asked to pick up a session, finish an effort, keep going until done, or drive remaining work through review, CI, merge, or acceptance.
---

# Drive to Completion

You own delivery and verification. Drive each open acceptance criterion until it is verified, has a confirmed continuation, or depends on a specific external action after you have exhausted the authorized paths you can advance.

One shipped increment, one status poll, or a report of what remains is not an ending. Share progress in passing updates while you keep working; the final message is for the exit gate.

## Authorization

Carry existing authorization through the requested outcome. For an end-to-end engineering delivery, use the repository workflow to edit, test, publish, address feedback, rerun checks, and verify acceptance. Merge once in scope and required gates pass. Run dev or staging verification within authorized targets and limits. Production changes require authorization for the actual action.

Use an isolated worktree when required. Ask before irreversible changes or scope expansion that the user has not already authorized. A boundary on one action does not stop the rest.

Persistence never licenses a shortcut: do not weaken, skip, or bypass a check, fake a result, or act as someone else to clear a gate. The only ways out are a real fix or an honest blocker.

## Loop

When the Resume heartbeat names a factory criterion and action, start there. Confirm the action fits the user's latest scope and take it before repeating earlier checks. Read and update the existing criterion using `workctl --json factory --workspace WORKSPACE` with the absolute workspace path. To recover a handoff without a key, list due work with `list --owner chat:HOST/ID --due`, or filter by the complete provider repository slug if the chat ID is unavailable.

1. **Fix the criteria.** For a Jira key, use `project` to resolve the repository, spec, and worktree and check active ownership before writing. For multi-step work, track observable acceptance criteria in the existing plan, task list, or working notes. Verify handoff claims against the owning source when they affect the next decision. When another session or person is already working part of it, coordinate and take the rest.
2. **Advance every open criterion, highest impact first.** Implement, fix, publish, or unblock it, and update affected specs and runbooks. When resuming after a stall, start from the recorded attempts. Try the best untried route or act on new evidence. Read status only when the result selects a concrete next action. For a sub-task use the matching skill, such as `execute-plan`, `fix-failures`, `git-publish`, `clear-merge-blockers`, or `e2e-live-check`; its final report is a step result, so return here.
3. **Verify at the boundary.** Exercise the normal entry point and observe what users or callers see. For important regressions, show the same check failing for the intended reason on the baseline and passing with the fix when safe. Verify applicable hosted checks on the delivered commit. For live acceptance, record the environment, deployed revision, and observed result. Local results do not verify hosted CI or a real environment, and a merge does not verify deployed behavior.
4. **Update the criteria** when a result or resumed session changes the next action. Return to step 2 for any criterion you can advance.

## Not blockers

The next action on each of these is yours:

- **Pending, queued, or scheduled work:** a check, pipeline, merge queue, deploy, soak, or bot review. Work independent criteria, then wait inside the turn until it reaches a terminal state: block on a watch command or a sleep-and-check loop sized to the remaining runtime, and repeat it when it times out. For a long wait or a future observation window, use an existing supported continuation only after verifying that it will resume at the right trigger. Preserve the exact next check and evidence. One status poll is not a wait. Never end the turn on "CI is running" or "queued".
- **Failure:** a red check, rejected push, tool error, busy shared resource, or failed attempt. Diagnose it, then fix it, take another route, or retry after a pause. A failure you did not cause is still yours when the outcome needs that check green: fix it, or prove it fails without your change and name its owner.
- **Expired or missing credential.** Use `auth-preflight` to attempt authorized recovery and retry the original operation. If a human sign-in or MFA step is required, follow the applicable approval and takeover rules. Look for an authorized source that can prove the same fact while access is pending.
- **Choice with a defensible default.** Take the reversible option that best serves the outcome, note it for the report, and continue.
- **Question for the user.** Ask the necessary question as soon as the dependency is clear, then finish independent work while waiting.
- **Delegated or background work.** Keep working on what does not depend on it, and continue when it reports.
- **Natural pause or sheer size:** a pushed commit, open PR, passing local tests, finished sub-skill, written plan, status summary, long remaining list, or lengthy session.
- **An overlooked prerequisite** that is necessary and authorized for the agreed outcome. Ask only if satisfying it expands scope or needs new authority.

## Blockers

A pending request blocks only the action that depends on it. Check the source of the requirement and identify what the owner must decide or provide. Use existing contracts, approved fixtures, or independent evidence where they satisfy the same criterion. Keep genuine approval gates intact.

Make the concrete owner request when authorized. If you cannot send it, give the user the exact request and recipient. While the decision is pending, prepare and test the exact next action, finish evidence that can be collected now, and publish independently releasable changes when authorized. If the request is already in flight, improve it only when you have something that can move the decision forward, such as a concrete proposal, missing evidence, or an established escalation path.

Record the specific dependency, evidence that it still applies, recovery or alternate paths attempted, and the action that resumes work. A retry must have a reason to produce new evidence. Repeated reads of an unchanged request or checks before a known eligibility time do not advance the criterion.

## Exit gate

For work another worker or a supported resume mechanism will continue, verify that it has accepted the exact next action and evidence, and that its trigger matches the dependency. For a time-gated check, record the earliest eligible time and verify the wakeup route, destination, and check. If the host cannot continue it, say which future check still needs an operator and when it becomes eligible. A message delivery or a date in a note alone does not establish a continuation. Keep working on independently runnable criteria.

Before the final message, check each criterion for evidence after the last relevant change, a confirmed continuation, or a specific external dependency with the authorized paths exhausted. If any remaining action is yours, take it now. If the host tracks an active goal, mark it complete only when the requested outcome is actually achieved.

Report what advanced and the evidence. For any remaining criterion, name the exact dependency, who must act where applicable, and the action that follows. If nothing advanced, say which substantive actions you attempted and why none could proceed.
