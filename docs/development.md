# Development and verification

[Back to README](../README.md)

Enable the tracked Git hooks once per checkout. Repository checks use an isolated staged snapshot; installation checks are separate.

## Git hooks

This workstation checkout uses Git's native tracked-hooks convention: the hooks in `.githooks` are tracked, and the local checkout is configured with:

```bash
git config core.hooksPath .githooks
```

Use the Rust helper to configure that for this checkout:

```bash
cargo run -- install-git-hooks
```

Each hook delegates to Rust:

| Hook | Command | Purpose |
| --- | --- | --- |
| `pre-commit` | `cargo run -- pre-commit` | Check the staged snapshot before a commit |
| `pre-merge-commit` | `cargo run -- pre-commit` | Check the merged snapshot before an automatic merge commit, which skips `pre-commit` |
| `pre-push` | `cargo run -- pre-push` | Allow only a published fast-forward of `origin/main` |

## Publishing

This repository publishes directly to `origin/main`, without branches or pull requests on `origin`:

```bash
cargo run -- publish
```

Run it from the checkout that holds the validated commits. It refuses to run with uncommitted tracked changes or an unfinished Git operation, fetches `origin/main`, and stops if that tip is not already in HEAD. Otherwise it pushes HEAD as a fast-forward, confirms the remote tip, and fast-forwards the primary checkout when that checkout is on `main`, has no tracked changes, no unfinished operation, and no local commits. Exit 3 means the push landed but the primary checkout was left alone; the message names the reason.

The pre-push hook enforces the same rule for every push to `origin`: it rejects any ref other than `main`, deletions, non-fast-forward updates, and a push that did not come from `publish`. Pushes to other remotes are not restricted.

Git intentionally does not auto-enable arbitrary hooks from a freshly cloned checkout for security reasons. A fresh checkout therefore needs one local setup step (`cargo run -- install-git-hooks`) before hooks will run. After that, hooks are enabled for that checkout.

## Acceptance criteria

Repository changes must pass these checks locally:

```bash
cargo run -- pre-commit
```

The hook runs formatting, compilation, unit and integration tests, skill validation, and regression tests against the staged snapshot. It preserves the working tree and index. Installation regression tests use temporary homes. The pre-commit integration test checks an uninstalled checkout and verifies that invalid skills and failing tests still block commits.

## Architecture and CLI verification

`src/workctl.rs` owns the public command hierarchy. `src/runtime.rs` owns process
capture, deadlines, cancellation, and group lifetime. `src/auth/` owns validated
credential profiles, provider adapters, bounded secret captures, and auth coordination. `src/presentation.rs` owns shared
rendering and JSON conventions. `src/git_domain/` owns topology, common-directory locks,
publication, and separate reset/cleanup policies. `src/workspace.rs` shares root,
exclusion, and creation-age selection; `src/history.rs` publishes private durable
intent/outcome records and supports focused recovery. `src/storage.rs` owns bounded
allocation estimates. `src/docker.rs` owns image retention through the Docker CLI. Completion scripts are generated from the same Clap hierarchy
at installation, rather than checked-in copies. No plugin registry or command DSL
is involved.

```sh
cargo test --locked --lib --test reset_cli --test reset_e2e --test workctl --test auth_cli --test docker_cli
# Real protocol E2E only (requires Git and loopback networking):
cargo test --locked --test reset_e2e
cargo run -- check
cargo run -- pre-commit
```

Real-Git tests cover dirty files, hooks, backup refs, custom fetch mappings,
publication, deleted remote branches, scope protection, discard decisions, nested
repositories, locks, revalidation, cancellation, deadlines, concurrency, partial
failure, and resulting registrations/filesystem state. Presentation checks cover
narrow/normal terminal widths, redirected progress, JSON, disabled color, and broken
pipes. Installation tests use temporary homes and fresh sh/zsh shells, verify
completion files, and preserve unrelated legacy files. The Git protocol E2E starts a
loopback daemon and checks reset backups, cleanup previews and partial application,
stale remote references, explicit local-data discard, and persisted registrations.
Missing Git or loopback networking fails the lane instead of skipping it.
The protocol lane also runs reset and cleanup over mixed workspaces containing
an orphan with a relative gitfile, a private committed worktree, and active local
edits. It verifies fetched commits, reset backups, cleanup recovery refs, repeated
cleanup, strict publication checks, and explicit orphan/nested-scope refusal
before any mutation. These cases run in the existing `reset_e2e` target and its
Linux/macOS CI matrix; no separate opt-in is required.
Maintenance fixtures additionally cover named scopes, creation age and replacement
races, bulk discard, operation refs, verified orphans, private/concurrent history,
publication failures, storage accounting, offline inspection, and doctor drift.
The auth lane also runs the public `pull-request approve` CLI through real curl/TLS
against a disposable loopback Bitbucket API fixture. It checks scoped pagination,
provider refresh, historical approvals, rerun behavior, read-back after a lost
response, and partial failures. It requires Python 3, curl, OpenSSL, and loopback
networking. Five explicit live-auth tests remain separate from simulator-backed
CI proof.
Docker image contracts run the public CLI against a scripted `docker` executable
that replays Docker's report formats, so no daemon is required.
The CI workflow runs the public CLI
contracts on Linux and macOS; configured CI is distinct from a completed hosted run.

A disposable worker benchmark remains available:

```sh
cargo run --release --example reset_benchmark -- \
  --binary target/release/workctl --output /tmp/reset-worker-benchmark.json
```

## Executable-code check

Tracked non-Rust executables should be limited to repository wiring scripts and skill-owned helper scripts that are invoked directly by their skill documentation.

Verify with:

```bash
find . -path './.git' -prune -o -path './target' -prune -o -type f -perm -111 -print | sort
git grep -n -E '^#!|python3|/usr/bin/env|cargo run --quiet --manifest-path' -- ':!README.md'
```

The executable-file check should print only:

```text
./.githooks/pre-commit
./.githooks/pre-merge-commit
./.githooks/pre-push
```

Each hook delegates to Rust and should contain no config-tool logic beyond its `cargo run` command.

### Parallel test execution

`check`, `prepare`, and staged `pre-commit` build the complete test inventory with
Cargo, then run the independent test executables concurrently. Full validation
also runs doctests. The hosted Linux/macOS workflow uses the same runner with its
existing explicit target list, plus a regression test for the runner itself:

```sh
cargo run --locked -- test-parallel --locked --lib --test reset_cli --test reset_e2e --test workctl --test auth_cli --test docker_cli --test validation --test publish
```

Cargo remains responsible for compilation and dependency invalidation. No test
results are cached, and no paths or branch names select which checks run. The
staged snapshot is rewritten from the index for each invocation at
`target/pre-commit/snapshot`. Its Cargo target keeps only registry dependency
outputs: every local package's outputs are discarded before the snapshot builds,
as in hosted caching. A lock serializes hooks in the same checkout, and Git
discovery inside the snapshot stops at `target/pre-commit`, so it never sees the
enclosing repository. Registry validation runs before compilation, so invalid
skills fail in seconds. Auth prompt-latency contracts run first without competing
Git fixtures. The pre-commit integration suite then runs alone because it
recursively validates snapshots. Its nested hook omits the integration suites,
which the outer hook already runs on the same source. Remaining independent suites use at most two processes, with the long
Git suites started first. The Cargo-building runner regression suite runs after
the Git suites alongside doctests, so compiler startups cannot compete with
their timing contracts. Every selected executable is awaited, including after an
earlier phase or suite fails. Each suite is bounded by available CPUs. The
desktop worker budget is eight in total, with at most four workers per suite;
the heavy Git suites divide it when both are selected. Isolated hosted jobs explicitly use
`--worker-budget 8`, retaining their original per-suite CPU concurrency. This
changes scheduling only: every selected test still executes. An existing
`RUST_TEST_THREADS` setting can lower each suite’s concurrency; malformed values
fail validation.
Large suite output goes to separate files to avoid pipe deadlocks and interleaved
diagnostics; logs are replayed and failure logs remain under
`target/validation-logs` while that checkout exists. Staged snapshot cleanup
removes its temporary files after replaying the complete output. Hosted logs
live in the existing runtime artifact directory, so timeout diagnostics can be uploaded by the always-run
artifact step. Tests retain their existing assertions and time limits.

Time budgets in the Git suites are written for an idle machine. `tests/common/mod.rs`
measures how slowly the machine starts Git as a suite runs and multiplies every wait,
product deadline, simulated hang, and polling limit in a scenario by that pace, which
only rises during a run. An idle machine runs the written values. A busy one runs the
same scenarios more slowly instead of reading a late subprocess as a hang.

Hosted jobs cache dependency build outputs by OS, architecture, exact Rust
compiler identity, manifest, lockfile, and Cargo configuration. There are no
fallback restore keys. Every non-registry package's outputs, including shared
path dependencies, are deleted after restoration and before saving. A stale root
executable cannot replace current-source validation. Cargo still checks dependency fingerprints. Cache misses and new
lockfiles compile normally; all tests run on every invocation. Cache restoration,
cleanup, and saving are included in the reported end-to-end hosted times.

The hosted matrix separates auth, reset, and worktree contracts on both operating
systems.
Auth timing assertions therefore retain resource isolation while its tests overlap
Git contracts on different runners. All six jobs must finish; queue time and
artifacts from all groups are included in developer waiting time. This trades
additional runner setup/build work for a shorter critical path. Dependency caches
remain shared by compatible inputs, and each job rebuilds the package itself.
