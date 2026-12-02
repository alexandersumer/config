---
name: project
description: Start, resume, or hand off a tracked project with a Jira ticket and, where applicable, a spec. Use for drive followed by a Jira key, project starts, handoffs, and sweeps of untracked work.
---

# Project

A project is work that needs more than one session, more than one PR, or a rollout. Its state lives in a ticket and, where the design warrants one, a spec, so any agent can resume from the ticket key alone. Everything else stays untracked: create no ticket or spec for questions, reviews, single fixes, or investigations.

Use `twg-jira` for every Jira read and write, and the repository's planning instructions for specs. If Jira is unreachable, continue the engineering work and report the tracking step as not done.

## Write boundary

Use the project's existing authorization for its tracking work. Create an epic when the user authorized that scope. Ask before closing, retitling, reassigning, or re-parenting tickets someone else reported or owns unless the exact action is already authorized.

## Start a project

1. Use the Jira space named in the request or repository instructions. Otherwise infer it from linked issues or clear repository ownership. Ask if the target remains unresolved.
2. Search for an existing epic or ticket that covers the outcome, including unassigned and older ones. Adopt a match instead of creating a duplicate.
3. Use one ticket for one delivery slice, or an epic for several independently shippable slices. Add a spec when the work fixes hard-to-change decisions such as a data model, contract, or staged rollout. For each expected PR, name any predecessor, exact release milestone, manual hold owner, and required live acceptance owner. For rollout work, name the fixture or signal, who can authorize or run it, and the first useful check when known. Proceed within the authorized scope and ask only about a material unresolved choice.
4. Create the agreed tickets assigned to me. Give each an outcome, a done-when, and a repository link. A parent may carry a shared repository link. Keep transient progress and PR state out of the description.
5. Set each ticket's actual status. When creating an epic, set its priority explicitly. Apply the parent and labels used by comparable tickets.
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
