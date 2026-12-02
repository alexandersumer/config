use crate::commands::validate_command;
use crate::config_root::config_root_from_exe;
use crate::error::Result;
use crate::install::{
    check_claude_skills_command, check_codex_skills_command, check_install_command, install_command,
};
use crate::registry::{required_custom_skill_names, validate_registry};
use regex::Regex;
use std::collections::BTreeSet;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs as unix_fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

type Mutation = fn(&Path) -> Result<&'static str>;

pub(crate) fn run_regression_tests() -> Result<()> {
    assert_clean_fixture_passes()?;
    let mutations: &[(&str, Mutation)] = &[
        ("missing skill file", mutate_missing_skill_file),
        (
            "missing required custom skill",
            mutate_missing_required_custom_skill,
        ),
        (
            "front matter name mismatch",
            mutate_front_matter_name_mismatch,
        ),
        ("front matter only skill", mutate_front_matter_only_skill),
        ("thin skill body", mutate_thin_skill_body),
        ("placeholder skill body", mutate_placeholder_skill_body),
        (
            "verbose proof policy guidance",
            mutate_verbose_proof_policy_guidance,
        ),
        (
            "narrow proof policy guidance",
            mutate_narrow_proof_policy_guidance,
        ),
    ];
    for (name, mutate) in mutations {
        assert_mutation_fails(name, *mutate)?;
    }
    test_new_skill_validate_flow()?;
    test_required_custom_skill_inventory_matches_current_skills()?;
    test_one_clear_sentence_skill_rewrites_recent_context()?;
    test_clear_merge_blockers_ci_green_gate_helper()?;
    test_branch_description_check_helper()?;
    let factory_scripts = config_root_from_exe()?.join("scripts/software-factory");
    run_command(&factory_scripts, "python3", &["test_factory_workers.py"])?;
    test_pr_writing_skills_use_branch_description()?;
    test_mutating_skill_write_boundaries()?;
    test_delivery_skills_keep_working_until_done()?;
    test_deep_review_skills_require_portable_managed_reviewer_contract()?;
    test_custom_skills_reject_accidental_environment_coupling()?;
    test_removed_skills_leave_no_references()?;
    test_install_command()?;
    test_link_safety()?;
    test_command_failures()?;
    test_git_fetch_ref_cleanup()?;
    test_get_default_branch_refreshes_stale_remote_head()?;
    test_reset_executable()?;
    test_project_alias_zsh_wiring()?;
    test_history_pruner_removes_only_the_failed_command()?;
    test_git_helpers_use_the_remote_base_and_run_a_rejecting_hook_once()?;
    test_pure_prompt_syncs_git_branch_after_cd()?;
    Ok(())
}

fn test_new_skill_validate_flow() -> Result<()> {
    let fixture = copy_fixture()?;
    let skill_dir = fixture.path().join("skills/real-e2e-fixture");
    fs::create_dir(&skill_dir).map_err(|err| {
        format!(
            "{}: cannot create fixture skill directory: {err}",
            skill_dir.display()
        )
    })?;
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: real-e2e-fixture\ndescription: Fixture skill proving validation discovers new valid skills through the public command path.\n---\n\nDrive the public command path, not a helper-only shortcut, when proving newly added skills are discoverable.\nValidate the fixture checkout exactly as the normal config command does.\nThe fixture body is intentionally concrete so failures prove skill validation behavior rather than placeholder rejection.\n",
    )
    .map_err(|err| format!("cannot write fixture skill: {err}"))?;

    validate_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
    ])?;
    Ok(())
}

fn test_required_custom_skill_inventory_matches_current_skills() -> Result<()> {
    let config_root = config_root_from_exe()?;
    let skills_root = config_root.join("skills");
    let mut actual = BTreeSet::new();
    for entry in fs::read_dir(&skills_root)
        .map_err(|err| format!("{}: cannot read skills: {err}", skills_root.display()))?
    {
        let entry = entry.map_err(|err| format!("cannot inspect skill entry: {err}"))?;
        let path = entry.path();
        if !entry
            .file_type()
            .map_err(|err| format!("{}: cannot inspect skill type: {err}", path.display()))?
            .is_dir()
            || entry.file_name().to_string_lossy().starts_with('.')
            || !path.join("SKILL.md").is_file()
        {
            continue;
        }
        actual.insert(entry.file_name().to_string_lossy().to_string());
    }

    let expected: BTreeSet<String> = required_custom_skill_names()
        .iter()
        .map(|name| (*name).to_string())
        .collect();

    if actual != expected {
        let missing_from_required: Vec<&str> =
            actual.difference(&expected).map(String::as_str).collect();
        let missing_from_tree: Vec<&str> =
            expected.difference(&actual).map(String::as_str).collect();
        return Err(format!(
            "required custom skill inventory drifted; missing from REQUIRED_CUSTOM_SKILL_NAMES: {:?}; missing from skills: {:?}",
            missing_from_required, missing_from_tree
        ));
    }

    Ok(())
}

fn test_one_clear_sentence_skill_rewrites_recent_context() -> Result<()> {
    let config_root = config_root_from_exe()?;
    let skill_path = config_root.join("skills/one-clear-sentence/SKILL.md");
    let text = fs::read_to_string(&skill_path).map_err(|err| {
        format!(
            "{}: cannot read one-clear-sentence skill: {err}",
            skill_path.display()
        )
    })?;
    for expected in [
        "The most recent substantive assistant answer, tool result, pasted block, draft, or discussion",
        "compress the user's current target into the single most useful sentence",
        "extract the relevant takeaway rather than preserving every detail",
        "drop file inventories, examples, subtask lists, and incidental evidence",
        "Do not acknowledge, confirm, promise future behavior",
        "Use when the user explicitly asks for one sentence",
        "plain-edit for style cleanup that preserves the source structure",
        "Got it",
        "I will use that style",
    ] {
        if !text.contains(expected) {
            return Err(format!(
                "{}: one-clear-sentence skill must rewrite recent context instead of acknowledging style; missing {expected:?}",
                skill_path.display()
            ));
        }
    }
    Ok(())
}

fn test_clear_merge_blockers_ci_green_gate_helper() -> Result<()> {
    let scripts_dir = config_root_from_exe()?.join("skills/clear-merge-blockers/scripts");
    run_command(&scripts_dir, "python3", &["test_ci_green_gate.py"])
}

fn test_branch_description_check_helper() -> Result<()> {
    let scripts_dir = config_root_from_exe()?.join("skills/branch-description/scripts");
    run_command(&scripts_dir, "python3", &["test_check_pr_description.py"])
}

fn test_pr_writing_skills_use_branch_description() -> Result<()> {
    let config_root = config_root_from_exe()?;
    let contracts: &[(&str, &[&str])] = &[
        (
            "branch-description",
            &[
                "scripts/check_pr_description.py",
                "Never return or publish a description that fails the check",
                "regenerate the title and body from the current cumulative diff and replace both",
            ],
        ),
        (
            "git-publish",
            &[
                "Write the PR title and body with `branch-description`",
                "fails the `branch-description` check",
            ],
        ),
        (
            "clear-merge-blockers",
            &["regenerate its title and description with `branch-description`"],
        ),
    ];

    for (skill_name, expected_fragments) in contracts {
        let skill_path = config_root.join("skills").join(skill_name).join("SKILL.md");
        let text = fs::read_to_string(&skill_path)
            .map_err(|err| format!("{}: cannot read skill: {err}", skill_path.display()))?;
        for expected in *expected_fragments {
            if !text.contains(expected) {
                return Err(format!(
                    "{}: PR descriptions must come from branch-description and pass its check; missing {expected:?}",
                    skill_path.display()
                ));
            }
        }
    }

    Ok(())
}

fn test_mutating_skill_write_boundaries() -> Result<()> {
    let config_root = config_root_from_exe()?;
    let contracts: &[(&str, &[&str])] = &[
        (
            "clear-merge-blockers",
            &[
                "exactly one push URL identifying the review source repository",
                "does not authorize switching branches in the user's checkout",
                "isolated worktree from the verified source revision",
                "include every identified latest alternate SHA",
                "relevant_shas_complete: true",
            ],
        ),
        (
            "resolve-conflict",
            &[
                "marker search is an additional content check",
                "merge-caused semantic integration failure",
                "git ls-files -u",
            ],
        ),
        (
            "sync-main",
            &[
                "git merge --no-commit",
                "complete the merge commit only after",
            ],
        ),
        (
            "strengthen-tests",
            &[
                "explicitly scoped existing behavior",
                "safe fail-then-pass proof",
                "Restore the exact pre-proof state",
                "do not claim the test catches the bug",
            ],
        ),
    ];

    for (skill_name, expected_fragments) in contracts {
        let skill_path = config_root.join("skills").join(skill_name).join("SKILL.md");
        let text = fs::read_to_string(&skill_path)
            .map_err(|err| format!("{}: cannot read skill: {err}", skill_path.display()))?;
        for expected in *expected_fragments {
            if !text.contains(expected) {
                return Err(format!(
                    "{}: mutating skill lost a write-boundary contract; missing {expected:?}",
                    skill_path.display()
                ));
            }
        }
    }

    Ok(())
}

fn test_delivery_skills_keep_working_until_done() -> Result<()> {
    let config_root = config_root_from_exe()?;
    let contracts: &[(&str, &[&str])] = &[
        (
            "drive-to-completion",
            &[
                "after you have exhausted the authorized paths you can advance",
                "One status poll is not a wait",
                "Never end the turn on \"CI is running\"",
                "Make the concrete owner request when authorized",
                "A message delivery or a date in a note alone does not establish a continuation",
                "Persistence never licenses a shortcut",
                "If any remaining action is yours, take it now",
            ],
        ),
        (
            "execute-plan",
            &["Defer a requirement only when the user descoped it or a concrete blocker prevents it"],
        ),
        (
            "git-publish-to-origin",
            &[
                "direct-publish workflow takes precedence",
                "read the exact remote ref before retrying",
                "watch that SHA to a terminal result",
            ],
        ),
        ("fix-failures", &["wait for it inside the turn"]),
        (
            "clear-merge-blockers",
            &[
                "Ending the turn is not a wait",
                "while independent fixes, gate checks, or authorized task closures can proceed",
                "apply its same SHA, completeness, and terminal-state checks directly to fresh provider evidence",
            ],
        ),
    ];

    for (skill_name, expected_fragments) in contracts {
        let skill_path = config_root.join("skills").join(skill_name).join("SKILL.md");
        let text = fs::read_to_string(&skill_path)
            .map_err(|err| format!("{}: cannot read skill: {err}", skill_path.display()))?;
        for expected in *expected_fragments {
            if !text.contains(expected) {
                return Err(format!(
                    "{}: delivery skill lost a keep-working contract; missing {expected:?}",
                    skill_path.display()
                ));
            }
        }
    }

    Ok(())
}

fn test_deep_review_skills_require_portable_managed_reviewer_contract() -> Result<()> {
    let config_root = config_root_from_exe()?;
    let skills_root = config_root.join("skills");

    for skill_name in ["design-review-deep", "review-deep"] {
        let skill_path = skills_root.join(skill_name).join("SKILL.md");
        let text = fs::read_to_string(&skill_path).map_err(|err| {
            format!(
                "{}: cannot read portable deep-review skill: {err}",
                skill_path.display()
            )
        })?;

        for expected in [
            "native managed subagent mechanism",
            "separate fresh contexts",
            "collect a terminal result from each",
            "one separately prompted context per role",
            "explicitly constructed evidence packet",
            "do not pass inherited session context, prior Reviewer output, or conclusions from this session",
            "Run roles concurrently when the harness safely supports it.",
            "Otherwise run them sequentially or in bounded waves as separate fresh contexts",
            "limited concurrency changes latency, not the review contract",
            "Collect every initial result before validating output or candidates.",
            "detached or scheduled execution",
            "recursive validation delegation",
            "After collecting all initial results, retry only invalid roles once",
            "smaller evidence packet and a new fresh context",
            "Run multiple retries concurrently when safely supported; otherwise run them separately.",
            "Do not rerun valid roles.",
            "If any retried role is still invalid, validate the usable results",
            "Review inconclusive",
            "Reviewer output is candidate evidence, not authority",
        ] {
            if !text.contains(expected) {
                return Err(format!(
                    "{}: deep-review skills must state the portable managed-reviewer contract; missing {expected:?}",
                    skill_path.display()
                ));
            }
        }

        for forbidden in [
            "multi_tool_use.parallel",
            "functions.invoke_agent",
            "background=false",
            "`spawn_agent`",
            "`schedule_task`",
            "Axiom",
        ] {
            if text.contains(forbidden) {
                return Err(format!(
                    "{}: deep-review skills must not encode a harness-specific reviewer API; found {forbidden:?}",
                    skill_path.display()
                ));
            }
        }
    }

    let skill_specific_contracts: &[(&str, &[&str])] = &[
        (
            "review-deep",
            &["surrounding unchanged code", "{CODE_CONTEXT}"],
        ),
        (
            "design-review-deep",
            &["No existing implementation; review as a standalone design"],
        ),
    ];
    for (skill_name, expected_fragments) in skill_specific_contracts {
        let skill_path = skills_root.join(skill_name).join("SKILL.md");
        let text = fs::read_to_string(&skill_path).map_err(|err| {
            format!(
                "{}: cannot read skill-specific deep-review contract: {err}",
                skill_path.display()
            )
        })?;
        for expected in *expected_fragments {
            if !text.contains(expected) {
                return Err(format!(
                    "{}: deep-review skill lost scoped evidence support; missing {expected:?}",
                    skill_path.display()
                ));
            }
        }
    }

    Ok(())
}

/// Skills removed from this repository. A leftover mention would send an agent
/// to a skill that no longer exists.
const REMOVED_SKILL_NAMES: &[&str] = &[
    "address-comments",
    "grill-me",
    "prove-check",
    "study-code",
    "understand-system",
    "update-agi-essay",
];

fn test_removed_skills_leave_no_references() -> Result<()> {
    let config_root = config_root_from_exe()?;
    let mut documents = vec![config_root.join("README.md"), config_root.join("AGENTS.md")];
    // Global agent instructions are read in every session, so they count too.
    for directory in ["skills", "docs", "instructions"] {
        for entry in walkdir::WalkDir::new(config_root.join(directory)) {
            let entry = entry.map_err(|err| format!("cannot walk {directory}: {err}"))?;
            if entry.file_type().is_file()
                && entry.path().extension().is_some_and(|ext| ext == "md")
            {
                documents.push(entry.into_path());
            }
        }
    }
    for name in REMOVED_SKILL_NAMES {
        let directory = config_root.join("skills").join(name);
        if directory.exists() {
            return Err(format!(
                "{}: removed skill is back; drop it from REMOVED_SKILL_NAMES if that is intended",
                directory.display()
            ));
        }
        // A whole name only: `review-solo` must not match inside `design-review-solo`.
        let mention = Regex::new(&format!(
            "(^|[^a-z0-9-]){}([^a-z0-9-]|$)",
            regex::escape(name)
        ))
        .map_err(|err| format!("invalid removed-skill pattern: {err}"))?;
        for document in &documents {
            let text = fs::read_to_string(document)
                .map_err(|err| format!("{}: cannot read document: {err}", document.display()))?;
            if let Some(line) = text.lines().position(|line| mention.is_match(line)) {
                return Err(format!(
                    "{}:{}: mentions the removed skill {name:?}; replace the pointer with the guidance it relied on",
                    document.display(),
                    line + 1
                ));
            }
        }
    }
    Ok(())
}

fn test_custom_skills_reject_accidental_environment_coupling() -> Result<()> {
    let config_root = config_root_from_exe()?;
    let skills_root = config_root.join("skills");
    let mac_home = Regex::new(r"/Users/[A-Za-z0-9._-]+")
        .map_err(|err| format!("invalid macOS home-path regression regex: {err}"))?;
    let linux_home = Regex::new(r"/home/[A-Za-z0-9._-]+")
        .map_err(|err| format!("invalid Linux home-path regression regex: {err}"))?;

    for entry in fs::read_dir(&skills_root)
        .map_err(|err| format!("{}: cannot read skills: {err}", skills_root.display()))?
    {
        let entry = entry.map_err(|err| format!("cannot inspect skill entry: {err}"))?;
        let path = entry.path();
        if !entry
            .file_type()
            .map_err(|err| format!("{}: cannot inspect skill type: {err}", path.display()))?
            .is_dir()
            || entry.file_name().to_string_lossy().starts_with('.')
        {
            continue;
        }

        let skill_path = path.join("SKILL.md");
        if !skill_path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&skill_path)
            .map_err(|err| format!("{}: cannot read skill: {err}", skill_path.display()))?;

        for forbidden in ["atlassian/alta", "~/oss", "~/atlassian"] {
            if text.contains(forbidden) {
                return Err(format!(
                    "{}: custom skills must not depend on a fixed personal checkout or collection root; found {forbidden:?}",
                    skill_path.display()
                ));
            }
        }

        for (line_index, line) in text.lines().enumerate() {
            if !mac_home.is_match(line) && !linux_home.is_match(line) {
                continue;
            }
            return Err(format!(
                "{}:{}: custom skills must resolve local resources instead of embedding a personal absolute home path; use a placeholder such as /Users/<username> in documentation",
                skill_path.display(),
                line_index + 1
            ));
        }
    }

    Ok(())
}

pub(crate) fn test_install_command() -> Result<()> {
    let fixture = copy_fixture()?;
    let hidden_skill_dir = fixture.path().join("skills/.system");
    fs::create_dir_all(&hidden_skill_dir).map_err(|err| {
        format!(
            "{}: cannot create hidden fixture skill: {err}",
            hidden_skill_dir.display()
        )
    })?;
    fs::write(hidden_skill_dir.join("SKILL.md"), "hidden fixture\n")
        .map_err(|err| format!("cannot write hidden fixture skill: {err}"))?;
    let non_skill_dir = fixture.path().join("skills/not-a-skill");
    fs::create_dir(&non_skill_dir).map_err(|err| {
        format!(
            "{}: cannot create non-skill fixture directory: {err}",
            non_skill_dir.display()
        )
    })?;

    let home = tempfile::Builder::new()
        .prefix("tmp_config_install_home_")
        .tempdir()
        .map_err(|err| format!("cannot create temp install home: {err}"))?;
    create_codex_system_skills(home.path())?;
    let ghostty_app_config_dir = home
        .path()
        .join("Library/Application Support/com.mitchellh.ghostty");
    fs::create_dir_all(&ghostty_app_config_dir)
        .map_err(|err| format!("cannot create duplicate Ghostty config fixture dir: {err}"))?;
    #[cfg(unix)]
    {
        unix_fs::symlink(
            fixture.path().join("ghostty/config"),
            ghostty_app_config_dir.join("config"),
        )
        .map_err(|err| format!("cannot create duplicate Ghostty config fixture symlink: {err}"))?;
    }
    #[cfg(not(unix))]
    {
        fs::copy(
            fixture.path().join("ghostty/config"),
            ghostty_app_config_dir.join("config"),
        )
        .map_err(|err| format!("cannot create duplicate Ghostty config fixture file: {err}"))?;
    }
    let codex_config = home.path().join(".codex/config.toml");
    fs::write(
        &codex_config,
        "model = \"gpt-5.5\"\n\n[features]\n  codex_hooks = true\n  hooks = true\n  apps = false\n",
    )
    .map_err(|err| {
        format!(
            "{}: cannot write Codex config fixture: {err}",
            codex_config.display()
        )
    })?;
    #[cfg(unix)]
    {
        unix_fs::symlink(fixture.path().join(".agents"), home.path().join(".agents"))
            .map_err(|err| err.to_string())?;
        fs::create_dir_all(home.path().join(".claude/skills")).map_err(|err| err.to_string())?;
        for consumer in [".codex/skills", ".claude/skills"] {
            unix_fs::symlink(
                fixture.path().join(".agents/skills/surgical-edit"),
                home.path().join(consumer).join("surgical-edit"),
            )
            .map_err(|err| err.to_string())?;
        }
    }
    let stale_managed_skill = home.path().join(".codex/skills/review-code");
    let browser_skill_links = [
        ".codex/skills/chatgpt-browser-use",
        ".claude/skills/claude-browser-use",
        ".claude/skills/chatgpt-browser-use",
        ".codex/skills/claude-browser-use",
    ];
    #[cfg(unix)]
    for link in browser_skill_links {
        let target = home.path().join(link);
        fs::create_dir_all(target.parent().unwrap())
            .map_err(|err| format!("cannot create browser skill fixture directory: {err}"))?;
        let source = target.file_name().unwrap();
        unix_fs::symlink(fixture.path().join("skills").join(source), &target)
            .map_err(|err| format!("cannot create browser skill link fixture: {err}"))?;
    }
    let external_skill_dir = home.path().join("external-skill");
    fs::create_dir(&external_skill_dir)
        .map_err(|err| format!("cannot create external skill fixture: {err}"))?;
    #[cfg(unix)]
    {
        unix_fs::symlink(
            fixture.path().join("skills/review-code"),
            &stale_managed_skill,
        )
        .map_err(|err| format!("cannot create stale managed skill symlink: {err}"))?;
        unix_fs::symlink(
            &external_skill_dir,
            home.path().join(".codex/skills/external-skill"),
        )
        .map_err(|err| format!("cannot create external skill symlink: {err}"))?;
    }

    let initial_install_drift = check_install_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])
    .expect_err("install drift check should fail before install converges managed config");
    for expected in [
        "Managed config installation drift detected",
        "Ghostty loads it after ~/.config/ghostty/config",
        "deprecated [features].codex_hooks must be removed",
        "[features].apps must not be forced off",
        "is a stale managed Codex skill symlink",
        "is missing; expected symlink",
        ".codex/AGENTS.md is missing; expected symlink",
        ".claude/CLAUDE.md is missing; expected symlink",
    ] {
        if !initial_install_drift.contains(expected) {
            return Err(format!(
                "initial install drift check missed {expected:?}: {initial_install_drift}"
            ));
        }
    }

    let initial_codex_drift = check_codex_skills_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])
    .expect_err("Codex skill drift check should fail before install converges custom links");
    if !initial_codex_drift.contains("Custom Codex skill installation drift detected") {
        return Err(format!(
            "initial Codex skill drift check reported unexpected output: {initial_codex_drift}"
        ));
    }

    let initial_claude_drift = check_claude_skills_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])
    .expect_err("Claude skill drift check should fail before install converges custom links");
    if !initial_claude_drift.contains("Custom Claude Code skill installation drift detected") {
        return Err(format!(
            "initial Claude skill drift check reported unexpected output: {initial_claude_drift}"
        ));
    }

    install_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])?;
    let repaired_codex_config = fs::read_to_string(&codex_config).map_err(|err| {
        format!(
            "{}: cannot read repaired Codex config: {err}",
            codex_config.display()
        )
    })?;
    if repaired_codex_config.contains("codex_hooks")
        || repaired_codex_config.contains("apps = false")
    {
        return Err(format!(
            "install did not repair deprecated/disabled Codex config flags:\n{repaired_codex_config}"
        ));
    }

    assert_symlink_resolves_to(
        &home.path().join(".agents/skills"),
        &fixture.path().join("skills"),
    )?;
    if home
        .path()
        .join(".agents/skills/surgical-edit")
        .canonicalize()
        .map_err(|err| err.to_string())?
        != fixture
            .path()
            .join("skills/surgical-edit")
            .canonicalize()
            .map_err(|err| err.to_string())?
    {
        return Err("personal skill does not resolve to canonical source".into());
    }
    if home
        .path()
        .join(".agents/skills/browser-use")
        .canonicalize()
        .map_err(|err| err.to_string())?
        != fixture
            .path()
            .join("skills/browser-use")
            .canonicalize()
            .map_err(|err| err.to_string())?
    {
        return Err("personal skill does not resolve to canonical source".into());
    }
    assert_symlink_resolves_to(
        &home.path().join(".claude/skills/browser-use"),
        &fixture.path().join("skills/browser-use"),
    )?;
    for link in browser_skill_links {
        let path = home.path().join(link);
        if path.exists() || path.is_symlink() {
            return Err(format!(
                "install left an excluded or stale browser skill link: {link}"
            ));
        }
    }
    if home
        .path()
        .join(".agents/skills/branch-description")
        .canonicalize()
        .map_err(|err| err.to_string())?
        != fixture
            .path()
            .join("skills/branch-description")
            .canonicalize()
            .map_err(|err| err.to_string())?
    {
        return Err("personal skill does not resolve to canonical source".into());
    }
    assert_symlink_resolves_to(
        &home.path().join(".claude/skills/surgical-edit"),
        &fixture.path().join("skills/surgical-edit"),
    )?;
    assert_symlink_resolves_to(
        &home.path().join(".claude/skills/branch-description"),
        &fixture.path().join("skills/branch-description"),
    )?;
    assert_symlink_resolves_to(
        &home.path().join(".zshrc"),
        &fixture.path().join("zsh/zshrc"),
    )?;
    assert_symlink_resolves_to(&home.path().join(".zsh"), &fixture.path().join("zsh"))?;
    assert_symlink_resolves_to(
        &home.path().join(".config/ghostty/config"),
        &fixture.path().join("ghostty/config"),
    )?;
    for agent_instructions in [".codex/AGENTS.md", ".claude/CLAUDE.md"] {
        assert_symlink_resolves_to(
            &home.path().join(agent_instructions),
            &fixture.path().join("instructions/global.md"),
        )?;
    }
    let duplicate_ghostty_app_config = home
        .path()
        .join("Library/Application Support/com.mitchellh.ghostty/config");
    if duplicate_ghostty_app_config.exists() || duplicate_ghostty_app_config.is_symlink() {
        return Err(format!(
            "install should remove duplicate Ghostty app config: {}",
            duplicate_ghostty_app_config.display()
        ));
    }
    check_install_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])?;
    let installed_binary = home.path().join(".local/bin/workstation-tools");
    if !installed_binary.is_file() {
        return Err(format!(
            "install should create runnable workstation-tools binary at {}",
            installed_binary.display()
        ));
    }
    let codex_path = home.path().join(".local/bin/codex");
    if codex_path.exists() || codex_path.is_symlink() {
        return Err("install must not create a Codex wrapper".to_string());
    }
    #[cfg(unix)]
    if fs::metadata(&installed_binary)
        .map_err(|err| format!("cannot inspect installed workstation-tools binary: {err}"))?
        .permissions()
        .mode()
        & 0o111
        == 0
    {
        return Err("installed workstation-tools binary should be executable".to_string());
    }
    run_command(
        home.path(),
        installed_binary.to_string_lossy().as_ref(),
        &["--help"],
    )?;
    let reset_binary = home.path().join(".local/bin/workctl");
    let help = run_command_output(
        home.path(),
        reset_binary.to_string_lossy().as_ref(),
        &["--help"],
    )?;
    if !help.contains("Usage: workctl") {
        return Err("installed reset executable does not dispatch independently".into());
    }
    if home.path().join(".codex/skills/.system").is_symlink() {
        return Err("install replaced Codex-owned .system with a symlink".to_string());
    }
    if home.path().join(".codex/skills/.system/.system").exists() {
        return Err("install linked hidden .system as a custom Codex skill".to_string());
    }
    if home.path().join(".codex/skills/not-a-skill").exists() {
        return Err("install linked a directory without SKILL.md as a Codex skill".to_string());
    }
    if home.path().join(".codex/skills/surgical-edit").is_symlink() {
        return Err("install left duplicate legacy Codex discovery".into());
    }
    if stale_managed_skill.exists() || stale_managed_skill.is_symlink() {
        return Err("install left a stale managed Codex skill symlink behind".to_string());
    }
    assert_symlink_resolves_to(
        &home.path().join(".codex/skills/external-skill"),
        &external_skill_dir,
    )?;
    check_codex_skills_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])?;
    if home.path().join(".claude/skills/not-a-skill").exists() {
        return Err("install linked a directory without SKILL.md as a Claude skill".to_string());
    }
    if home.path().join(".claude/skills/.system").exists() {
        return Err("install linked hidden .system as a Claude skill".to_string());
    }
    check_claude_skills_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])?;

    let removed_claude_skill = home.path().join(".claude/skills/removed-skill");
    #[cfg(unix)]
    unix_fs::symlink(
        fixture.path().join("skills/removed-skill"),
        &removed_claude_skill,
    )
    .map_err(|err| format!("cannot create removed managed Claude skill symlink: {err}"))?;
    let stale_claude_drift = check_claude_skills_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])
    .expect_err("Claude skill drift check should fail when a removed managed link remains");
    if !stale_claude_drift.contains("removed-skill")
        || !stale_claude_drift.contains("is a stale managed Claude Code skill symlink")
    {
        return Err(format!(
            "stale managed Claude skill drift check missed removed-skill: {stale_claude_drift}"
        ));
    }
    let external_codex = "#!/bin/sh\nexit 0\n";
    fs::write(&codex_path, external_codex)
        .map_err(|err| format!("cannot create independently installed Codex fixture: {err}"))?;
    install_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])?;
    if fs::read_to_string(&codex_path)
        .map_err(|err| format!("cannot read independently installed Codex fixture: {err}"))?
        != external_codex
    {
        return Err("reinstall must preserve independently installed Codex".to_string());
    }
    if removed_claude_skill.exists() || removed_claude_skill.is_symlink() {
        return Err("install left a stale managed Claude skill symlink behind".to_string());
    }
    check_claude_skills_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])?;

    let removed_skill = home.path().join(".codex/skills/removed-skill");
    #[cfg(unix)]
    unix_fs::symlink(fixture.path().join("skills/removed-skill"), &removed_skill)
        .map_err(|err| format!("cannot create removed managed skill symlink: {err}"))?;
    let stale_drift = check_codex_skills_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])
    .expect_err("Codex skill drift check should fail when a removed managed skill link remains");
    if !stale_drift.contains("removed-skill")
        || !stale_drift.contains("is a stale managed Codex skill symlink")
    {
        return Err(format!(
            "stale managed Codex skill drift check missed removed-skill: {stale_drift}"
        ));
    }

    install_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])?;
    check_codex_skills_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])?;

    let missing_source_skill = fixture.path().join("skills/auth-preflight");
    fs::remove_dir_all(&missing_source_skill).map_err(|err| {
        format!(
            "{}: cannot remove required source skill fixture: {err}",
            missing_source_skill.display()
        )
    })?;
    let invalid_source_check = check_codex_skills_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])
    .expect_err(
        "Codex skill drift check should fail when source registry is missing a required skill",
    );
    if !invalid_source_check.contains("missing required custom skills: auth-preflight") {
        return Err(format!(
            "Codex skill drift check did not reject invalid source registry: {invalid_source_check}"
        ));
    }
    let invalid_source_install = install_command(&[
        "--config-root".to_string(),
        fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])
    .expect_err(
        "install should fail before mutating when source registry is missing a required skill",
    );
    if !invalid_source_install.contains("missing required custom skills: auth-preflight") {
        return Err(format!(
            "install did not reject invalid source registry: {invalid_source_install}"
        ));
    }
    Ok(())
}

pub(crate) fn test_link_safety() -> Result<()> {
    let missing_codex_fixture = copy_fixture()?;
    let missing_codex_home = tempfile::Builder::new()
        .prefix("tmp_codex_install_missing_system_")
        .tempdir()
        .map_err(|err| format!("cannot create missing Codex system home: {err}"))?;
    let missing_codex_error = install_command(&[
        "--config-root".to_string(),
        missing_codex_fixture.path().display().to_string(),
        "--home".to_string(),
        missing_codex_home.path().display().to_string(),
    ])
    .expect_err("install should require Codex .system skills before linking custom Codex skills");
    if !missing_codex_error.contains("Codex system skills directory") {
        return Err(format!(
            "unexpected missing Codex system error: {missing_codex_error}"
        ));
    }

    let codex_conflict_fixture = copy_fixture()?;
    let codex_conflict_home = tempfile::Builder::new()
        .prefix("tmp_codex_install_conflict_")
        .tempdir()
        .map_err(|err| format!("cannot create Codex conflict home: {err}"))?;
    create_codex_system_skills(codex_conflict_home.path())?;
    let conflicting_skill = codex_conflict_home.path().join(".agents/skills");
    fs::create_dir_all(&conflicting_skill).map_err(|err| {
        format!(
            "{}: cannot create conflicting Codex skill: {err}",
            conflicting_skill.display()
        )
    })?;
    fs::write(conflicting_skill.join("keep"), "do not delete")
        .map_err(|err| format!("cannot write conflicting Codex skill file: {err}"))?;
    let codex_conflict_error = install_command(&[
        "--config-root".to_string(),
        codex_conflict_fixture.path().display().to_string(),
        "--home".to_string(),
        codex_conflict_home.path().display().to_string(),
    ])
    .expect_err("install should reject existing conflicting Codex skill entries");
    if !codex_conflict_error.contains("expected Codex skill symlink") {
        return Err(format!(
            "unexpected Codex conflict error: {codex_conflict_error}"
        ));
    }
    if !conflicting_skill.join("keep").is_file() {
        return Err("install removed data from conflicting Codex skill directory".to_string());
    }

    let claude_conflict_fixture = copy_fixture()?;
    let claude_conflict_home = tempfile::Builder::new()
        .prefix("tmp_claude_install_conflict_")
        .tempdir()
        .map_err(|err| format!("cannot create Claude conflict home: {err}"))?;
    create_codex_system_skills(claude_conflict_home.path())?;
    let conflicting_claude_skill = claude_conflict_home
        .path()
        .join(".claude/skills/surgical-edit");
    fs::create_dir_all(&conflicting_claude_skill).map_err(|err| {
        format!(
            "{}: cannot create conflicting Claude skill: {err}",
            conflicting_claude_skill.display()
        )
    })?;
    fs::write(conflicting_claude_skill.join("keep"), "do not delete")
        .map_err(|err| format!("cannot write conflicting Claude skill file: {err}"))?;
    let claude_conflict_error = install_command(&[
        "--config-root".to_string(),
        claude_conflict_fixture.path().display().to_string(),
        "--home".to_string(),
        claude_conflict_home.path().display().to_string(),
    ])
    .expect_err("install should reject existing conflicting Claude skill entries");
    if !claude_conflict_error.contains("expected Claude Code skill symlink") {
        return Err(format!(
            "unexpected Claude conflict error: {claude_conflict_error}"
        ));
    }
    if !conflicting_claude_skill.join("keep").is_file() {
        return Err("install removed data from conflicting Claude skill directory".to_string());
    }

    let install_fixture = copy_fixture()?;
    let home = tempfile::Builder::new()
        .prefix("tmp_config_install_safety_")
        .tempdir()
        .map_err(|err| format!("cannot create temp install home: {err}"))?;
    create_codex_system_skills(home.path())?;
    fs::create_dir_all(home.path().join(".agents/skills"))
        .map_err(|err| format!("cannot create fixture .agents directory: {err}"))?;
    fs::write(home.path().join(".agents/skills/keep"), "do not delete")
        .map_err(|err| format!("cannot write fixture .agents file: {err}"))?;
    let install_error = install_command(&[
        "--config-root".to_string(),
        install_fixture.path().display().to_string(),
        "--home".to_string(),
        home.path().display().to_string(),
    ])
    .expect_err("install should reject non-empty home .agents directories");
    if !install_error.contains("expected Codex skill symlink") {
        return Err(format!("unexpected install error: {install_error}"));
    }
    if !home.path().join(".agents/skills/keep").is_file() {
        return Err("install removed data from non-empty home .agents directory".to_string());
    }

    let matching_file_fixture = copy_fixture()?;
    let matching_file_home = tempfile::Builder::new()
        .prefix("tmp_config_install_matching_file_")
        .tempdir()
        .map_err(|err| format!("cannot create matching file home: {err}"))?;
    create_codex_system_skills(matching_file_home.path())?;
    fs::copy(
        matching_file_fixture.path().join("zsh/zshrc"),
        matching_file_home.path().join(".zshrc"),
    )
    .map_err(|err| format!("cannot copy matching zshrc fixture: {err}"))?;
    install_command(&[
        "--config-root".to_string(),
        matching_file_fixture.path().display().to_string(),
        "--home".to_string(),
        matching_file_home.path().display().to_string(),
    ])?;
    assert_symlink_resolves_to(
        &matching_file_home.path().join(".zshrc"),
        &matching_file_fixture.path().join("zsh/zshrc"),
    )?;

    let divergent_file_fixture = copy_fixture()?;
    let divergent_file_home = tempfile::Builder::new()
        .prefix("tmp_config_install_divergent_file_")
        .tempdir()
        .map_err(|err| format!("cannot create divergent file home: {err}"))?;
    create_codex_system_skills(divergent_file_home.path())?;
    fs::write(
        divergent_file_home.path().join(".zshrc"),
        "do not replace
",
    )
    .map_err(|err| format!("cannot write divergent zshrc fixture: {err}"))?;
    let divergent_file_error = install_command(&[
        "--config-root".to_string(),
        divergent_file_fixture.path().display().to_string(),
        "--home".to_string(),
        divergent_file_home.path().display().to_string(),
    ])
    .expect_err("install should reject divergent home config files");
    if !divergent_file_error.contains("different contents") {
        return Err(format!(
            "unexpected divergent file error: {divergent_file_error}"
        ));
    }
    if !divergent_file_home.path().join(".zshrc").is_file() {
        return Err("install removed divergent home config file".to_string());
    }

    let matching_instructions_fixture = copy_fixture()?;
    let matching_instructions_home = tempfile::Builder::new()
        .prefix("tmp_config_install_matching_instructions_")
        .tempdir()
        .map_err(|err| format!("cannot create matching instructions home: {err}"))?;
    create_codex_system_skills(matching_instructions_home.path())?;
    fs::create_dir_all(matching_instructions_home.path().join(".claude"))
        .map_err(|err| format!("cannot create matching instructions directory: {err}"))?;
    fs::copy(
        matching_instructions_fixture
            .path()
            .join("instructions/global.md"),
        matching_instructions_home.path().join(".claude/CLAUDE.md"),
    )
    .map_err(|err| format!("cannot copy matching instructions fixture: {err}"))?;
    install_command(&[
        "--config-root".to_string(),
        matching_instructions_fixture.path().display().to_string(),
        "--home".to_string(),
        matching_instructions_home.path().display().to_string(),
    ])?;
    assert_symlink_resolves_to(
        &matching_instructions_home.path().join(".claude/CLAUDE.md"),
        &matching_instructions_fixture
            .path()
            .join("instructions/global.md"),
    )?;

    let divergent_instructions_fixture = copy_fixture()?;
    let divergent_instructions_home = tempfile::Builder::new()
        .prefix("tmp_config_install_divergent_instructions_")
        .tempdir()
        .map_err(|err| format!("cannot create divergent instructions home: {err}"))?;
    create_codex_system_skills(divergent_instructions_home.path())?;
    fs::create_dir_all(divergent_instructions_home.path().join(".claude"))
        .map_err(|err| format!("cannot create divergent instructions directory: {err}"))?;
    let hand_written_instructions = [".codex/AGENTS.md", ".claude/CLAUDE.md"];
    for relative in hand_written_instructions {
        fs::write(
            divergent_instructions_home.path().join(relative),
            "do not replace\n",
        )
        .map_err(|err| format!("cannot write divergent {relative} fixture: {err}"))?;
    }
    let divergent_instructions_error = install_command(&[
        "--config-root".to_string(),
        divergent_instructions_fixture.path().display().to_string(),
        "--home".to_string(),
        divergent_instructions_home.path().display().to_string(),
    ])
    .expect_err("install should reject hand-written agent instruction files");
    for relative in hand_written_instructions {
        if !divergent_instructions_error.contains(&format!(
            "{relative} already exists with different contents"
        )) {
            return Err(format!(
                "install did not report hand-written {relative}: {divergent_instructions_error}"
            ));
        }
        let preserved = fs::read_to_string(divergent_instructions_home.path().join(relative))
            .map_err(|err| format!("cannot read preserved {relative}: {err}"))?;
        if preserved != "do not replace\n" {
            return Err(format!("install changed hand-written {relative}"));
        }
    }
    assert_symlink_resolves_to(
        &divergent_instructions_home.path().join(".zshrc"),
        &divergent_instructions_fixture.path().join("zsh/zshrc"),
    )?;

    let binary_conflict_fixture = copy_fixture()?;
    let binary_conflict_home = tempfile::Builder::new()
        .prefix("tmp_config_install_binary_conflict_")
        .tempdir()
        .map_err(|err| format!("cannot create binary conflict home: {err}"))?;
    create_codex_system_skills(binary_conflict_home.path())?;
    let binary_conflict = binary_conflict_home
        .path()
        .join(".local/bin/workstation-tools");
    fs::create_dir_all(
        binary_conflict
            .parent()
            .ok_or("binary target has no parent")?,
    )
    .map_err(|err| format!("cannot create binary conflict parent: {err}"))?;
    fs::write(&binary_conflict, "do not replace")
        .map_err(|err| format!("cannot write binary conflict fixture: {err}"))?;
    let binary_conflict_error = install_command(&[
        "--config-root".to_string(),
        binary_conflict_fixture.path().display().to_string(),
        "--home".to_string(),
        binary_conflict_home.path().display().to_string(),
    ])
    .expect_err("install should reject unrelated workstation-tools binary target");
    if !binary_conflict_error.contains("managed workstation-tools binary") {
        return Err(format!(
            "unexpected binary conflict error: {binary_conflict_error}"
        ));
    }
    if fs::read_to_string(&binary_conflict)
        .map_err(|err| format!("cannot read binary conflict fixture: {err}"))?
        != "do not replace"
    {
        return Err("install replaced unrelated workstation-tools binary target".to_string());
    }
    Ok(())
}

pub(crate) fn test_command_failures() -> Result<()> {
    let invalid_fixture = copy_fixture()?;
    mutate_missing_skill_file(invalid_fixture.path())?;
    let validate_error = validate_command(&[
        "--config-root".to_string(),
        invalid_fixture.path().display().to_string(),
    ])
    .expect_err("validate should fail when validation errors exist");
    if !validate_error.contains("Config validation failed") {
        return Err(format!("unexpected validate error: {validate_error}"));
    }
    Ok(())
}

fn test_git_fetch_ref_cleanup() -> Result<()> {
    let config_root = std::env::current_dir()
        .map_err(|err| format!("cannot determine config root for git cleanup test: {err}"))?;
    if !config_root.join("zsh/git-functions.zsh").is_file() {
        return Err(format!(
            "{}: git cleanup test must run from workstation repo root",
            config_root.display()
        ));
    }
    let work = tempfile::Builder::new()
        .prefix("tmp_git_fetch_ref_cleanup_")
        .tempdir()
        .map_err(|err| format!("cannot create temp git cleanup repo: {err}"))?;

    run_command(work.path(), "git", &["init", "--initial-branch=main"])?;
    run_command(
        work.path(),
        "git",
        &["config", "user.email", "test@example.com"],
    )?;
    run_command(work.path(), "git", &["config", "user.name", "Test User"])?;
    fs::write(work.path().join("file.txt"), "base\n")
        .map_err(|err| format!("cannot write git fixture file: {err}"))?;
    run_command(work.path(), "git", &["add", "file.txt"])?;
    run_command(work.path(), "git", &["commit", "-m", "base"])?;
    run_command(work.path(), "git", &["checkout", "-b", "feature"])?;
    fs::write(work.path().join("file.txt"), "feature\n")
        .map_err(|err| format!("cannot write feature fixture file: {err}"))?;
    run_command(work.path(), "git", &["commit", "-am", "feature"])?;
    let remote = tempfile::Builder::new()
        .prefix("tmp_git_fetch_ref_cleanup_remote_")
        .tempdir()
        .map_err(|err| format!("cannot create temp remote: {err}"))?;
    run_command(remote.path(), "git", &["init", "--bare"])?;
    run_command(
        work.path(),
        "git",
        &[
            "remote",
            "add",
            "origin",
            remote.path().to_string_lossy().as_ref(),
        ],
    )?;
    run_command(work.path(), "git", &["push", "-u", "origin", "main"])?;
    run_command(work.path(), "git", &["push", "-u", "origin", "feature"])?;

    run_command(work.path(), "git", &["checkout", "main"])?;
    run_command(work.path(), "git", &["fetch", "origin", "feature"])?;
    assert_ref_exists(work.path(), "FETCH_HEAD")?;
    assert_ref_exists(work.path(), "refs/remotes/origin/feature")?;

    let script = format!(
        r#"source "{}"
git update-ref -d refs/remotes/origin/feature || exit $?
"#,
        config_root.join("zsh/git-functions.zsh").display()
    );
    run_command(work.path(), "zsh", &["-c", &script])?;
    assert_ref_missing(work.path(), "refs/remotes/origin/feature")?;
    Ok(())
}

fn test_get_default_branch_refreshes_stale_remote_head() -> Result<()> {
    let config_root = std::env::current_dir()
        .map_err(|err| format!("cannot determine config root for default branch test: {err}"))?;
    if !config_root.join("zsh/git-functions.zsh").is_file() {
        return Err(format!(
            "{}: default branch test must run from workstation repo root",
            config_root.display()
        ));
    }

    let seed = tempfile::Builder::new()
        .prefix("tmp_default_branch_seed_")
        .tempdir()
        .map_err(|err| format!("cannot create temp seed repo: {err}"))?;
    let remote = tempfile::Builder::new()
        .prefix("tmp_default_branch_remote_")
        .tempdir()
        .map_err(|err| format!("cannot create temp remote repo: {err}"))?;
    let work_parent = tempfile::Builder::new()
        .prefix("tmp_default_branch_work_")
        .tempdir()
        .map_err(|err| format!("cannot create temp work parent: {err}"))?;
    let work = work_parent.path().join("work");

    run_command(seed.path(), "git", &["init", "--initial-branch=master"])?;
    run_command(
        seed.path(),
        "git",
        &["config", "user.email", "test@example.com"],
    )?;
    run_command(seed.path(), "git", &["config", "user.name", "Test User"])?;
    fs::write(seed.path().join("file.txt"), "master\n")
        .map_err(|err| format!("cannot write seed fixture file: {err}"))?;
    run_command(seed.path(), "git", &["add", "file.txt"])?;
    run_command(seed.path(), "git", &["commit", "-m", "master"])?;

    run_command(remote.path(), "git", &["init", "--bare"])?;
    run_command(
        remote.path(),
        "git",
        &["symbolic-ref", "HEAD", "refs/heads/master"],
    )?;
    run_command(
        seed.path(),
        "git",
        &[
            "remote",
            "add",
            "origin",
            remote.path().to_string_lossy().as_ref(),
        ],
    )?;
    run_command(seed.path(), "git", &["push", "-u", "origin", "master"])?;
    run_command(
        work_parent.path(),
        "git",
        &[
            "clone",
            remote.path().to_string_lossy().as_ref(),
            work.to_string_lossy().as_ref(),
        ],
    )?;

    run_command(seed.path(), "git", &["checkout", "-b", "main"])?;
    fs::write(seed.path().join("file.txt"), "main\n")
        .map_err(|err| format!("cannot update seed fixture file: {err}"))?;
    run_command(seed.path(), "git", &["commit", "-am", "main"])?;
    run_command(seed.path(), "git", &["push", "-u", "origin", "main"])?;
    run_command(
        remote.path(),
        "git",
        &["symbolic-ref", "HEAD", "refs/heads/main"],
    )?;
    run_command(&work, "git", &["fetch", "origin", "main"])?;

    let stale_head =
        run_command_output(&work, "git", &["symbolic-ref", "refs/remotes/origin/HEAD"])?;
    if stale_head.trim() != "refs/remotes/origin/master" {
        return Err(format!(
            "fixture should start with stale origin/HEAD; got {stale_head:?}"
        ));
    }

    let script = format!(
        r#"source "{}"
default_branch=$(_get_default_branch origin) || exit $?
remote_head=$(git symbolic-ref refs/remotes/origin/HEAD) || exit $?
[[ "$default_branch" == "main" ]] || {{
    print -r -- "expected main, got $default_branch"
    exit 1
}}
[[ "$remote_head" == "refs/remotes/origin/main" ]] || {{
    print -r -- "expected refreshed origin/HEAD, got $remote_head"
    exit 1
}}
"#,
        config_root.join("zsh/git-functions.zsh").display()
    );
    run_command(&work, "zsh", &["-c", &script])?;
    Ok(())
}

fn test_reset_executable() -> Result<()> {
    let config_root = std::env::current_dir().map_err(|err| err.to_string())?;
    let script = format!(
        r#"source "{}"
for name in reset_to_origin home_reset_to_origin reset_all_to_origin reset_to_remote_default reset_all_to_remote_default; do
  (( $+functions[$name] == 0 )) || exit 1
done
"#,
        config_root.join("zsh/git-functions.zsh").display()
    );
    run_command(&config_root, "zsh", &["-f", "-c", &script])?;
    let executable = std::env::current_exe().map_err(|err| err.to_string())?;
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let public = temp.path().join("workctl");
    fs::copy(executable, &public).map_err(|e| e.to_string())?;
    let output = run_command_output(
        &config_root,
        public.to_string_lossy().as_ref(),
        &["git", "reset", "--help"],
    )?;
    if !output.contains("Usage: workctl") {
        return Err("workctl is not reachable".into());
    }
    Ok(())
}

fn test_project_alias_zsh_wiring() -> Result<()> {
    let config_root = std::env::current_dir()
        .map_err(|err| format!("cannot determine config root for zsh alias test: {err}"))?;
    let home = tempfile::Builder::new()
        .prefix("tmp_config_zsh_home_")
        .tempdir()
        .map_err(|err| format!("cannot create temp HOME for zsh alias test: {err}"))?;

    for dir in [
        ".oh-my-zsh",
        ".zsh",
        "atlassian/alta",
        "atlassian/alta-1",
        "atlassian/alta-contrib",
        "atlassian/alta-contrib-3x",
        "atlassian/convo-ai",
        "atlassian/convo-ai-test",
        "atlassian/sandboxes",
        "src/alexandersumer.com",
    ] {
        fs::create_dir_all(home.path().join(dir))
            .map_err(|err| format!("cannot create zsh alias fixture dir {dir}: {err}"))?;
    }
    fs::write(home.path().join(".oh-my-zsh/oh-my-zsh.sh"), "")
        .map_err(|err| format!("cannot write zsh alias fixture oh-my-zsh shim: {err}"))?;
    fs::write(home.path().join(".zsh/git-functions.zsh"), "")
        .map_err(|err| format!("cannot write zsh alias fixture git-functions shim: {err}"))?;

    let script = format!(
        r#"expect_alias() {{
  local name="$1"
  local expected="$2"
  local actual
  actual=$(alias "$name") || return $?
  if [[ "$actual" != "$name='$expected'" ]]; then
    printf 'expected alias %s=%q, got %s\n' "$name" "$expected" "$actual" >&2
    return 1
  fi
}}

source "{}"
expect_alias atlassian "cd $HOME/atlassian"
expect_alias blog "cd $HOME/src/alexandersumer.com"
expect_alias atlassian-sandbox "cd $HOME/atlassian/sandboxes"
expect_alias alta "cd $HOME/atlassian/alta"
expect_alias alta-contrib "cd $HOME/atlassian/alta-contrib"
expect_alias convo-ai "cd $HOME/atlassian/convo-ai && sdk use java 21.0.8-amzn"
! alias alta-1 >/dev/null 2>&1
! alias alta-contrib-3x >/dev/null 2>&1
! alias convo-ai-test >/dev/null 2>&1
"#,
        config_root.join("zsh/zshrc").display()
    );
    let output = Command::new("zsh")
        .current_dir(&config_root)
        .env("HOME", home.path())
        .args(["-c", &script])
        .output()
        .map_err(|err| format!("cannot run zsh alias test: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "zsh alias test failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        ));
    }
    Ok(())
}

fn run_zsh_regression(name: &str, home: &Path, script: &str) -> Result<()> {
    let output = Command::new("zsh")
        .env("HOME", home)
        .args(["-c", script])
        .output()
        .map_err(|err| format!("cannot run zsh {name} test: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "zsh {name} test failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        ));
    }
    Ok(())
}

fn test_history_pruner_removes_only_the_failed_command() -> Result<()> {
    let config_root = std::env::current_dir()
        .map_err(|err| format!("cannot determine config root for zsh history test: {err}"))?;
    let home = tempfile::Builder::new()
        .prefix("tmp_config_zsh_history_")
        .tempdir()
        .map_err(|err| format!("cannot create temp HOME for zsh history test: {err}"))?;
    for dir in [".oh-my-zsh", ".zsh"] {
        fs::create_dir_all(home.path().join(dir))
            .map_err(|err| format!("cannot create zsh history fixture dir {dir}: {err}"))?;
    }
    for shim in [".oh-my-zsh/oh-my-zsh.sh", ".zsh/git-functions.zsh"] {
        fs::write(home.path().join(shim), "")
            .map_err(|err| format!("cannot write zsh history fixture {shim}: {err}"))?;
    }

    // One prompt cycle: the command text reaches preexec only when a command
    // ran, and precmd then sees its exit status.
    let script = format!(
        r#"source "{}" 2>/dev/null
fail() {{ print -u2 -- "$1"; print -u2 -- "history:"; cat "$HISTFILE" >&2; exit 1 }}
HISTFILE="$HOME/history"
enter() {{
  [[ -n $1 ]] && __hist_note_command "$1"
  (exit $2); __hist_capture_exit; __hist_remove_notfound
}}
print -r -- ": 1700000000:0;git status" > "$HISTFILE"
print -r -- ": 1700000001:0;make test" >> "$HISTFILE"
print -r -- ": 1700000002:0;nosuchcmd" >> "$HISTFILE"
kept=": 1700000000:0;git status"$'\n'": 1700000001:0;make test"
enter nosuchcmd 127; enter "" 127; enter "" 127
[[ "$(<"$HISTFILE")" == "$kept" ]] || fail "an empty Enter after a typo removed unrelated history"
enter nosuchcmd 127
[[ "$(<"$HISTFILE")" == "$kept" ]] || fail "a deduplicated repeat removed unrelated history"
print -r -- "ls" > "$HISTFILE"; print -r -- "nosuchcmd --flag" >> "$HISTFILE"
enter "nosuchcmd --flag" 127
[[ "$(<"$HISTFILE")" == "ls" ]] || fail "the command that was not found stayed in history"
print -r -- "false" >> "$HISTFILE"; enter false 1
[[ "$(tail -n 1 "$HISTFILE")" == "false" ]] || fail "a command that ran and failed was removed"
"#,
        config_root.join("zsh/zshrc").display()
    );
    run_zsh_regression("history", home.path(), &script)
}

fn test_git_helpers_use_the_remote_base_and_run_a_rejecting_hook_once() -> Result<()> {
    let config_root = std::env::current_dir()
        .map_err(|err| format!("cannot determine config root for zsh git helper test: {err}"))?;
    let home = tempfile::Builder::new()
        .prefix("tmp_config_zsh_git_")
        .tempdir()
        .map_err(|err| format!("cannot create temp HOME for zsh git helper test: {err}"))?;

    let script = format!(
        r#"fail() {{ print -u2 -- "$1"; exit 1 }}
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=Test GIT_AUTHOR_EMAIL=test@example.com
export GIT_COMMITTER_NAME=Test GIT_COMMITTER_EMAIL=test@example.com
unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_INDEX_FILE
source "{}"
root="$HOME"

# The local default branch is stale: origin/main moved after the clone.
git init -q --bare -b main "$root/remote.git"
git init -q -b main "$root/seed" && cd "$root/seed" || fail "cannot create seed"
echo one > base.txt && git add . && git commit -qm one
git remote add origin "$root/remote.git" && git push -q origin main
git clone -q "$root/remote.git" "$root/work"
echo upstream > upstream.txt && git add . && git commit -qm upstream && git push -q origin main
cd "$root/work" && git fetch -q origin && git switch -q -c feature origin/main
echo mine > mine.txt && git add . && git commit -qm first
echo more >> mine.txt && git commit -qam second
soft_reset_origin >/dev/null 2>&1 || fail "soft_reset_origin failed"
[[ "$(git rev-parse HEAD)" == "$(git rev-parse origin/main)" ]] \
  || fail "soft reset used the stale local default branch as the base"
[[ "$(git diff --cached --name-only)" == "mine.txt" ]] \
  || fail "soft reset staged upstream changes as local work"

# A hook that rejects the commit runs once; one that reformats files earns one retry.
git commit -qm squashed
export HOOK_LOG="$root/hook.log"
print -r -- '#!/bin/sh
echo run >> "$HOOK_LOG"; exit 1' > .git/hooks/pre-commit
chmod +x .git/hooks/pre-commit
echo change > rejected.txt
gsc "reject me" >/dev/null 2>&1
[[ "$(wc -l < "$HOOK_LOG" | tr -d ' ')" == 1 ]] || fail "a rejected commit ran its hook again"
print -r -- '#!/bin/sh
echo run >> "$HOOK_LOG"
if [ ! -e formatted ]; then echo formatted > formatted; echo fixed >> rejected.txt; exit 1; fi' > .git/hooks/pre-commit
: > "$HOOK_LOG"
gsc "format me" >/dev/null 2>&1 || fail "gsc did not retry after its hook changed files"
[[ "$(wc -l < "$HOOK_LOG" | tr -d ' ')" == 2 ]] || fail "expected exactly one retry"
[[ -z "$(git status --porcelain)" ]] || fail "the retry left changes uncommitted"
"#,
        config_root.join("zsh/git-functions.zsh").display()
    );
    run_zsh_regression("git helper", home.path(), &script)
}

fn test_pure_prompt_syncs_git_branch_after_cd() -> Result<()> {
    let config_root = std::env::current_dir()
        .map_err(|err| format!("cannot determine config root for zsh prompt test: {err}"))?;
    let home = tempfile::Builder::new()
        .prefix("tmp_config_zsh_prompt_home_")
        .tempdir()
        .map_err(|err| format!("cannot create temp HOME for zsh prompt test: {err}"))?;
    let repo = home.path().join("workspace/example-repo");

    fs::create_dir_all(home.path().join(".oh-my-zsh"))
        .map_err(|err| format!("cannot create zsh prompt fixture oh-my-zsh dir: {err}"))?;
    fs::create_dir_all(home.path().join(".zsh"))
        .map_err(|err| format!("cannot create zsh prompt fixture .zsh dir: {err}"))?;
    fs::create_dir_all(&repo)
        .map_err(|err| format!("cannot create zsh prompt fixture repo: {err}"))?;
    fs::write(home.path().join(".oh-my-zsh/oh-my-zsh.sh"), "")
        .map_err(|err| format!("cannot write zsh prompt fixture oh-my-zsh shim: {err}"))?;
    fs::write(home.path().join(".zsh/git-functions.zsh"), "")
        .map_err(|err| format!("cannot write zsh prompt fixture git-functions shim: {err}"))?;

    run_command(&repo, "git", &["init", "--initial-branch=main"])?;
    run_command(&repo, "git", &["config", "user.email", "test@example.com"])?;
    run_command(&repo, "git", &["config", "user.name", "Test User"])?;
    fs::write(repo.join("file.txt"), "base\n")
        .map_err(|err| format!("cannot write zsh prompt fixture file: {err}"))?;
    run_command(&repo, "git", &["add", "file.txt"])?;
    run_command(&repo, "git", &["commit", "-m", "base"])?;
    run_command(&repo, "git", &["checkout", "-b", "feature/prompt-branch"])?;

    let script = r#"
source "$CONFIG_ROOT/zsh/zshrc"
render_prompt() {
  for hook in $precmd_functions; do
    "$hook" >/dev/null 2>&1 || exit $?
  done
  expanded="${(%)PROMPT}"
  print -r -- "$expanded"
}
cd "$PROMPT_REPO" || exit 1
render_prompt
[[ "$expanded" == *feature/prompt-branch* ]] || {
  print -r -- "expected prompt to include feature/prompt-branch" >&2
  exit 1
}
git checkout main >/dev/null 2>&1 || exit $?
render_prompt
[[ "$expanded" == *main* ]] || {
  print -r -- "expected prompt to include main after checkout" >&2
  exit 1
}
[[ "$expanded" != *feature/prompt-branch* ]] || {
  print -r -- "expected prompt to stop showing feature/prompt-branch after checkout" >&2
  exit 1
}
"#;
    let output = Command::new("zsh")
        .current_dir(&config_root)
        .env("HOME", home.path())
        .env("CONFIG_ROOT", &config_root)
        .env("PROMPT_REPO", &repo)
        .args(["-fic", script])
        .output()
        .map_err(|err| format!("cannot run zsh prompt test: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "zsh prompt test failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.contains("feature/prompt-branch") {
        return Err(format!(
            "zsh prompt test did not render branch in prompt output:\n{stdout}"
        ));
    }

    Ok(())
}

fn assert_ref_exists(cwd: &Path, ref_name: &str) -> Result<()> {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(["show-ref", "--verify", "--quiet", ref_name])
        .output()
        .map_err(|err| format!("cannot run git show-ref for {ref_name}: {err}"))?;
    if !output.status.success() {
        return Err(format!("{ref_name} should exist"));
    }
    Ok(())
}

fn assert_ref_missing(cwd: &Path, ref_name: &str) -> Result<()> {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(["show-ref", "--verify", "--quiet", ref_name])
        .output()
        .map_err(|err| format!("cannot run git show-ref for {ref_name}: {err}"))?;
    if output.status.success() {
        return Err(format!("{ref_name} should have been removed"));
    }
    Ok(())
}

fn run_command(cwd: &Path, program: &str, args: &[&str]) -> Result<()> {
    run_command_output(cwd, program, args).map(|_| ())
}

fn run_command_output(cwd: &Path, program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program)
        .current_dir(cwd)
        .args(args)
        .output()
        .map_err(|err| format!("cannot run {program}: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "command failed in {}: {} {}
stdout:
{}
stderr:
{}",
            cwd.display(),
            program,
            args.join(" "),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn copy_fixture() -> Result<TempDir> {
    let config_root = config_root_from_exe()?;
    let temp_dir = tempfile::Builder::new()
        .prefix("tmp_config_skill_validation_")
        .tempdir()
        .map_err(|err| format!("cannot create temp fixture: {err}"))?;
    copy_tree(&config_root.join("skills"), &temp_dir.path().join("skills"))?;
    copy_tree(&config_root.join("zsh"), &temp_dir.path().join("zsh"))?;
    copy_tree(
        &config_root.join("ghostty"),
        &temp_dir.path().join("ghostty"),
    )?;
    copy_tree(
        &config_root.join("instructions"),
        &temp_dir.path().join("instructions"),
    )?;
    Ok(temp_dir)
}

fn copy_tree(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(target)
        .map_err(|err| format!("{}: cannot create directory: {err}", target.display()))?;
    for entry in walkdir::WalkDir::new(source).follow_links(false) {
        let entry =
            entry.map_err(|err| format!("{}: cannot walk directory: {err}", source.display()))?;
        let path = entry.path();
        let relative = path
            .strip_prefix(source)
            .map_err(|err| format!("{}: cannot compute relative path: {err}", path.display()))?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        let destination = target.join(relative);
        let file_type = entry.file_type();
        if file_type.is_dir() {
            fs::create_dir_all(&destination).map_err(|err| {
                format!("{}: cannot create directory: {err}", destination.display())
            })?;
        } else if file_type.is_symlink() {
            let link_target = fs::read_link(path)
                .map_err(|err| format!("{}: cannot read symlink: {err}", path.display()))?;
            #[cfg(unix)]
            unix_fs::symlink(&link_target, &destination).map_err(|err| {
                format!("{}: cannot create symlink: {err}", destination.display())
            })?;
            #[cfg(not(unix))]
            return Err(format!("{}: symlink fixtures require unix", path.display()));
        } else if file_type.is_file() {
            fs::copy(path, &destination)
                .map_err(|err| format!("{}: cannot copy file: {err}", path.display()))?;
        }
    }
    Ok(())
}

pub(crate) fn assert_clean_fixture_passes() -> Result<()> {
    let fixture = copy_fixture()?;
    let errors = validate_registry(fixture.path());
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "clean fixture validation failed:\n{}",
            errors.join("\n")
        ))
    }
}

fn create_codex_system_skills(home: &Path) -> Result<()> {
    for skill in ["skill-creator", "skill-installer"] {
        let skill_dir = home.join(".codex/skills/.system").join(skill);
        fs::create_dir_all(&skill_dir).map_err(|err| {
            format!(
                "{}: cannot create Codex system skill: {err}",
                skill_dir.display()
            )
        })?;
        fs::write(skill_dir.join("SKILL.md"), format!("{skill} fixture\n"))
            .map_err(|err| format!("cannot write Codex system skill fixture: {err}"))?;
    }
    Ok(())
}

fn assert_symlink_resolves_to(link: &Path, expected: &Path) -> Result<()> {
    if !link.is_symlink() {
        return Err(format!("{}: expected a symlink", link.display()));
    }
    let actual = link
        .canonicalize()
        .map_err(|err| format!("{}: cannot resolve symlink: {err}", link.display()))?;
    let expected = expected.canonicalize().map_err(|err| {
        format!(
            "{}: cannot resolve expected target: {err}",
            expected.display()
        )
    })?;
    if actual != expected {
        return Err(format!(
            "{}: resolves to {}; expected {}",
            link.display(),
            actual.display(),
            expected.display()
        ));
    }
    Ok(())
}

fn assert_mutation_fails(name: &str, mutate: Mutation) -> Result<()> {
    let fixture = copy_fixture()?;
    let expected = mutate(fixture.path())?;
    let errors = validate_registry(fixture.path());
    let output = errors.join("\n");
    if errors.is_empty() {
        return Err(format!("{name}: validator unexpectedly passed\n{output}"));
    }
    if !output.contains(expected) {
        return Err(format!("{name}: expected {expected:?} in output\n{output}"));
    }
    Ok(())
}

fn first_skill_name(config_root: &Path) -> Result<String> {
    for entry in fs::read_dir(config_root.join("skills"))
        .map_err(|err| format!("cannot read fixture skills: {err}"))?
    {
        let entry = entry.map_err(|err| format!("cannot inspect fixture skill: {err}"))?;
        if entry
            .file_type()
            .map_err(|err| format!("cannot inspect fixture skill type: {err}"))?
            .is_dir()
            && !entry.file_name().to_string_lossy().starts_with('.')
            && entry.path().join("SKILL.md").is_file()
        {
            return Ok(entry.file_name().to_string_lossy().to_string());
        }
    }
    Err("fixture is missing skills".to_string())
}

fn mutate_missing_skill_file(config_root: &Path) -> Result<&'static str> {
    for entry in fs::read_dir(config_root.join("skills"))
        .map_err(|err| format!("cannot read fixture skills: {err}"))?
    {
        let entry = entry.map_err(|err| format!("cannot inspect fixture skill: {err}"))?;
        if !entry
            .file_type()
            .map_err(|err| format!("cannot inspect fixture skill type: {err}"))?
            .is_dir()
            || entry.file_name().to_string_lossy().starts_with('.')
        {
            continue;
        }
        let skill_file = entry.path().join("SKILL.md");
        if skill_file.is_file() {
            fs::remove_file(&skill_file).map_err(|err| {
                format!(
                    "{}: cannot remove fixture skill file: {err}",
                    skill_file.display()
                )
            })?;
        }
    }
    Ok("no skills found")
}

fn mutate_missing_required_custom_skill(config_root: &Path) -> Result<&'static str> {
    let skill_dir = config_root.join("skills/auth-preflight");
    fs::remove_dir_all(&skill_dir).map_err(|err| {
        format!(
            "{}: cannot remove required fixture skill directory: {err}",
            skill_dir.display()
        )
    })?;
    Ok("missing required custom skills: auth-preflight")
}

fn mutate_front_matter_name_mismatch(config_root: &Path) -> Result<&'static str> {
    let name = first_skill_name(config_root)?;
    let skill_path = config_root.join("skills").join(&name).join("SKILL.md");
    let text = fs::read_to_string(&skill_path)
        .map_err(|err| format!("{}: cannot read fixture skill: {err}", skill_path.display()))?;
    fs::write(
        &skill_path,
        text.replacen(&format!("name: {name}"), "name: broken-name", 1),
    )
    .map_err(|err| {
        format!(
            "{}: cannot write fixture skill: {err}",
            skill_path.display()
        )
    })?;
    Ok("does not match directory")
}

fn mutate_front_matter_only_skill(config_root: &Path) -> Result<&'static str> {
    let name = first_skill_name(config_root)?;
    let skill_path = config_root.join("skills").join(&name).join("SKILL.md");
    let text = fs::read_to_string(&skill_path)
        .map_err(|err| format!("{}: cannot read fixture skill: {err}", skill_path.display()))?;
    let closing = text
        .lines()
        .enumerate()
        .skip(1)
        .find_map(|(index, line)| (line == "---").then_some(index))
        .ok_or_else(|| {
            format!(
                "{}: fixture skill missing front matter",
                skill_path.display()
            )
        })?;
    let front_matter = text
        .lines()
        .take(closing + 1)
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&skill_path, format!("{front_matter}\n\n")).map_err(|err| {
        format!(
            "{}: cannot write fixture skill: {err}",
            skill_path.display()
        )
    })?;
    Ok("skill body must not be empty")
}

fn mutate_thin_skill_body(config_root: &Path) -> Result<&'static str> {
    let name = first_skill_name(config_root)?;
    let skill_path = config_root.join("skills").join(&name).join("SKILL.md");
    let text = fs::read_to_string(&skill_path)
        .map_err(|err| format!("{}: cannot read fixture skill: {err}", skill_path.display()))?;
    let closing = text
        .lines()
        .enumerate()
        .skip(1)
        .find_map(|(index, line)| (line == "---").then_some(index))
        .ok_or_else(|| {
            format!(
                "{}: fixture skill missing front matter",
                skill_path.display()
            )
        })?;
    let front_matter = text
        .lines()
        .take(closing + 1)
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(
        &skill_path,
        format!("{front_matter}\n\nUse conversation context.\n"),
    )
    .map_err(|err| {
        format!(
            "{}: cannot write fixture skill: {err}",
            skill_path.display()
        )
    })?;
    Ok("skill body must contain at least")
}

fn mutate_placeholder_skill_body(config_root: &Path) -> Result<&'static str> {
    let name = first_skill_name(config_root)?;
    let skill_path = config_root.join("skills").join(&name).join("SKILL.md");
    let text = fs::read_to_string(&skill_path)
        .map_err(|err| format!("{}: cannot read fixture skill: {err}", skill_path.display()))?;
    let closing = text
        .lines()
        .enumerate()
        .skip(1)
        .find_map(|(index, line)| (line == "---").then_some(index))
        .ok_or_else(|| {
            format!(
                "{}: fixture skill missing front matter",
                skill_path.display()
            )
        })?;
    let front_matter = text
        .lines()
        .take(closing + 1)
        .collect::<Vec<_>>()
        .join("\n");
    let body = "TODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\nTODO\n";
    fs::write(&skill_path, format!("{front_matter}\n\n{body}")).map_err(|err| {
        format!(
            "{}: cannot write fixture skill: {err}",
            skill_path.display()
        )
    })?;
    Ok("not a placeholder")
}

fn mutate_verbose_proof_policy_guidance(config_root: &Path) -> Result<&'static str> {
    replace_first_skill_body(
        config_root,
        "## Validation reuse and check scope\n\nBefore running a slow, broad, external, stateful, or CI-equivalent command, check whether this conversation already contains usable proof.\n\nRead the relevant files before editing. Make the smallest correct change that matches existing naming, layering, error handling, tests, and comment density. If the request remains ambiguous after reading context, ask one focused question and stop instead of guessing.\n",
    )?;
    Ok("stale or too narrow")
}

fn mutate_narrow_proof_policy_guidance(config_root: &Path) -> Result<&'static str> {
    replace_first_skill_body(
        config_root,
        "## Proof policy\n\nReuse proof only when it is visible, same-scope, after the last relevant edit, and not invalidated by touched files, config, dependencies, fixtures, generated output, runtime state, or environment. Otherwise run the narrowest check that proves the claim or behavior; broaden only for blast radius or policy. Final reports must separate reused proof, new commands, and checks not run.\n\nRead the relevant files before editing. Make the smallest correct change that matches existing naming, layering, error handling, tests, and comment density. If the request remains ambiguous after reading context, ask one focused question and stop instead of guessing.\n",
    )?;
    Ok("stale or too narrow")
}

fn replace_first_skill_body(config_root: &Path, body: &str) -> Result<()> {
    let name = first_skill_name(config_root)?;
    let skill_path = config_root.join("skills").join(&name).join("SKILL.md");
    let text = fs::read_to_string(&skill_path)
        .map_err(|err| format!("{}: cannot read fixture skill: {err}", skill_path.display()))?;
    let closing = text
        .lines()
        .enumerate()
        .skip(1)
        .find_map(|(index, line)| (line == "---").then_some(index))
        .ok_or_else(|| {
            format!(
                "{}: fixture skill missing front matter",
                skill_path.display()
            )
        })?;
    let front_matter = text
        .lines()
        .take(closing + 1)
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&skill_path, format!("{front_matter}\n\n{body}")).map_err(|err| {
        format!(
            "{}: cannot write fixture skill: {err}",
            skill_path.display()
        )
    })
}
