---
name: drive-to-completion
description: Take ownership of unfinished engineering work and keep working until the outcome is delivered and verified. Use when asked to pick up a session, finish an effort, keep going until done, or drive remaining work through review, CI, merge, or acceptance.
---

Start with the requested outcome and observable acceptance criteria. Reuse the existing plan or task list. For a Jira key, use `project` to resolve the repo, spec, worktree, and active ownership. Verify handoff claims that affect the next action against the owning source.

When the Resume heartbeat supplies a factory criterion and action, confirm scope and take that action first. Read and update the existing criterion with `workctl --json factory --workspace WORKSPACE` using the absolute workspace path. To recover a handoff without a key, use `list --owner chat:HOST/ID --due` or filter by the complete provider repository slug.

## Advance and verify

1. **Take the highest-impact authorized action.** Carry existing authorization through the repository workflow, including edit, test, publish, feedback, and verification. Merge when in scope and the gates pass. Use authorized dev or staging targets and limits. Get authorization for the exact production change or for irreversible work or scope expansion outside the request. Take reasonable reversible decisions yourself.
2. **Recover or work around a failure.** Start from recorded attempts. Diagnose failures, try an authorized alternative or a retry that can produce new evidence, and use `auth-preflight` for the exact credential when needed. Fix in-scope failures, or prove a pre-existing failure against the baseline and identify its owner. Never bypass checks or fake results. If a real dependency remains, confirm the requirement and make the concrete owner request when authorized. Otherwise name the request and recipient. Continue independent work while access, a decision, or delegated work is pending.
3. **Follow pending gates.** Work independent items, then watch checks, queues, deploys, or reviews inside the turn at a cadence suited to the gate. For a long wait, verify that a supported continuation has accepted the exact action and evidence and will resume at the right trigger. For time-gated checks, record the earliest eligible time and verify the wakeup route. If none exists, identify the future operator action and when it becomes eligible.
4. **Prove the outcome at its boundary.** Use the normal entry point and observe what callers see. For important regressions, show the same check fail for the intended reason on the baseline and pass with the fix when safe. Verify hosted checks on the delivered commit. For live acceptance, record the environment, deployed revision, and observed behavior. Local, hosted, and deployed evidence support different claims.
5. **Repeat.** Update the plan, runbook, or criterion when the result changes the next action. A subtask or published increment is progress. Continue while any acceptance criterion has an authorized action you can take.

Finish after each criterion has current proof, a verified continuation, or a concrete external dependency with authorized recovery exhausted. Mark an active goal complete only when its requested outcome is achieved. Report what advanced, the decisive evidence, and any dependency, owner, and next action that remain.
