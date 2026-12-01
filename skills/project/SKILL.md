---
name: project
description: Start, resume, or hand off a tracked project whose state lives in a Jira ticket and, where one exists, a spec. Use for `drive <KEY>`, other requests to continue from a ticket key, project starts, handoffs, and sweeps of recent untracked work.
---

# Project

A project is work that needs more than one session, more than one PR, or a rollout. Its state lives in a ticket and, where the design warrants one, a spec, so any agent can resume from the ticket key alone. Everything else stays untracked: create no ticket or spec for questions, reviews, single fixes, or investigations.

Use `twg-jira` for every Jira read and write, and the repository's planning instructions for specs. If Jira is unreachable, continue the engineering work and report the tracking step as not done.

## Write boundary

Invoking this skill authorizes creating, updating, commenting on, and transitioning tickets assigned to me. Ask once before creating an epic. Ask before closing, retitling, reassigning, or re-parenting a ticket that someone else reported or owns.

## Start a project

1. Find the tracker. Use the Jira space named in the request or in the repository instructions. Ask when neither names one.
2. Search that space for an existing epic or ticket that covers the outcome, including unassigned and older ones. Adopt a match instead of creating a duplicate.
3. Propose in one message the epic title, three to six slices that can each ship on their own, and whether a spec is warranted. A spec is warranted when the work fixes hard-to-change decisions such as data models, contracts, boundaries, or a staged rollout. For each expected PR, name any predecessor and the exact state required before merge, rollout, or cleanup. Record who releases a manual hold and who owns required live acceptance. Prefer independently shippable PRs. Proceed on confirmation.
4. Create the epic and one ticket per slice, assigned to me. Give each an outcome, a done-when, and a link to its repository. The parent may carry the repository link when it applies to every slice. Leave out progress, PR state, and dates, which go stale.
5. Set each ticket's real status, set the epic's priority explicitly, and apply the parent and labels that comparable tickets in the space use.
6. Create the worktree and branch named after the key of the slice being started. If it needs a spec, use the repository's planning instructions to author it and record the ticket key in its metadata.
7. Once the spec is published, link its current location from Jira. Use a commit permalink or a PR that contains the spec diff so the link survives a branch deletion or archive. Verify the link points to the tracked slice.

## Resume from a key

1. Read the ticket with comments and remote links, its parent if present, and the latest handoff. Resolve the repository from their links and confirm it against the Git remote. For older tickets, follow a linked PR or verify a repository found through the ticket key. If the repository remains ambiguous, report the missing link before writing to Jira or Git.
2. Read the resolved repository's instructions and open the linked spec in the matching worktree or published revision. Use the repository's planning workflow to locate the current version, including archived changes, and read its open tasks. Verify the handoff against Git, PR, and deployment evidence as applicable. Allow read-only discovery to proceed when a planning CLI needs setup.
3. Reuse the handoff's worktree, the worktree with the matching PR branch, or the key-named worktree after verifying it belongs to this slice. An explicit handoff releases the described work for resume. Use an open PR and recent Git activity to locate and verify work. If a current claim or newer message identifies an active owner, coordinate before writing. If there is no matching worktree and work can proceed, create one from the verified branch or base.
4. Move the ticket to its in-progress status when you begin actionable work. Keep its waiting status while the blocker holds, and require a reopen decision for closed work.

## Hand off

1. If the work has no ticket and will outlive this session, run **Start a project** first.
2. Bring the spec's task list in line with what shipped.
3. Confirm Jira links to the repository and the published spec, if any. Add one comment that explicitly hands off the slice and gives what is done, the PR and branch in flight, the local worktree if useful, the next action, and each blocker with the person or approval that clears it. Keep evidence the comment cites in the repository or in the workspace's `.artifacts/` directory.
4. Set the ticket status. Close it only when its done-when is verified.
5. Reply with the resume line: `drive <KEY>`.

## Sweep

On request, list my pull requests merged in the given period whose branch carries no ticket key, and group them by outcome. For each group that meets the project definition, propose adopting an existing ticket or starting a project. Create nothing without confirmation.
