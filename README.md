# workstation

Personal workstation configuration, shared agent skills, and the `workctl` CLI.

## Set up

Run from this checkout with Rust and Cargo installed:

```sh
cargo run -- install
cargo run -- install-git-hooks
```

`install` links the managed shell, Ghostty, and agent configuration into
this user's home directory. It also installs `workstation-tools` and `workctl` in
`~/.local/bin`. Existing non-managed files are preserved. Use `--home PATH` to
install into an isolated home instead.

Open a fresh shell after installation. To verify the installed configuration:

```sh
cargo run -- check-install
```

See [Configuration and skills](docs/configuration.md) for managed paths,
individual checks, and skill updates.

## Everyday commands

`workctl` handles Git and Docker maintenance, authentication readiness, and Bitbucket pull requests. Use `--help`
after any command to see its options.

| Task | Command |
| --- | --- |
| Inspect reset targets without fetching | `workctl git reset --list ~/src` |
| Reset primary checkouts to their remote default branch | `workctl git reset ~/src` |
| Inventory worktrees and local state | `workctl git worktree inventory ~/src --json` |
| Preview seven-day bulk discard | `workctl git worktree clean --older-than 7d --discard-all-local ~/src` |
| Preview linked-worktree cleanup | `workctl git worktree clean ~/src` |
| Apply linked-worktree cleanup | `workctl git worktree clean --apply ~/src` |
| Preview Docker image cleanup to a size budget | `workctl docker image clean --max-used-space 80GB` |
| Apply Docker image cleanup | `workctl docker image clean --max-used-space 80GB --older-than 2h --apply` |
| Inspect unsuccessful operation runs | `workctl history --unsuccessful --json` |
| Inspect credential requirements offline | `workctl auth inspect --profile code --json` |
| Verify work credentials and renew as needed | `workctl auth preflight` |
| Check code credentials, then run a command | `workctl auth exec --profile code -- bb pr list` |
| Print a paste-ready batch of Bitbucket PRs waiting for approval | `workctl pull-request print-review-request --ready` |
| Check CLI prerequisites | `workctl doctor` |

Replace `~/src` with a repository or workspace directory. With no path, Git
commands use the current directory.

Reset refuses tracked changes and other unsafe states. Cleanup previews by
default. With `--apply`, it protects active local work, saves committed history
in recovery refs, and removes eligible worktrees **including their ignored
files**. Bulk discard additionally authorizes tracked and untracked file loss within
the selected worktrees. Age uses directory creation time; unknown ages stay excluded.
Use exclusions or named scopes to narrow selection, and operation history to inspect
partial failures before retrying. Review the preview before applying cleanup across a workspace.
Docker image cleanup also previews by default. With `--apply`, it removes images that no
container uses, oldest arrival first, until the image store fits the budget.
See the [workctl guide](docs/workctl.md) for authentication, Git policies, and recovery commands.

## Use custom skills

Custom skills live in [`skills`](skills). Installation links the
canonical directory at `~/.agents/skills` for Codex and individual skills into
`~/.claude/skills`. The source lives outside repository discovery paths so each
skill appears once, including when working in this checkout.
The shared `browser-use` skill selects guidance for the host running the chat.

In Codex, invoke a skill with a skill mention, for example:

```text
$surgical-edit
$review-solo
$git-publish-to-origin
```

For discovery checks and TWG refresh instructions, see
[Configuration and skills](docs/configuration.md#custom-skills).

## Share global agent instructions

[`instructions/global.md`](instructions/global.md) holds the rules every agent reads in
every repository. Installation links `~/.codex/AGENTS.md` and `~/.claude/CLAUDE.md` to
it, so Codex and Claude Code read the same file. Rules for this repository stay in
[`AGENTS.md`](AGENTS.md). See
[Configuration and skills](docs/configuration.md#global-agent-instructions) for adopting
an existing hand-written file.

## Change this repository

Enable the Git hooks with `cargo run -- install-git-hooks`. Each commit then runs
`cargo run -- pre-commit` against an isolated snapshot of the staged files.
This checks formatting, compilation, tests, and skill validation. Installation
drift is checked separately and does not block commits.

Publish with `cargo run -- publish`. It pushes a fast-forward of `origin/main`,
verifies the remote tip, and fast-forwards the primary checkout. The pre-push
hook rejects every other push to `origin`, so this repository has no branches
or pull requests there.

See [Development and verification](docs/development.md) for check commands,
architecture, and reset benchmarks. For isolated installation verification, see
[Configuration and skills](docs/configuration.md#verify-installation).

## Reference

- [Configuration and skills](docs/configuration.md): installers, managed links, Codex and Claude Code skills, TWG updates.
- [workctl guide](docs/workctl.md): installation, commands, authentication, Git operations, output, and exit status.
- [Git reference](docs/git.md): reset and cleanup policies, recovery, coordination, and JSON fields.
- [Authentication readiness](docs/authentication.md): profiles, renewal, MFA, command execution, and custom configuration.
- [Development and verification](docs/development.md): hooks, acceptance checks, architecture, and CLI tests.
