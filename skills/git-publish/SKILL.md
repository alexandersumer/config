---
name: git-publish
description: Commit, push, and open a ready-for-review PR for the current changes, then drive its CI and review comments to green. Use when asked to publish the current changes as a pull request; use git-publish-to-origin to push without one.
---

Commit current staged, unstaged, and relevant untracked changes, push to `origin`, then create or report a ready-for-review pull request to the resolved PR destination branch.

Invoking this skill authorizes the git writes publishing needs: stage intended changes, commit, create a branch when needed, push, and create the PR. Ask for permission only when the changes are incoherent, risky, or ambiguous.

Avoid provider-generated titles, branch-name summaries, wrong-repo PRs, and duplicate PRs.

Non-default branches are normal publish sources. Never end with "PR not created" because the branch is non-default or already existed; after pushing, run the PR flow for it.

## Workflow

1. Before any write, inspect the repo, current branch, `HEAD`, `git remote get-url --push --all origin`, status, and the staged, unstaged, and relevant untracked changes.
2. `origin` must have exactly one verified push URL, since Git pushes to every configured push URL. Resolve missing or conflicting target information from task context and Git configuration before asking.
3. Resolve the PR destination branch local-first:
   - Use `refs/remotes/origin/HEAD` only when it resolves to an existing local `refs/remotes/origin/<branch>`.
   - Otherwise use local `origin/main` or `origin/master` only when exactly one exists.
   - Missing refs, a dangling or stale `origin/HEAD`, or both `main` and `master` without a valid `origin/HEAD` are ambiguous. Only then run live remote discovery; if it still finds no single destination, stop before PR creation and report the exact blocker instead of guessing.
4. Determine the PR provider from the sole push URL. If fetch and push URLs point at incompatible providers or repositories so the review target is unsafe to identify, stop before PR creation and report it.
5. The effective changes are the branch diff (commits on `HEAD` not in the destination, including local commits on the default branch before a publish branch exists) plus the working-tree diff. If both are empty, stop.
6. Publish the coherent changes the user requested. When unrelated work is present, isolate the intended changes on a suitable branch or worktree and preserve the rest. Ask only when the intended scope cannot be determined.
7. Write the PR title and body with `branch-description` from the combined effective changes, and keep them only after its `check_pr_description.py` check passes. The commit subject is that title without repository `[tag]` prefixes. Use the merge-hold rule in the shared factory guide and the applicable plan, if one exists. Put any active hold in the initial checked `**Merge hold:**` section. Freeze this title/body pair for every provider path below.
8. If HEAD is detached or on the destination/default branch, create a focused source branch at the current commit before committing, keeping existing commits and working-tree changes; pick an unused name without asking. Reuse a suitable existing branch or worktree when continuing its work. Never push directly to the destination branch.
9. Stage intended working-tree changes, excluding unrelated files, and commit with the chosen subject. If there is nothing to commit but a branch diff exists, skip the commit.
10. Push the source branch to `origin`, setting upstream if needed, then always create or report a ready-for-review PR to the resolved destination using the PR flow below.
11. After verifying the saved PR and reviewer routing, run the first provider blocker check. If the configured factory merge lane can take over, verify its coverage and exact next action using the shared factory guide. Report the current state and the handoff. Without a verified handoff, run `clear-merge-blockers` until current-head CI is green and actionable comments are clear, or an exact blocker remains.

Run repository-required checks and any targeted checks needed to publish a coherent change. Reuse valid evidence.

## Merge holds

Open a ready PR expecting it to merge as soon as its normal gates clear. For a held Bitbucket PR, include the hold in the create request itself. Find or create one unresolved task for each distinct hold. Put the predecessor link, required milestone (merged or serving in a named environment), and authorized closer in the task. Name the merge driver as closer for an observable dependency that it is authorized to release. A manual task names its own actor and stays open for them after other gates clear.

Read back the saved body and exact native task IDs, then record and verify their due follow-through using the shared factory guide. If the ledger is temporarily unavailable, retain the exact task link, closure condition, actor, and next check in the handoff. The merge driver can adopt it from the PR.

If ordering is correctness-critical, verify a provider-enforced gate that covers the interval from creation until the tasks are established. If the verified gate cannot cover that interval, publish the ready PR after its prerequisite clears. A description can direct the merge worker and does not stop other provider writers. When adding a hold to a queued PR, verify it leaves the provider queue. If the per-PR removal path is unavailable, immediately surface the PR, hold, and current queue state to its owner. Preserve the hold during description updates and do not resolve it as routine review feedback.

## PR flow

Choose tools by the provider of the sole push URL: Bitbucket flows only for Bitbucket-compatible repositories, `gh` only for GitHub. If the provider is unsupported, repository identity is unsafe for review targeting, or tooling is unavailable, stop after the push and report the exact PR blocker instead of trying a wrong-provider command.

Never use Bitbucket MCP to create, list, inspect, or update pull requests during publish. Keep default reviewer assignment enabled and add individual reviewers only when requested. Leave reviewer fields unset on metadata-only updates.
Do not create a new PR with a missing body or one that fails the `branch-description` check.

### Provider-compatible managed PR path, when available

Use a harness-provided PR facility only when it supports the detected provider, exact repository and branch selection, duplicate detection, checked title/body metadata, and the reviewer assignments described below. Otherwise use the provider's CLI.

1. After pushing, inspect PR context for the root from `git rev-parse --show-toplevel`, passing the workspace root when supported. The reported git root, provider, source branch, and destination must match the repository being published.
2. Supply the frozen title and body plus the exact diff fingerprint returned by the inspection step.
3. Create or idempotently ensure the PR with explicit source and destination branches. Add any explicitly requested reviewers without replacing automatic Bitbucket assignments. Verify the resulting reviewers on newly created Bitbucket PRs.
4. If the tool reports an existing matching PR, reuse it and continue with its checks and review activity.
5. If it reports stale or wrong-repo metadata, regenerate metadata for the shell-reported root and retry once. If the managed facility still fails, use the provider-native flow below. Read back the exact source and destination before attempting another create.

### Bitbucket PR flow

Use authenticated native `bb` for ordinary creation. When the user, repository instructions, or provider configuration identifies a native review group to attach, use a client with explicit group support or Bitbucket's creation form in Chrome Work. Preserve the form's prefilled groups and reviewers. Treat a separate group as verified only when it appears on the saved PR.

Pass the verified workspace and repository explicitly. Check for an existing PR for the exact source and destination before creating one:

```bash
twg bb prs query --workspace <workspace> --repo <repo> --source <branch> --dest <destination-branch> --state OPEN -n 5 -o json --output-summary none
```

A successful empty result proves absence. If `twg` cannot query it, use `bb pr list --workspace <workspace> --repository <repo> --state open --limit 50 --json` and match both branches. A list at its limit without a match leaves absence unproven. Reuse an existing matching PR.

When absent, use the checked title and description. Inspect installed `bb` help and prepare its credential with `auth-preflight` if needed. Pass the full body as one quoted argument:

```bash
bb pr create --workspace <workspace> --repository <repo> --head <source> --base <destination> --title "$pr_title" --body "$pr_body" --ready
```

`bb` attaches default reviewers in noninteractive mode. Use `--add-default-reviewers` when passing explicitly requested `--reviewer` flags. If `bb` is unavailable, use another authenticated client that supports the applicable assignments or use the Chrome Work form.

Verify the saved source and destination, ready state, title, description, and assigned reviewers with `bb pr view <id> --workspace <workspace> --repository <repo> --json` or the equivalent provider read. An empty list or an ownership bot alone needs a routing check. Compare the assignments with Bitbucket's effective default reviewers, excluding the author, and verify any required review group. Repair missing metadata on the existing PR while preserving its reviewer assignments. Report any expected assignment that remains missing or unverified. If creation returns an uncertain result, query the same branches again and retry once only after a successful lookup proves absence.

### GitHub CLI fallback path

Use only when the push URL is a GitHub repository and `gh` is available. Resolve `<owner/repo>` from the verified push URL and pass it on every call.

1. Check once for an existing open PR:

   ```bash
   gh pr list --repo <owner/repo> --head <branch> --base <destination-branch> --state open --json url --limit 5
   ```

2. If none exists, write the frozen body with real newlines to a temporary file and create one without reviewer flags:

   ```bash
   gh pr create --repo <owner/repo> --title "<subject>" --body-file <description-file> --base <destination-branch> --head <branch>
   ```

3. If `gh` is unavailable, use an authorized GitHub client with equivalent source, destination, metadata, and duplicate checks. If creation fails, look up the exact source and destination. Reuse a matching PR. Retry only after a successful lookup confirms absence and the cause has been addressed. A failed lookup is not an empty result.

## Final response

Report:
- commit hash, or state that no new commit was needed
- subject / PR title
- branch
- push result
- PR result
- CI result: green, the exact remaining blocker, or the verified handoff for a pending check
- Comments: addressed, none actionable, or the exact remaining blocker
