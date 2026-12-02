# Configuration and skills

[Back to README](../README.md)

Install and verify the managed home configuration, share custom skills between Codex and Claude Code, and refresh the TWG skill bundle.

## Tooling commands

Config tooling is implemented in Rust via the `workstation-tools` binary.

```bash
cargo run -- check
cargo run -- check-codex-skills
cargo run -- check-claude-skills
cargo run -- check-install
cargo run -- prepare
cargo run -- pre-commit
cargo run -- repair-codex-config
cargo run -- validate
cargo run -- test-validate
cargo run -- install
cargo run --locked --release -- install-workctl
```

Command roles:

- `check`: non-mutating verification for formatting, build, unit tests, skill validation, and regression tests.
- `check-codex-skills`: non-mutating verification that `~/.agents/skills` resolves to `skills`, legacy managed Codex links are absent, Codex config has no deprecated/disabled skill-discovery flags, and Codex prompt input sees each managed skill exactly once from both this checkout and the home directory.
- `check-claude-skills`: non-mutating verification that `~/.claude/skills` mirrors custom skills from `skills`, with every managed link resolving to its registry-validated source and no stale managed links left behind.
- `check-install`: non-mutating verification that all managed home config links, global agent instructions, Codex skills/config, Claude Code skills, and binary ownership, and that `workctl` matches the checking executable. Use `workctl doctor --managed` to check generated completion drift too.
- `repair-codex-config`: removes deprecated/disabled Codex feature flags from `~/.codex/config.toml`.
- `prepare`: runs the same verification as `check`.
- `pre-commit`: validates an isolated snapshot of the Git index, so unstaged and untracked work cannot affect the commit checks. Outside Git, runs `prepare` on the supplied checkout. No home installation is required.
- `install`: intentional home-directory mutation for the `~/.agents/skills` symlink and custom `~/.claude/skills` symlinks, migration of old managed links, Codex config flag repair, `~/.local/bin/workstation-tools` and `~/.local/bin/workctl`, and the global agent instruction links. Codex itself is installed and updated through its official distribution; this installer does not create a Codex launcher.
- `install-workctl`: updates only managed `workctl`, `workstation-tools`, generated zsh completion, and on macOS the hourly Docker image cleanup launch agent; accepts `--home PATH` for an isolated installation. It does not rewrite shell startup or agent configuration.
- `install-git-hooks`: intentional local Git config mutation for `core.hooksPath`.

## Custom skills

This checkout is the single source of truth for custom skills. One `SKILL.md` per skill is shared by every consumer; install adds consumer symlinks that point back at it:

- Source: `skills/<name>/SKILL.md`
- Codex personal skills: `~/.agents/skills -> <checkout>/skills`
- Codex system skills: `~/.codex/skills/.system` stays owned by Codex
- Claude Code link: `~/.claude/skills/<name> -> <checkout>/skills/<name>`

Discovery uses the same source layout for both consumers: a top-level, non-hidden `skills/<name>` directory containing `SKILL.md` is linked; hidden directories and directories without `SKILL.md` are skipped. Linking is idempotent, never clobbers an existing non-managed entry, and removes stale managed links. The shared `browser-use` skill is linked into both consumers and selects host-specific integration guidance. Installation migrates the old managed `~/.agents` link, retargets legacy Claude links, and removes managed custom links from `~/.codex/skills`. Unrelated entries and Codex system skills are preserved. The repository must not contain `.agents/skills`, which would duplicate personal discovery. Installation also removes managed links for the former `chatgpt-browser-use` and `claude-browser-use` skills.

### Codex

Codex v0.131 does not expose custom skills as `/skill-name` slash commands. The `/` menu is for built-in TUI commands such as `/skills` and `/subagents`. Invoke these custom skills with the skill mention surface instead, for example:

```text
$surgical-edit
$review-solo
$review-deep
$git-publish-to-origin
$one-clear-sentence
```

Do not add `register_cmd` to skill front matter. Current Codex ignores that legacy key, so this repo rejects it to avoid implying that custom skills appear as slash commands.

### Claude Code

Claude Code discovers personal skills from `~/.claude/skills/<name>/SKILL.md`, which is the same `SKILL.md` format the registry already validates (`name`, `description`, `allowed-tools`). Install links custom skills into `~/.claude/skills`, creating the directory if it does not exist. Discoverability is proven deterministically: `check-claude-skills` asserts each `~/.claude/skills/<name>` resolves to its registry-validated source, which is exactly the contract Claude Code's loader requires.

## Global agent instructions

[`instructions/global.md`](../instructions/global.md) is the single source of the rules every agent reads in every repository. Install links each agent's global path to it:

- Codex: `~/.codex/AGENTS.md -> <checkout>/instructions/global.md`
- Claude Code: `~/.claude/CLAUDE.md -> <checkout>/instructions/global.md`

Keep the file short and agent-neutral: policy that must hold in every session belongs here, procedure belongs in a skill, and rules for one repository belong in that repository's `AGENTS.md`. The source lives outside agent discovery paths, so working in this checkout loads it once, through the home link.

Install links these last, after every other managed path has converged. An existing file with the same contents is replaced by the link. A hand-written file with different contents is preserved and reported: move anything worth keeping into `instructions/global.md`, remove the file, and run `install` again. `check-install` reports a missing link or an unmanaged file as drift.

## TWG CLI skills

The tracked `twg*` skills are the workflow layer for the TWG CLI. They teach agents to use live CLI help instead of guessing command grammar, route Jira, Confluence, Bitbucket, and cross-product requests to focused workflows, prefer machine-readable output, and distinguish PATH, authentication, authorization, and command errors.

TWG remains the source of the bundle. Because `~/.agents/skills` links into this checkout, an upstream skill refresh overwrites files here and can remove skills omitted by a newer release. Save existing changes before updating, review the resulting diff, and preserve local OAuth recovery and review-context behavior before publishing. Keep unrelated config changes out of the refresh commit. The updater can also replace managed agent links with TWG-owned copies. Back up those copies before restoring links to this checkout, and preserve unrelated skill directories. Then reconcile the managed Codex and Claude Code links:

```bash
twg update --refresh-skills
cargo run -- validate
cargo run -- install
```

Use these read-only checks when diagnosing access or discovery:

```bash
twg doctor -o json
twg help discover-skills "<intent>" -o json
twg help describe "<command-or-skill>" -o json
cargo run -- check-codex-skills
cargo run -- check-claude-skills
```

Do not copy TWG's full command catalog into `AGENTS.md`: command details change with the CLI, while the installed skills use progressive disclosure and query live help. If a new Codex session does not show the skills, run `cargo run -- install`, verify with `check-codex-skills`, and restart Codex so it rebuilds its skill inventory.

## Verify installation

To diagnose the current user's installation, run these explicit checks separately. Installation drift does not block repository commits:

```bash
cargo run -- check-codex-skills
cargo run -- check-claude-skills
cargo run -- check-install
```

For manual verification of install behavior, use a temporary home without touching the real home directory:

```bash
cargo run -- prepare

tmp_home="$(mktemp -d)"
for skill in skill-creator skill-installer; do
  mkdir -p "$tmp_home/.codex/skills/.system/$skill"
  printf 'fixture\n' > "$tmp_home/.codex/skills/.system/$skill/SKILL.md"
done
cargo run -- install --home "$tmp_home"
find "$tmp_home" -maxdepth 4 -type l -exec ls -la {} \;
rm -rf "$tmp_home"
```

Expected symlink behavior:

- `~/.agents` is a real directory; `~/.agents/skills` links to this checkout's `skills` directory.
- `~/.zsh` links to this workstation checkout's `zsh` directory.
- `~/.zshrc` links to this workstation checkout's `zsh/zshrc` file.
- `~/.config/ghostty/config` links to this workstation checkout's `ghostty/config` file.
- `~/Library/Application Support/com.mitchellh.ghostty/config` is absent so Ghostty loads the managed config only once.
- `~/.local/bin/workstation-tools` and `~/.local/bin/workctl` are runnable copies of the Rust multicall executable.
- On macOS, `~/Library/LaunchAgents/io.github.alexandersumer.workctl.docker-image-clean.plist` is a generated regular file that runs the installed `workctl` hourly. It is loaded only when installing into the current account's own home.
- Codex runs directly from the official Homebrew installation. The shell prefers `/opt/homebrew/bin` over older `/usr/local/bin` tools; no config-repair wrapper is installed.
- `~/.codex/skills/.system` remains a Codex-owned directory with Codex system skills.
- Each custom skill is discovered through `~/.agents/skills` and linked individually into `~/.claude/skills`. Old managed `~/.codex/skills/<name>` links are removed.
- `~/.claude/skills` is created if missing; the directory itself is not symlinked, only the per-skill entries inside it.
- Hidden skill directories and directories without `SKILL.md` are not linked into Codex or Claude Code.
- `~/.codex/AGENTS.md` and `~/.claude/CLAUDE.md` link to this workstation checkout's `instructions/global.md` file.
- Existing non-empty files/directories or unrelated symlinks are not replaced automatically.
