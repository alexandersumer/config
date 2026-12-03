//! The public command hierarchy. Config installation remains an internal tool.
use clap::{CommandFactory, Parser, Subcommand};
use std::ffi::OsString;
use std::io::Write;

#[derive(Parser, Debug)]
#[command(
    name = "workctl",
    version,
    about = "Work credentials, Git and Docker maintenance, and Bitbucket Cloud pull requests",
    propagate_version = true,
    args_override_self = true,
    after_help = "Examples:\n  workctl git reset /path/to/work /path/to/oss\n  workctl git worktree clean /path/to/work\n  workctl docker image clean --max-used-space 80GB\n  workctl auth preflight\n  workctl pull-request approve --author-team TEAM_ID --dry-run workspace/repository\n  workctl doctor\n  workctl completions zsh\n\nExit codes: 0 success, 1 failed or blocked, 2 invalid usage, 130 interrupted."
)]
struct Cli {
    /// Emit a single schema-versioned JSON result on stdout
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Operation,
}
#[derive(Subcommand, Debug)]
enum Operation {
    /// Inspect credential requirements, verify access, or wrap a command
    Auth {
        #[command(subcommand)]
        command: Auth,
    },
    /// Maintain Git checkouts and linked worktrees
    #[command(after_help = "Examples:\n  workctl git reset .\n  workctl git worktree clean .")]
    Git {
        #[command(subcommand)]
        command: Git,
    },
    /// Hold local Docker images to a size budget
    #[command(after_help = "Example:\n  workctl docker image clean --max-used-space 80GB")]
    Docker {
        #[command(subcommand)]
        command: Docker,
    },
    /// Read evidence and review Bitbucket Cloud pull requests
    #[command(alias = "pr")]
    PullRequest {
        #[command(subcommand)]
        command: PullRequest,
    },
    /// Track delivery work, scheduled coverage, and recoverable writes
    Factory(crate::factory::Options),
    /// Inspect runtime prerequisites and supported capabilities without repairs
    #[command(
        after_help = "Examples:\n  workctl doctor\n  workctl doctor --profile code --managed --json"
    )]
    Doctor(DoctorArgs),
    /// List private operation runs, or inspect a specific run
    #[command(
        after_long_help = "Lists durable reset and cleanup runs; RUN_ID inspects a single record.\n--unsuccessful filters runs when listing and targets when inspecting.\nPending and uncertain targets remain visible. Reading history never retries work.\nExamples:\n  workctl history --json\n  workctl history RUN_ID --unsuccessful --json"
    )]
    History {
        run_id: Option<String>,
        /// Show only unsuccessful targets (including pending or uncertain work)
        #[arg(long)]
        unsuccessful: bool,
    },
    /// Generate shell completion from the command hierarchy
    #[command(after_help = "Example:\n  workctl completions zsh > _workctl")]
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
}
#[derive(Subcommand, Debug)]
enum Auth {
    /// Verify required credentials and renew them as needed
    #[command(
        after_long_help = "Profiles: work = code + logs + services + micros; code = Bitbucket + TWG OAuth + TWG Bitbucket; logs = Splunk.\nservices = risk + checks + config + metrics.\nrisk = Risk Mitigation (MFA); checks = Pollinator (MFA); config = MLP Config; metrics = Phobos.\nmicros = production Micros MFA cache + user login (included in work).\nruntime = Kerberos TGT; bitbucket, twg, and twg-bitbucket select one credential.\nUse --include-profile runtime to add Kerberos to another profile.\nAll built-in SLAuth targets use prod; custom descriptors use --config.\nDefault: reuse valid credentials and renew missing or short-lived credentials.\n--force renews supported targets; manually managed TWG Bitbucket tokens are checked, never rotated.\nProvider CLIs own all credentials. --check makes no explicit refresh/login.\n--non-interactive allows silent OAuth refresh but never browser/MFA issuance.\nExpiry is reported when available; no command can guarantee future access.\nExamples:\n  workctl auth preflight\n  workctl auth preflight --profile code --json\n  workctl auth preflight --profile risk --check\n  workctl auth preflight --config auth.json --profile staging"
    )]
    Preflight(crate::auth::Options),
    /// Resolve required credential descriptors without invoking any provider
    #[command(
        after_long_help = "Resolves profiles and required executables without provider calls or credential checks.\nUse auth preflight --check for current credential readiness.\nExamples:\n  workctl auth inspect --profile code --json\n  workctl auth inspect --profile code --include-profile runtime --json"
    )]
    Inspect(crate::auth::Options),
    /// Preflight automatically, then execute argv directly with the child's exit status
    #[command(
        after_long_help = "Preflight failure prevents command execution. No shell interpolation occurs.\nChild stdin, stdout, TTY, environment, signals and exit status are preserved.\nPreflight reports go to stderr. --json is unsupported here.\nExamples:\n  workctl auth exec --profile code -- bb pr list\n  workctl auth exec --profile work -- codex exec 'continue acceptance'"
    )]
    Exec {
        #[command(flatten)]
        options: crate::auth::Options,
        #[arg(required = true, num_args = 1.., last = true)]
        command: Vec<OsString>,
    },
}
#[derive(Subcommand, Debug)]
enum Docker {
    /// Inspect and remove unused local images
    #[command(after_help = "Example:\n  workctl docker image clean --max-used-space 80GB")]
    Image {
        #[command(subcommand)]
        command: Image,
    },
}
#[derive(Subcommand, Debug)]
enum Image {
    /// Preview removal; --apply executes the plan without another question
    #[command(
        after_long_help = "Docker never removes unused images itself. When the image store exceeds\n--max-used-space, this selects images no container uses, oldest arrival first,\nuntil their unique sizes cover the excess. Arrival is when Docker last pulled,\nbuilt, or tagged the image here, never its build date; unknown arrivals are kept.\n--older-than keeps images that arrived at or after one invocation cutoff.\nPreview never removes images. --apply removes without force, so Docker refuses\nany image a container uses, running or stopped; those skips are successful.\nSizes are Docker's rounded estimates, so applied runs measure again after each\nbatch. Removed images are not recoverable here; pull or rebuild them.\nExit codes: 0 success (including images in use), 1 failed or Docker unavailable, 2 invalid usage, 130 interrupted.\n\nExamples:\n  workctl docker image clean --max-used-space 80GB\n  workctl docker image clean --max-used-space 80GB --older-than 2h --apply"
    )]
    Clean(crate::docker::CleanArgs),
}
#[derive(Subcommand, Debug)]
enum PullRequest {
    /// Read Bitbucket identity and PR evidence using native OAuth
    Read(crate::pull_requests::read::Options),
    /// Approve open pull requests assigned to you in the supplied repositories
    Approve(crate::pull_requests::Options),
    /// Print a review request for all your open Bitbucket PRs or the specific PRs you supply
    PrintReviewRequest(crate::pull_requests::print_review_request::Options),
}
#[derive(Subcommand, Debug)]
enum Git {
    /// Reset primary checkouts to a verified, fetched remote branch
    #[command(
        args_override_self = true,
        after_long_help = "Discovery skips linked worktrees; explicit linked worktrees are refused.\nDirty or colliding files cause refusal. Other branches and noncolliding local files\nare preserved. Replaced target tips are backed up. There is no batch rollback.\nExit codes: 0 success, 1 failed or blocked, 2 invalid usage, 130 interrupted.\n\nExamples:\n  workctl git reset .\n  workctl git reset --list /path/to/work\n  workctl git reset --jobs 4 /path/to/work /path/to/oss\n  workctl git reset --remote upstream --branch release /path/to/repository"
    )]
    Reset(crate::git_domain::ResetArgs),
    /// Inspect and remove verified linked worktrees
    #[command(after_help = "Example:\n  workctl git worktree clean .")]
    Worktree {
        #[command(subcommand)]
        command: Worktree,
    },
}
#[derive(Subcommand, Debug)]
enum Worktree {
    /// Preview removal; --apply executes the plan without another question
    #[command(
        args_override_self = true,
        after_long_help = "Main checkouts are protected. Container scopes select linked worktrees beneath\nthem; a checkout selects its registered linked worktrees. Explicit linked paths\nselect only that worktree. Preview never removes files or writes recovery refs.\n--apply removes idle worktrees and ignored files after saving committed HEAD\nin a durable local recovery ref. No remote connection or push is required.\nTracked changes, untracked files, and masked paths stay protected; these expected\nskips are successful. --strict instead requires fresh remote publication and\nexplicit ignored-file approval; --preserve-commits PATH enables local recovery\nat an exact worktree in strict mode. Recovery preserves commits, not discarded uncommitted files.\n--older-than uses directory creation time, never modification or commit time;\nunknown ages are excluded. --discard-all-local authorizes all local-file loss only\nwithin the resolved selection. Exclusions also protect containing worktrees.\n--discard-operations separately authorizes abandoned merge/rebase state.\n--remove-orphans requires --discard-all-local and verified missing registration;\norphan committed-history recovery is unavailable. Missing directories, locks, populated\nsubmodules, private module object stores, nested repositories, and uncertain ownership\nremain blockers. --reconcile RUN_ID rechecks unsuccessful targets; removing remaining\nwork requires a fresh --apply and discard decisions.\nEmpty uninitialized gitlink paths are supported. Run while repositories are otherwise idle.\nExit codes: 0 success (including protected local work), 1 failed or blocked, 2 invalid usage, 130 interrupted.\n\nExamples:\n  workctl git worktree clean /path/to/work /path/to/oss\n  workctl git worktree clean --apply /path/to/work\n  workctl git worktree clean --older-than 7d --discard-all-local /path/to/work\n  workctl git worktree clean --older-than 7d --discard-all-local --apply /path/to/work\n  workctl git worktree clean --scope work --exclude /path/to/work/keep\n  workctl git worktree clean --strict /path/to/work\n  workctl git worktree clean --apply --discard-local /path/to/work/feature /path/to/work"
    )]
    Clean(crate::git_domain::cleanup::Args),
    /// Inspect shared worktree selection without mutation
    #[command(
        after_long_help = "Uses the same roots, exclusions, and creation-age selection as cleanup.\nPrimary checkouts remain protected. Missing paths and incomplete scans are reported;\n--storage opts into bounded allocation estimates, never exact APFS reclamation.\nExamples:\n  workctl git worktree inventory /path/to/work --json\n  workctl git worktree inventory --scope work --storage --json"
    )]
    Inventory(crate::git_domain::cleanup::InventoryArgs),
}

pub(crate) fn completions(shell: clap_complete::Shell) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut command = Cli::command();
    clap_complete::generate(shell, &mut command, "workctl", &mut bytes);
    if shell == clap_complete::Shell::Fish {
        // The upstream fish generator omits options below two subcommand levels.
        // Generate those leaves separately, retaining their full command condition.
        fn deep_leaves(command: &clap::Command, path: &mut Vec<String>, bytes: &mut Vec<u8>) {
            if path.len() > 2 && !command.has_subcommands() {
                let mut leaf = command.clone();
                let mut generated = Vec::new();
                clap_complete::generate(
                    clap_complete::Shell::Fish,
                    &mut leaf,
                    "workctl",
                    &mut generated,
                );
                let mut condition = format!("__fish_workctl_using_subcommand {}", path[0]);
                for part in &path[1..] {
                    condition.push_str(&format!("; and __fish_seen_subcommand_from {part}"));
                }
                for line in String::from_utf8_lossy(&generated).lines() {
                    if let Some(options) = line.strip_prefix("complete -c workctl") {
                        writeln!(bytes, "complete -c workctl -n \"{condition}\"{options}").unwrap();
                    }
                }
            }
            for child in command.get_subcommands() {
                path.push(child.get_name().to_owned());
                deep_leaves(child, path, bytes);
                path.pop();
            }
        }
        deep_leaves(&command, &mut Vec::new(), &mut bytes);
    }
    bytes
}
pub(crate) fn run(args: Vec<OsString>) -> u8 {
    let cli = match Cli::try_parse_from(std::iter::once(OsString::from("workctl")).chain(args)) {
        Ok(cli) => cli,
        Err(error) => {
            let rendered = crate::presentation::safe_text(&error.render().to_string());
            let result = if error.use_stderr() {
                std::io::stderr().write_all(rendered.as_bytes())
            } else {
                std::io::stdout().write_all(rendered.as_bytes())
            };
            return if result.is_ok() {
                error.exit_code() as u8
            } else {
                1
            };
        }
    };
    match cli.command {
        Operation::Auth {
            command: Auth::Inspect(options),
        } => crate::auth::inspect(options, cli.json),
        Operation::Auth {
            command: Auth::Preflight(options),
        } => crate::auth::run(options, cli.json, None),
        Operation::Auth {
            command: Auth::Exec { options, command },
        } => crate::auth::run(options, cli.json, Some(command)),
        Operation::Docker {
            command: Docker::Image {
                command: Image::Clean(args),
            },
        } => crate::docker::run(args, cli.json),
        Operation::PullRequest {
            command: PullRequest::Read(options),
        } => crate::pull_requests::read::run(options),
        Operation::PullRequest {
            command: PullRequest::Approve(options),
        } => crate::pull_requests::run(options, cli.json),
        Operation::PullRequest {
            command: PullRequest::PrintReviewRequest(options),
        } => crate::pull_requests::print_review_request::run(options, cli.json),
        Operation::Factory(options) => crate::factory::run(options, cli.json),
        Operation::Git {
            command: Git::Reset(args),
        } => crate::git_domain::run(args, cli.json),
        Operation::Git {
            command: Git::Worktree {
                command: Worktree::Clean(args),
            },
        } => crate::git_domain::cleanup::run(args, cli.json),
        Operation::Git {
            command:
                Git::Worktree {
                    command: Worktree::Inventory(args),
                },
        } => crate::git_domain::cleanup::inventory_run(args, cli.json),
        Operation::History {
            run_id,
            unsuccessful,
        } => crate::history::command(run_id, unsuccessful, cli.json),
        Operation::Doctor(args) => doctor(args, cli.json),
        Operation::Completions { shell } => {
            let bytes = completions(shell);
            if cli.json {
                crate::presentation::json(
                    &serde_json::json!({"schema_version":1,"operation":"completions","shell":shell.to_string(),"script":String::from_utf8_lossy(&bytes),"status":"completed"}),
                )
            } else {
                u8::from(std::io::stdout().write_all(&bytes).is_err())
            }
        }
    }
}
#[derive(Debug, clap::Args)]
struct DoctorArgs {
    /// Inspect executable prerequisites for this auth profile without invoking providers
    #[arg(long)]
    profile: Option<String>,
    #[arg(long)]
    config: Option<std::path::PathBuf>,
    /// Check managed binaries and completions against this executable
    #[arg(long)]
    managed: bool,
    /// Installation home (implies --managed)
    #[arg(long)]
    home: Option<std::path::PathBuf>,
}
fn doctor(args: DoctorArgs, json: bool) -> u8 {
    let _signals = match crate::runtime::Signals::install() {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(
                std::io::stderr(),
                "workctl: {}",
                crate::presentation::safe_text(&e.to_string())
            );
            if json {
                let _ = crate::presentation::json(
                    &serde_json::json!({"schema_version":1,"operation":"doctor","status":"failed","error":e.to_string()}),
                );
            }
            return 1;
        }
    };
    let cwd = match std::env::current_dir() {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(
                std::io::stderr(),
                "workctl: {}",
                crate::presentation::safe_text(&e.to_string())
            );
            if json {
                let _ = crate::presentation::json(
                    &serde_json::json!({"schema_version":1,"operation":"doctor","status":"failed","error":e.to_string()}),
                );
            }
            return 1;
        }
    };
    let mut git = std::process::Command::new("git");
    git.arg("--version")
        .current_dir(cwd)
        .stdin(std::process::Stdio::null());
    let version = crate::runtime::capture(git, std::time::Duration::from_secs(15), true);
    let temp = tempfile::tempdir();
    let supported = version.as_ref().is_ok_and(|(code, bytes, _)| {
        *code == 0
            && String::from_utf8_lossy(bytes)
                .split_whitespace()
                .nth(2)
                .is_some_and(|v| {
                    let n: Vec<_> = v.split('.').filter_map(|s| s.parse::<u32>().ok()).collect();
                    n.len() >= 2 && (n[0] > 2 || n[0] == 2 && n[1] >= 36)
                })
    });
    let executable = std::env::current_exe().ok();
    let locking = tempfile::tempfile().is_ok_and(|file| {
        use std::os::fd::AsRawFd;
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
    });
    // Successful spawn proves the OS accepted setpgid, not just that we compiled on Unix.
    let mut probe = std::process::Command::new("/bin/sh");
    probe.args(["-c", "exit 0"]);
    let groups = crate::runtime::capture(probe, std::time::Duration::from_secs(5), true)
        .is_ok_and(|(code, _, _)| code == 0);
    let requirements = (|| -> Result<serde_json::Value, String> {
        let Some(profile) = &args.profile else {
            if args.config.is_some() {
                return Err("--config requires --profile".into());
            }
            return Ok(serde_json::Value::Null);
        };
        let options = crate::auth::Options {
            profile: profile.clone(),
            include_profiles: vec![],
            config: args.config.clone(),
            check: true,
            reuse_valid: false,
            force: false,
            non_interactive: true,
            min_valid_for: 300,
            timeout: 30,
            coordination_timeout: None,
            login_timeout: 180,
        };
        let mut requirements = crate::auth::requirements(&options)?;
        let clients=requirements["required_executables"].as_array().ok_or("invalid prerequisites")?.iter().filter_map(|v|v.as_str()).map(|name| {
            use std::os::unix::fs::PermissionsExt;
            let resolved=std::env::var_os("PATH").and_then(|path|std::env::split_paths(&path).map(|p|p.join(name)).find(|p|std::fs::metadata(p).is_ok_and(|m|m.is_file()&&m.permissions().mode()&0o111!=0)));
            serde_json::json!({"client":name,"available":resolved.is_some(),"executable":resolved.map(|p|p.to_string_lossy().into_owned()),"credentials_checked":false})
        }).collect::<Vec<_>>();
        requirements["clients"] = serde_json::json!(clients);
        Ok(requirements)
    })();
    let installation = if args.managed || args.home.is_some() {
        args.home
            .clone()
            .or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
            .ok_or_else(|| "HOME unavailable; use --home".to_owned())
            .and_then(|home| crate::install::workctl_diagnostics(&home))
    } else {
        Ok(vec![])
    };
    let prerequisites_ok = requirements.as_ref().is_ok_and(|v| {
        v.is_null()
            || v["clients"]
                .as_array()
                .is_some_and(|clients| clients.iter().all(|c| c["available"] == true))
    });
    let install_ok = installation.as_ref().is_ok_and(Vec::is_empty);
    let ok = supported
        && temp.is_ok()
        && executable.is_some()
        && locking
        && groups
        && prerequisites_ok
        && install_ok;
    let mut checks = serde_json::json!({"executable":executable.as_ref().map(|p|p.to_string_lossy()),"git":version.as_ref().ok().map(|(_,o,_)|String::from_utf8_lossy(o).trim().to_owned()),"git_supported":supported,"temporary_directory":temp.is_ok(),"process_groups":groups,"repository_locks":locking});
    checks["build"] = serde_json::json!({"package_version":env!("CARGO_PKG_VERSION"),"base_commit":env!("WORKCTL_BUILD_REVISION"),"note":"Build base commit only; source edits and later checkout changes are not verified by this value.","executable_modified_unix_seconds":executable.as_ref().and_then(|p|std::fs::metadata(p).ok()).and_then(|m|m.modified().ok()).and_then(|t|t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d|d.as_secs()),"source_commit_verified":false});
    checks["auth_requirements"] = match requirements {
        Ok(v) => v,
        Err(e) => serde_json::json!({"error":e}),
    };
    checks["managed_installation"] = match installation {
        Ok(errors) => {
            serde_json::json!({"checked":args.managed||args.home.is_some(),"errors":errors})
        }
        Err(e) => serde_json::json!({"checked":true,"error":e}),
    };
    if !json {
        let _=writeln!(std::io::stdout(),"Readiness details: {}",crate::presentation::safe_text(&serde_json::json!({"build":checks["build"],"auth_requirements":checks["auth_requirements"],"managed_installation":checks["managed_installation"]}).to_string()));
    }
    let code = if crate::runtime::cancelled() {
        130
    } else {
        u8::from(!ok)
    };
    let outcome = if code == 130 {
        "Interrupted"
    } else if code == 0 {
        "Completed"
    } else {
        "Failed"
    };
    if json { let write = crate::presentation::json(&serde_json::json!({"schema_version":1,"operation":"doctor","status":if code==130 {"interrupted"} else if code==0 {"completed"} else {"failed"},"checks":checks})); if write != 0 { return write; } }
    else if writeln!(std::io::stdout(), "Workstation doctor\n\nScope          Runtime capabilities\nExecutable     {}\nGit            {} (requires 2.36+)\nTemporary dir  {}\nProcess groups {}\nRepo locks     {}\n\n{}",
        executable.map(|p|crate::presentation::safe_text(&p.to_string_lossy())).unwrap_or("unavailable".into()),
        crate::presentation::safe_text(checks["git"].as_str().unwrap_or("unavailable")), if temp.is_ok() {"available"} else {"unavailable"}, if groups {"available"} else {"unavailable"}, if locking {"available"} else {"unavailable"}, crate::presentation::status(outcome,code!=0,false)).is_err() { return 1; }
    code
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hierarchy_is_consistent() {
        Cli::command().debug_assert();
    }
}
