# Git operations

[workctl guide](workctl.md) · [README](../README.md)

Reference for checkout resets, linked-worktree cleanup, recovery, and Git-specific
JSON fields. For installation and everyday commands, start with the
[workctl guide](workctl.md).

## Reset checkouts

```sh
workctl git reset --list .
workctl git reset --jobs 4 --attempts 3 --timeout 300 /path/to/workspace
workctl git reset --remote upstream --branch release /path/to/repository
workctl git reset --json /path/to/workspace
```

Reset and cleanup announce discovery before probing repositories. Interactive terminals
show discovery elapsed time; redirected output includes periodic discovery updates.
The final elapsed time includes discovery as well as execution.

A checkout or directory inside it selects its primary checkout. Containers recursively
select primary checkouts, stopping at repositories and skipping directory symlinks.
Overlapping scopes are deduplicated. Linked worktrees encountered in containers are
excluded; explicit linked-worktree reset targets are refused. Invalid scope prevents
all resets. `--list` is inspection only and does not fetch.

During container discovery, reset and cleanup skip an orphaned linked worktree
whose regular `.git` file points to a missing `worktrees/<name>` registration,
provided Git can still verify the common repository. Each skip reports the full
path and missing registration; its files stay in place and discovery does not
descend into it. Cleanup also excludes registrations naming that directory or
its descendants. Other eligible targets continue; an orphan-only container
completes successfully with no targets and an explicit skip report.

Explicit orphan targets and their ordinary subdirectories remain errors and
prevent all mutations, even when also covered by a container argument. Relative
gitfile paths are supported. Explicit nested repositories cannot override an
orphan exclusion from an overlapping container scope. Malformed or unreadable
metadata, symlink gitfiles,
existing but invalid registrations, missing common repositories, and unrelated
Git failures remain errors rather than skips. No command repairs or prunes the
orphan automatically. Cleanup can explicitly remove verified orphan directories with
`--remove-orphans --discard-all-local`; see [abandoned cleanup](#abandoned-cleanup).
Preserve and inspect its files before deciding whether to
reconstruct its worktree or remove the leftover directory; a missing registration
can prevent `git worktree repair` from recovering it.

The existing reset policy is preserved: tracked/index changes, dirty submodules,
unfinished Git operations, unexpected masked tracked paths, and untracked or ignored
paths that collide with either target tree cause refusal. So does a populated
submodule directory that a target would replace with a file or directory, because
Git reports nothing inside it as untracked. In a sparse checkout,
Git's active rules must exclude every absent skip-worktree path. This requires
a Git version with `sparse-checkout check-rules` (2.42 or later). Assume-unchanged
paths and unexpected skip-worktree paths still cause refusal.
A primary clone with a valid HEAD, no index, and no entries outside `.git`
can finish its initial checkout as part of reset. After verifying the fetched
target, workctl rechecks that the checkout is still vacant, then uses Git's
non-overwriting tree merge to materialize the existing HEAD before continuing.
A missing index with local files and a nonempty HEAD tree, staged deletions,
Git operation markers, and index locks still cause refusal. If initialization
starts and the outcome cannot be verified, reset reports that the checkout
requires inspection before retry.

The remote's advertised HEAD determines the default branch. Reset fetches only
that branch into its configured tracking ref, without pruning or updating unrelated
branches or tags. Fetch mappings must resolve it unambiguously and never replace
local branches. Symbolic target refs and case aliases of the selected refs on
case-insensitive filesystems are refused before fetch; unrelated case-colliding
refs remain untouched. The commit returned by this fetch is authoritative, even
when the branch moved after discovery. Fresh branch-specific `FETCH_HEAD` evidence
must match the tracking ref before reset. Cached fetch evidence cannot authorize
a reset. In a partial clone, reset batches missing checkout blobs into a separate
fetch before switching branches, setting the upstream, or writing recovery refs.
It applies Git's sparse checkout rules and verifies the requested blobs locally
before running checkout mutations with lazy fetching disabled. With multiple
promisor remotes, the remote and local tips can use different object stores.
An explicit refusal for a requested object allows another configured promisor
to supply it. Sharing a directory
with untracked or ignored files is safe when the
individual paths do not collide; nested repositories and symlinks remain protected.
Hooks are followed by branch, commit, and tracked-file verification. Other branches,
linked worktree files, and noncolliding local files remain intact. Replaced target
branch tips are retained under `refs/home-reset-backups/`. Detached-HEAD commits
receive no additional backup. Successful runs summarize saved recovery refs;
`--verbose` shows individual recovery commands. Failed checkouts show their recovery
commands by default, and JSON always includes the exact backup refs.

Reset uses up to 32 workers by default, bounded by checkout count. `--jobs` accepts 1–32,
`--attempts` accepts 1–10 total attempts. By default each attempt has a five-minute
deadline. Git fetch output renews that window while a transfer is active, up to
30 minutes from the start of the attempt. Reaching the 30-minute cap stops retries
for that checkout. An explicit `--timeout SECONDS` sets a fixed deadline of
1–86400 seconds for each attempt. If a fetch times out, its log includes the last
available Git message with credentials redacted. Before switching the checkout,
transient failures use bounded backoff. When Git reports an interrupted transfer,
new attempts are capped at four concurrent repositories. A further disconnect
under the reduced limit serializes new attempts. Already running attempts continue,
and the lower limit lasts for the rest of that run. Authentication, locks, and
safety refusals are not retried. For a
timeout during or just after the checkout reset, a separate 30-second read-only
check can confirm the exact branch, commit, upstream, and clean checkout. If
the checkout may have changed and that result cannot be verified, the target
requires inspection before another reset. Failures show the number of attempts and a bounded,
readable error summary; retained logs and JSON contain the complete diagnostic.
Missing or inaccessible remotes remain failures while other checkouts continue.
Logs record the selected remote URL with credentials redacted. The final report
provides a read-only access check and a reset command scoped to the failed checkout,
preserving the selected remote and explicit branch. Run the reset command only
after fixing access; it performs the normal reset. JSON marks these failures with
`failure_kind: "remote_unavailable"` and `next_step`; `destructive: false` applies
to the access-check `command`, while `retry_command` performs the reset. Providers
may deliberately report missing repositories and denied access identically.
When a legacy Bitbucket SSH endpoint explicitly reports its retirement, reset
can redirect a standard Bitbucket remote to `ssh.bitbucket.org` for that
attempt. The rule is scoped to the exact stored URL and applies to both discovery
and fetch. Git still uses the remote's settings and SSH's configured host-key
verification. The rule leaves the remote URL and Git configuration on disk intact.
Once a branch has been advertised, a generic remote disconnect during fetch is
eligible for the same bounded retries. A generic failure during initial lookup
still stops unless Git reports a specific transient transport error.

For shallow checkouts, reset can use an advertised commit already available
locally to reduce the pack transfer. If you know a previous commit from the same
remote is available locally, `--negotiation-tip OID` can supply it for one
checkout. Git still fetches and verifies the current branch and preserves the
existing shallow boundary. When Git cannot check local availability without
lazy fetching, reset skips automatic hints and refuses an explicit hint.

Persistent connection failures remain failures after the retry limit and report
`failure_kind: "fetch_disconnected"` in JSON when Git reports a disconnect. Terminal
summaries omit transfer progress and retain the connection error. Use fewer
workers with `--jobs N` to start at a lower limit on constrained networks. There is no transaction or rollback across checkouts:
fetches, backups, switches, and upstream changes may persist after later failure.

## Clean up linked worktrees

The default previews current removal eligibility. Apply rediscovers the selection
and revalidates safety; a preview is not continuing deletion authority. `--apply` executes eligible removals without
an interactive question. A container scope selects registered linked worktrees
beneath it. A primary checkout selects all its registered linked worktrees, including
paths outside the checkout directory; those full paths are shown. An explicit linked
worktree selects only itself. Primary checkouts always remain protected.

Cleanup protects tracked changes, untracked files, and masked tracked paths. These
are signs of work that must stay in place. These worktrees are reported as
`protected`; leaving active work in place is a successful cleanup outcome, not an
error. Ongoing Git operations, locked worktrees, and unverifiable ownership also
stay in place, but are reported as `blocked` and exit 1 because each needs a
decision. Ignored files do not block an otherwise idle worktree:
`--apply` removes them with the worktree. Preview reports their counts and full
worktree paths. Ignored files can include local configuration and secrets; inspect
the preview before applying a container-wide cleanup.

### Recover committed files

Committed history does not have to be pushed before cleanup. Application first
atomically saves HEAD as `refs/workctl/cleanup/<HEAD>` in the protected primary
repository and verifies that ref. Preview never writes it. Local branches also
remain. Cleanup works offline and never pushes commits. To restore committed files:

```sh
git -C /path/to/primary worktree add --detach /path/to/restored refs/workctl/cleanup/<HEAD>
```

Recovery refs preserve committed history, not discarded ignored files. A failure to
save or verify the recovery ref blocks deletion. These refs are intentional retained
deliverables, not temporary files.

### Strict policy and explicit discard

Use `--strict` for the original publication policy: all local files including ignored
files are protected, and every reachable commit must be proven published against a
fresh isolated fetch of current remote heads and tags. Cached tracking refs are not
proof. Source URL rewrite rules, shallow repositories, case-colliding refs, and
commit-only filtered evidence fetches are supported without changing source refs or
shallow boundaries. Remote verification remains bounded by `--timeout`.
In strict mode, repeat `--discard-ignored PATH` to authorize ignored-file loss and
`--preserve-commits PATH` to use local recovery instead of remote publication at an
exact selected worktree.

For a single worktree whose **all local files** may be lost, approve its exact path:

```sh
workctl git worktree clean --apply \
  --discard-local /path/to/work/feature /path/to/work
```

Alternatively, `--discard-all-local` authorizes that file loss only within the
resolved selection. Combine it with `--older-than 7d`, exclusions, or a named scope;
[workspace maintenance](workctl.md#workspace-maintenance) defines creation age,
configuration, and inventory. Excluding a descendant protects its entire containing
worktree or repository, including from reset.

### Abandoned cleanup

`--discard-operations` separately permits abandoned merge/rebase state after preserving
verified operation commits, autostashes, and rewritten commits. It never bypasses locks
or authorizes additional uncommitted-file loss. In strict mode, approve local committed
recovery with `--preserve-commits PATH`. Unsupported or incomplete metadata blocks removal.

`--remove-orphans --discard-all-local` permits only verified leftover directories with
a missing registration and known common repository. Relative or ambiguous ownership,
symlinks, nested repositories, and unsupported submodule layouts remain blocked. Commit
recovery is unavailable for orphans. Quarantine is recorded before deletion; uncertain
quarantines stay in place for inspection. Neither flag removes native Git process locks.

### Removal safeguards and outcomes

No option authorizes removing main checkouts, locks, missing directories, nested
repositories, populated submodule paths, private submodule object stores, or
unverifiable ownership. Missing registration is allowed only through the separate
verified-orphan path above.
Empty or absent uninitialized gitlink paths are supported, including gitlinks with
no `.gitmodules` mapping. Normal cleanup and ignored-only approval use native
`git worktree remove`; `--force` requires exact `--discard-local` or scoped
`--discard-all-local` approval. Cleanup never
retries removal.
`--timeout` bounds each candidate's inspection, remote verification, removal, and
final verification together. Discovery Git probes have independent 15-second bounds.

Application rechecks files, locks, topology, HEAD, and registration before removal.
Strict mode also rechecks publication and then local state after remote I/O. Success requires both the
path and its Git registration to be absent. Outcomes are `would remove`, `removed`,
`protected`, `blocked`, or `interrupted`. Active local work stays protected with exit 0;
actual safety blockers or deletion errors cause exit 1.
A removed worktree's local branch is retained. Stale registrations with missing
filesystem paths remain blockers, rather than being pruned speculatively.

### Coordination and cancellation

Both operations share process supervision and common-directory locks. These locks
coordinate workctl and the former reset runner, not editors or unrelated Git commands;
preview may create the persistent `repo-batch.lock` coordination file in the common
Git directory. It does not change refs, tracked files, or worktree registrations.
Publication checks access the remote and use automatically removed temporary object
stores. The coordination file remains in place so concurrent callers lock the same inode;
run while repositories are otherwise idle. Cancellation/deadlines terminate process
groups before locks are released. Workers inherit the lock so forced supervisor
termination cannot release it while they run. Workers mark the descriptor close-on-exec
before launching Git; detached hooks and credential helpers cannot keep a completed
operation busy. Interrupted Git writes may leave native
locks requiring investigation; workctl never removes those locks.

### Cleanup concurrency and benchmarks

Cleanup runs up to four worktrees concurrently by default; `--jobs N` accepts 1–32.
Worktrees from the same repository share one exclusive coordination lock for the
invocation. Recovery-ref writes are serialized within each repository; inspections
and native Git removals run concurrently. Other workctl invocations remain excluded
until the batch finishes. Each removal still performs its own final safety inspection.
JSON reports the worker count and per-worktree inspection, recovery, and removal
timings; `--verbose` prints those timings. JSON results retain discovery order even
when worktrees finish out of order.

Measure complete cleanup on dependency-heavy disposable worktrees with:

```sh
python3 examples/cleanup_benchmark.py --candidate target/release/workctl \
  --baseline /path/to/previous/workctl --output /tmp/cleanup-benchmark.json
```

The benchmark compares worker counts on fresh worktrees sharing one repository and
verifies recovery refs, protected local work, primary checkout state, and removal.

## Git diagnostics and JSON

Detailed Git logs require `--verbose` or an actionable failure. Reset retains private
diagnostics on failure, interruption, or `--keep-logs`, including `results.json`
and `excluded-worktrees.json`, plus `skipped-worktrees.json` for orphan exclusions.
Successful default runs remove them. Cleanup removes
its temporary publication repositories and captures automatically.

Reset and cleanup include scope, per-target `results`, and summary
counts with `elapsed_seconds`. Reset additionally reports excluded worktrees,
recovery refs, attempts, and retained diagnostics. Cleanup reports protected primary
checkouts, discard decisions, and publication/local-data evidence for eligible targets.
Successful discovery adds a top-level `skipped` array to reset inspection, reset
execution, and cleanup JSON. Each entry contains `path`, exact `path_bytes`, and
`reason`. Execution summaries also include `skipped`, counting orphan exclusions
separately from targets, valid linked-worktree exclusions, and deletion outcomes.
The array is empty when there are no orphan exclusions. These additive fields do
not change the schema versions or existing status/exit meanings; reported orphan
exclusions alone do not cause failure. Text and JSON invocations also print each
skip and its reason on stderr, including when no eligible targets remain.
Cleanup version 2 reports `policy` (`pragmatic` or `strict`) and `protected_worktrees`
in the summary. Pragmatic local-work skips have target status `protected` and do not
make the command fail. Strict mode retains `blocked` and exit 1 for these refusals.
Evidence includes planned/saved recovery refs and explicitly distinguishes local
recovery from verified remote publication. Other pre-removal refusals use `blocked`. After removal starts,
`removed` requires verified absence of both the path and registration; `failed` means
one remains; `unverified` means the final state could not be checked. Inspected evidence
is retained for these outcomes. A verified removal following a Git error still counts
as removed, carries a reason, and exits unsuccessfully. Summary `failed` and `unverified`
count those outcomes; `errors` also includes verified removals with Git errors. These
errors produce operation status `failed` and exit 1 (SIGINT remains exit 130).
Consumers of cleanup version 1 must handle these statuses and summary fields before
accepting version 2. No failed deletion is retried.
Per-target `path` is a display string; `path_bytes` is the exact Unix path as an array
of byte values, preserving non-UTF-8 filenames.

## Inventory, storage, and durable history

Inventory schema 1 reports `selection`, linked `results`, protected `primary_inventory`,
`orphans`, and age-filtered `not_selected` entries. Per-target `age` includes the
creation timestamp, source, and any error. Failed probes and scans remain incomplete
and cause exit 1; missing creation time alone never authorizes age selection.
Storage is opt-in: allocation estimates are separate from cleanup's observed free-space
change, which can include concurrent filesystem activity and is not exact APFS reclamation.

Cleanup schema 2 adds `selection`, `cutoff_unix_seconds`, `not_selected`, per-target
age/storage, and an applied run's `run_id`. Suggested apply commands retain effective
exclusions and age limits while still revalidating current state. Reset also reports
`selection` and saves nonempty runs. Applied cleanup and reset publish private intent
before mutation; final publication failures can leave an `in_progress` record after
changes have occurred. Retained reset diagnostic logs are separate from durable history.

```sh
workctl history --unsuccessful --json
workctl history RUN_ID --unsuccessful --json
workctl git reset --retry RUN_ID --json
workctl git worktree clean --reconcile RUN_ID --json
```

History listing schema 1 returns `operation: "history.list"` and `runs`. Run inspection
returns the persisted schema 1 record with its original `operation`, `selection`,
`options`, and `targets`, including recovery refs and pending or uncertain outcomes.
`--unsuccessful` filters runs in a listing or targets in a record. Reset retry selects
unsuccessful targets, keeps the original remote/branch, and rediscovers safely. Cleanup
reconciliation verifies filesystem and registration absence first; reused paths and
retained quarantines block it. Remaining removal requires a new `--apply` and fresh
discard approvals. See [history storage and recovery](workctl.md#operation-history-and-focused-recovery).
