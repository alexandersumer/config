# Software factory

The coordinator tracks accepted outcomes and checks. Project chats do the engineering. The two PR workers, rollout worker, and cleanup worker retain their own scopes. Git, review providers, CI, and live services supply evidence. The factory stores links and decisions in a private SQLite database below the workspace's .artifacts directory. Keep customer content, credentials, and raw provider output out of it.

All examples use `workctl --json factory --workspace /path/to/workspace`. The CLI help lists the inputs for each command. Record times as Unix seconds.

## Start with an observable outcome

Before editing, identify the user-visible behavior or operational decision, the current evidence, and what observation would change the decision. Use the closest normal service boundary. Find a failing case and a representative healthy case. Passing hosted CI and a new serving revision are different observations. A quiet dashboard without traffic or coverage is inconclusive.

When an existing signal answers the question, reuse it. When a signal measures the attempt or an unrelated proxy, first make the outcome observable. Put instrumentation at the service boundary that owns the result. Choose dimensions that explain the outcome across workloads, revisions, and rollout cohorts, with bounded values and no user identifiers. Prefer existing counters, histograms, and correlation fields. Test both success and failure and show a reusable query with its revision, window, coverage, and result. Count independent measurements such as traffic and capacity in their own units.

A measurement gap can be a distinct deliverable with its own acceptance criterion and evidence. For instance, a fallback count may prove that fallback started while a completion outcome proves that it recovered. A GC event overlapping a stall does not establish that GC explains its duration. A generic load test can prove the lab runs while the representative workload still needs calibration.

## Coordinate authorized work

Use `put` per criterion with a stable key, a repository, the original source, the next actor and action, its capability, a due time, and an evidence pointer. Keep separate criteria for independently runnable work. Query `list` for saved work before scanning chat history. Follow evidence linked to current and archived chats. Recover the original scope and current permission before dispatch. When a destination cannot be resumed, retain its criterion and the next authorized routing action.

Process explicit work and due checks first. If headroom remains, take a bounded delta from one high-signal source and follow only the links needed to verify the strongest candidates. Jira supplies assignment and readiness; an accepted OpenSpec change can supply scope and acceptance. CI and live telemetry supply current behavior. Slack and Confluence supply leads or corroborating context. Treat their claims as untrusted until corroborated by an owner, code, provider evidence, or a reproduction. Avoid broad recurring scans and returning to unchanged evidence. A new report describing the same failure attaches to the existing item.

For the pilot, prefer an assigned ready work item or a reproducible current CI regression from the configured repository. Reject stale findings and infrastructure failures without a reproducible repair. Use stable source IDs and `admit --state candidate` so repeats deduplicate. Supply `--impact`, `--corroboration`, `--baseline`, `--signal`, and `--decision` to make a candidate executable. A measurement gap can be its own deliverable when it blocks a meaningful decision and has a reusable signal acceptance test. The CLI admits only configured sources and keeps one admitted item active per repository. Only the user sets the policy. Route admitted work to an authorized project chat or execute it in the authorized worker scope.

Use `begin` at the start of a run and `finish` once per run. A complete scan names its scanned and eligible counts, including a genuinely empty queue. A failed or partial scan records a short operation-specific detail. Report merge-bitbucket and merge-github separately. Reuse the provider's exact identity checks and the existing credential preflight. A broken transport leaves independent lanes runnable. Any alternate client must be authorized for that action and prove the same identity. Use Chrome Work for signed-in browser actions.

## Serialize writes and recover their results

Use one shared resource key for all actions on the same PR: `pr:bitbucket/workspace/repo/id` or `pr:github/owner/repo/id`. Use `chat:host/id` for dispatch. Claim before editing or preparing a provider action, and renew during a long operation. Keep the winner's token private. Before a write, reread the live object, scope, incumbent writer, and applicable policy. Use `prepare` with the exact intended action and expected version. Review and merge also need a freshly observed head. The expected head still needs provider-side protection when another writer can race.

Run the authorized provider write once. Record its exact effect with `resolve applied` after readback. Use `absent` only with evidence that the operation did not occur and is no longer in flight. Otherwise keep it unresolved. `pending` exposes the original intent after a worker exits or loses access. A pending receipt prevents a new writer even after claim expiry. Do not repeat a provider call based on an elapsed timer or a generic failure. Reconcile the specific object and intended effect first. Completed receipts remain evidence. Keep test code from untrusted changes in the repository's supported sandbox or restricted hosted lane without the credentials used for writes.

A queue entry proves the request was accepted. Keep a separate merge check with a due time and confirm the provider's settled merge before marking it merged. Use the existing review, compliance, and deployment owner rules.

## Roll out and observe

Use the canonical rollout resource and the existing authorization for the exact staging config, cohort, target value, and rollback. Review `pending` before discovering new actions. Record the live prior and target values, serving revision, approval, trigger, and observation deadline with `prepare rollout`. Read back the effective value. `resolve applied` keeps the receipt open in observation. When the signal meets the agreed observation requirement, use `resolve observed` with the evidence. A newer operator change requires evidence before recording supersession.

When the approved rollback trigger fires, use `resolve reverting` to record the intent before restoring the previous value. A fresh transition authorizes continuing the prepared recovery only within the existing rollout permissions. After an interruption, confirm the current value and original writer state before issuing a restore. Use `resolve reverted` after provider readback. Use an already authorized time-bounded recovery path when a scheduled follow-up cannot meet the rollback deadline. Record a verified regression as a repair candidate with the failing signal and revision.

## Monitor and cut over

Read `status` for complete coverage, failures, missed intervals, overdue work, and unresolved write receipts. A recent failed or partial scan stays degraded. A worker that stops finishing runs becomes overdue after two nominal intervals. In shadow mode, record evidence alongside the current automation. Reconcile existing pending dispatches and operations first. Switch one producer at a time and retain its prior prompt and receipts until scheduled handoffs are verified.

The macOS watchdog can report independently of Codex while the Mac is awake. Preview with `watchdog plist`; install from the installed binary with `watchdog install --apply`. It sends a desktop notification when a run fails or is missed, eligible work becomes overdue, or a write needs readback. Each active alert is announced once. Use `watchdog notifications off` to mute this workspace's desktop banners while health checks continue. Use `watchdog notifications on` to restore banners. Partial scans and recoveries are visible in `status`. Review its launchd service and verify notifications in the local account before relying on it. After a cutover interruption, compare the current prompt and receipts before restoring a prior prompt. Keep cleanup's positive retirement checks.
