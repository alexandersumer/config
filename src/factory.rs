//! Local work and side-effect receipts shared by the Codex delivery schedules.

pub(crate) mod watchdog;

use clap::{Args, Subcommand, ValueEnum};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{json, Value};
use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const GUIDE: &str = include_str!("../docs/software-factory.md");

#[derive(Debug, Args)]
pub(crate) struct Options {
    #[arg(long)]
    workspace: PathBuf,
    #[command(subcommand)]
    command: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Read the shared factory worker instructions.
    Guide,
    /// Open a run receipt before inspecting a scheduled queue.
    Begin { lane: Lane },
    /// Record the actual coverage and outcome of a queue scan.
    Finish {
        run: i64,
        outcome: Coverage,
        #[arg(long)]
        scanned: Option<u32>,
        #[arg(long)]
        eligible: Option<u32>,
        #[arg(long)]
        detail: Option<String>,
    },
    /// Inspect coverage, missed schedules, and overdue work.
    Status,
    /// Record or update an observable acceptance criterion.
    Put(Work),
    /// Reconcile conflict repair from a fresh provider observation.
    ObserveConflict(ConflictObservation),
    /// Reconcile required CI repair from checks scoped to the live source head.
    ObserveCi(CiObservation),
    /// Attach a provider-confirmed merge to acceptance and close its merge check.
    SettleMerge(MergeProof),
    /// Read work records in priority and due order.
    List {
        #[arg(long)]
        repo: Option<String>,
        /// Match criteria for one canonical pull request resource.
        #[arg(long)]
        pr: Option<String>,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        owner_prefix: Option<String>,
        #[arg(long)]
        capability: Option<String>,
        #[arg(long)]
        state: Option<State>,
        #[arg(long)]
        due: bool,
        #[arg(long)]
        conflicts: bool,
        /// List PR repairs and their progress.
        #[arg(long)]
        repairs: bool,
        /// List due candidates from enabled sources with an open repository slot.
        #[arg(long)]
        admission_candidates: bool,
        #[arg(long, default_value_t = 50)]
        limit: u32,
        #[arg(long, default_value_t = 0)]
        offset: u32,
    },
    /// Configure which input sources may admit work for one repository.
    Policy {
        repo: String,
        mode: Mode,
        #[arg(long, value_delimiter = ',')]
        sources: Vec<Source>,
    },
    /// Record a candidate and admit it only under the repository's standing policy.
    Admit(Work),
    /// Acquire one renewable claim on a PR, chat, or rollout target.
    Claim {
        resource: String,
        worker: String,
        #[arg(long, default_value_t = 1800, value_parser = clap::value_parser!(u32).range(1..=3600))]
        seconds: u32,
    },
    /// Release a claim with no unresolved action.
    Release { claim: String },
    /// Renew a claim held by this worker.
    Renew {
        claim: String,
        #[arg(long, default_value_t = 1800, value_parser = clap::value_parser!(u32).range(1..=3600))]
        seconds: u32,
    },
    /// Persist the exact intent before making a provider write.
    Prepare {
        claim: String,
        action: Effect,
        #[arg(long)]
        expected: String,
        /// Source commit freshly read immediately before a review, task change, or merge.
        #[arg(long)]
        observed: Option<String>,
        #[arg(long)]
        intent: String,
        #[arg(long)]
        before: Option<String>,
        #[arg(long)]
        after: Option<String>,
        /// Existing work assigned to the destination chat.
        #[arg(long, conflicts_with_all = ["before", "after"])]
        work: Option<String>,
        #[arg(long)]
        approval: Option<String>,
        #[arg(long)]
        deadline: Option<i64>,
    },
    /// Read unresolved write receipts, including expired claims.
    Pending {
        #[arg(long)]
        resource: Option<String>,
    },
    /// Read recent write receipts for one resource, including resolved writes.
    Receipts {
        resource: String,
        #[arg(long)]
        action: Option<Effect>,
        #[arg(long, default_value_t = 15)]
        limit: u32,
    },
    /// Record a fresh provider readback and resolve an intent.
    Resolve {
        receipt: i64,
        result: Resolution,
        #[arg(long)]
        evidence: String,
        /// Provider-confirmed turn created by an applied chat dispatch.
        #[arg(long)]
        destination_turn: Option<String>,
    },
    /// Inspect or install the independent macOS watchdog.
    Watchdog {
        #[command(subcommand)]
        command: watchdog::Action,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Lane {
    Resume,
    Review,
    MergeBitbucket,
    MergeGithub,
    Rollout,
    Cleanup,
    Intake,
    Robustness,
}

const MERGE_CADENCE: i64 = 600;
const LANES: [(Lane, i64); 8] = [
    (Lane::Resume, 1800),
    (Lane::Review, 1800),
    (Lane::MergeBitbucket, MERGE_CADENCE),
    (Lane::MergeGithub, MERGE_CADENCE),
    (Lane::Rollout, 1800),
    (Lane::Cleanup, 2 * 3600),
    (Lane::Intake, 3600),
    (Lane::Robustness, 900),
];

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Coverage {
    Complete,
    Partial,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum State {
    Candidate,
    Ready,
    Active,
    Waiting,
    Blocked,
    Verified,
    Canceled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum Source {
    Explicit,
    Jira,
    Ci,
    Regression,
    OpenSpec,
    Slack,
    Confluence,
}

impl Source {
    fn actionable(self) -> bool {
        matches!(
            self,
            Self::Jira | Self::Ci | Self::Regression | Self::OpenSpec
        )
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Mode {
    Observe,
    Enabled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum Effect {
    Dispatch,
    Push,
    CiRetry,
    Comment,
    Task,
    Review,
    Merge,
    Rollout,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Resolution {
    Applied,
    Absent,
    Unknown,
    Observed,
    Reverting,
    Reverted,
    Superseded,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ConflictState {
    Conflicting,
    Clear,
    Closed,
}

#[derive(Debug, Args)]
struct ConflictObservation {
    resource: String,
    status: ConflictState,
    #[arg(long)]
    source_sha: String,
    #[arg(long)]
    target_sha: String,
    #[arg(long)]
    evidence: String,
}

#[derive(Debug, Args)]
struct CiObservation {
    resource: String,
    status: CiState,
    #[arg(long)]
    source_sha: String,
    /// Previously recorded failed head, required to settle on a different head.
    #[arg(long)]
    previous_head: Option<String>,
    #[arg(long)]
    evidence: String,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum CiState {
    Failed,
    Clear,
    Closed,
}

#[derive(Debug, Args)]
struct MergeProof {
    merge_check: String,
    /// The existing acceptance check for this pull request.
    #[arg(long, required_unless_present = "release_at_merge")]
    acceptance: Option<String>,
    /// This pull request reaches its acceptance boundary at merge.
    #[arg(long, conflicts_with = "acceptance")]
    release_at_merge: bool,
    #[arg(long)]
    source_sha: String,
    #[arg(long)]
    merge_sha: String,
    #[arg(long)]
    evidence: String,
}

#[derive(Debug, Args)]
struct Work {
    key: String,
    #[arg(long)]
    repo: String,
    #[arg(long)]
    source: Source,
    #[arg(long)]
    criterion: String,
    #[arg(long)]
    owner: String,
    #[arg(long)]
    next_action: String,
    #[arg(long)]
    capability: String,
    /// Next check in Unix seconds.
    #[arg(long)]
    due: i64,
    #[arg(long)]
    state: State,
    #[arg(long)]
    evidence: String,
    /// Reference measurement or a concrete reproduction of the baseline.
    #[arg(long)]
    baseline: Option<String>,
    /// Reusable observable, including scope and measurement window.
    #[arg(long)]
    signal: Option<String>,
    /// Expected behavior and evidence that would stop or reverse the change.
    #[arg(long)]
    decision: Option<String>,
    /// User impact or operational decision justified by this work.
    #[arg(long)]
    impact: Option<String>,
    /// Independent ownership, reproduction, or live evidence confirming the source.
    #[arg(long)]
    corroboration: Option<String>,
    /// Evidence of the first substantive repair action already taken.
    #[arg(long)]
    first_action: Option<String>,
    /// Current external dependency and who or what clears it.
    #[arg(long)]
    dependency: Option<String>,
}

fn name(value: impl ValueEnum) -> String {
    value
        .to_possible_value()
        .expect("non-skipped enum")
        .get_name()
        .into()
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn required(value: &str, limit: usize) -> Result<()> {
    if value.trim().is_empty() || value.len() > limit || value.chars().any(char::is_control) {
        return Err("empty, oversized, or invalid record field".into());
    }
    Ok(())
}

fn directory(path: &Path, private: bool) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || private && metadata.mode() & 0o077 != 0
        || metadata.mode() & 0o022 != 0
    {
        return Err(format!("unsafe factory state directory {}", path.display()).into());
    }
    Ok(())
}

fn open(workspace: &Path, timestamp: i64) -> Result<Connection> {
    let artifacts = workspace.canonicalize()?.join(".artifacts");
    directory(&artifacts, false)?;
    let state = artifacts.join("software-factory");
    directory(&state, true)?;
    let db = state.join("state.sqlite3");
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&db)
    {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(&db)?;
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
        || metadata.nlink() != 1
    {
        return Err("factory database must be a private regular file".into());
    }
    let mut conn = Connection::open(db)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
    if conn.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? != 2 {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match tx.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? {
            0 => {
                tx.execute_batch(include_str!("factory/schema.sql"))?;
                tx.execute("INSERT INTO installed VALUES (?1)", [timestamp])?;
            }
            1 => {}
            2 => {
                tx.commit()?;
                return Ok(conn);
            }
            version => return Err(format!("unsupported factory database version {version}").into()),
        }
        tx.execute_batch(include_str!("factory/repair.sql"))?;
        tx.pragma_update(None, "user_version", 2)?;
        tx.commit()?;
    }
    Ok(conn)
}

pub(crate) fn run(options: Options, json_output: bool) -> u8 {
    if matches!(options.command, Action::Guide) {
        if json_output {
            return crate::presentation::json(&json!({"guide":GUIDE}));
        }
        print!("{GUIDE}");
        return 0;
    }
    match execute(options) {
        Ok(value) if json_output => crate::presentation::json(&value),
        Ok(value) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&value).expect("valid JSON")
            );
            0
        }
        Err(error) => {
            let detail = crate::presentation::safe_text(&error.to_string());
            if json_output {
                crate::presentation::json(&json!({"schema_version":1,"error":detail}));
            } else {
                eprintln!("workctl factory: {detail}");
            }
            1
        }
    }
}

fn execute(options: Options) -> Result<Value> {
    let timestamp = now();
    if let Action::Watchdog { command } = options.command {
        return watchdog::run(&options.workspace, command, timestamp);
    }
    let mut conn = open(&options.workspace, timestamp)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // The write lock may take long enough for a claim or deadline to expire.
    let value = apply(&tx, options.command, now())?;
    tx.commit()?;
    Ok(value)
}

fn apply(tx: &Transaction<'_>, command: Action, now: i64) -> Result<Value> {
    match command {
        Action::Begin { lane } => {
            let merge = matches!(lane, Lane::MergeBitbucket | Lane::MergeGithub);
            let lane = name(lane);
            tx.execute(
                "INSERT INTO runs(lane, started) VALUES (?1,?2)",
                params![lane, now],
            )?;
            let mut run = json!({"run":tx.last_insert_rowid(),"lane":lane});
            if merge {
                let policy = GUIDE
                    .split_once("\n## Drive PRs to merge\n\n")
                    .and_then(|(_, section)| section.split_once("\n### "))
                    .map(|(policy, _)| policy.trim())
                    .filter(|policy| !policy.is_empty())
                    .ok_or("the factory guide is missing its merge policy")?;
                run["merge_policy"] = json!(policy);
            }
            Ok(run)
        }
        Action::Finish {
            run,
            outcome,
            scanned,
            eligible,
            detail,
        } => {
            if matches!(outcome, Coverage::Complete) {
                if scanned
                    .zip(eligible)
                    .is_none_or(|(seen, ready)| ready > seen)
                {
                    return Err("a complete scan requires scanned and eligible counts".into());
                }
            } else {
                required(detail.as_deref().unwrap_or(""), 600)?;
            }
            if let Some(detail) = &detail {
                required(detail, 600)?;
            }
            let outcome = name(outcome);
            if tx.execute(
                "UPDATE runs SET ended=?2,outcome=?3,scanned=?4,eligible=?5,detail=?6 WHERE id=?1 AND ended IS NULL",
                params![run, now, outcome, scanned, eligible, detail],
            )? != 1 {
                return Err("run missing or already finished".into());
            }
            // Keep a bounded history and preserve both the last success and active runs.
            tx.execute("DELETE FROM runs WHERE ended IS NOT NULL AND ended < ?1 AND
                 id NOT IN (SELECT max(id) FROM runs WHERE ended IS NOT NULL GROUP BY lane,outcome)",
                [now - 30 * 86400])?;
            tx.execute("UPDATE runs SET ended=started, outcome='failed', detail='Run stopped before reporting coverage'
                WHERE ended IS NULL AND started < ?1", [now - 6 * 3600])?;
            tx.execute(
                "DELETE FROM claims WHERE expires<=?1 AND NOT EXISTS
                 (SELECT 1 FROM receipts WHERE token=claims.token
                  AND result IN ('pending','unknown','observing','reverting'))",
                [now],
            )?;
            Ok(json!({"run":run,"outcome":outcome}))
        }
        Action::Status => status(tx, now),
        Action::Put(work) => put(tx, work, false, now),
        Action::ObserveConflict(observation) => observe_conflict(tx, observation, now),
        Action::ObserveCi(observation) => observe_ci(tx, observation, now),
        Action::SettleMerge(proof) => settle_merge(tx, proof, now),
        Action::Admit(work) => put(tx, work, true, now),
        Action::List {
            repo,
            pr,
            owner,
            owner_prefix,
            capability,
            state,
            due,
            conflicts,
            repairs,
            admission_candidates,
            limit,
            offset,
        } => {
            let pr_scope = pr
                .map(|resource| {
                    pr_resource(&resource).map(|(repo, _)| (format!("{resource}:"), repo))
                })
                .transpose()?;
            let (pr_prefix, pr_repo) = pr_scope.unzip();
            let mut query = tx.prepare(
                "SELECT key,repo,source,criterion,owner,next_action,capability,due,state,evidence,admitted,
                 baseline,signal,decision,impact,corroboration,
                 repair_detected_at,repair_started_at,repair_start_evidence,repair_verified_at,repair_dependency FROM work
                 WHERE (?1 IS NULL OR repo=?1) AND (?2 IS NULL OR state=?2)
                 AND (NOT ?5 OR ?13 OR (due<=?6 AND state IN ('ready','active','waiting','blocked')))
                 AND (NOT ?7 OR key GLOB 'pr:*:conflict')
                 AND (NOT ?14 OR repair_detected_at IS NOT NULL OR key GLOB 'pr:*:conflict')
                 AND (?8 IS NULL OR owner=?8)
                 AND (?9 IS NULL OR capability=?9)
                 AND (?10 IS NULL OR substr(owner,1,length(?10))=?10)
                 AND (?11 IS NULL OR (substr(key,1,length(?11))=?11 AND repo=?12))
                 AND (NOT ?13 OR (
                     state='candidate' AND due<=?6
                     AND EXISTS (SELECT 1 FROM policy p, json_each(p.sources) s
                         WHERE p.repo=work.repo AND p.mode='enabled' AND s.value=work.source)
                     AND NOT EXISTS (SELECT 1 FROM work queued WHERE queued.repo=work.repo
                         AND queued.admitted=1 AND queued.state IN ('ready','active'))
                 ))
                 ORDER BY CASE WHEN ?5 AND state IN ('waiting','blocked') THEN 1 ELSE 0 END,
                          CASE source WHEN 'explicit' THEN 0 ELSE 1 END,due,key
                 LIMIT ?3 OFFSET ?4",
            )?;
            let items = query.query_map(params![repo, state.map(name), limit.clamp(1, 200), offset,due,now,conflicts,owner,capability,owner_prefix,pr_prefix,pr_repo,admission_candidates,repairs], |r| {
                Ok(json!({"key":r.get::<_,String>(0)?,"repo":r.get::<_,String>(1)?,
                    "source":r.get::<_,String>(2)?,"criterion":r.get::<_,String>(3)?,
                    "owner":r.get::<_,String>(4)?,"next_action":r.get::<_,String>(5)?,
                    "capability":r.get::<_,String>(6)?,"due":r.get::<_,i64>(7)?,
                    "state":r.get::<_,String>(8)?,"evidence":r.get::<_,String>(9)?,
                    "admitted":r.get::<_,bool>(10)?,"baseline":r.get::<_,Option<String>>(11)?,
                    "signal":r.get::<_,Option<String>>(12)?,"decision":r.get::<_,Option<String>>(13)?,
                    "impact":r.get::<_,Option<String>>(14)?,"corroboration":r.get::<_,Option<String>>(15)?,
                    "repair_detected_at":r.get::<_,Option<i64>>(16)?,"repair_started_at":r.get::<_,Option<i64>>(17)?,
                    "repair_start_evidence":r.get::<_,Option<String>>(18)?,"repair_verified_at":r.get::<_,Option<i64>>(19)?,
                    "repair_dependency":r.get::<_,Option<String>>(20)?}))
            })?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(json!({"items":items}))
        }
        Action::Policy {
            repo,
            mode,
            sources,
        } => {
            required(&repo, 160)?;
            let valid = sources.iter().all(|s| s.actionable());
            if !valid || matches!(mode, Mode::Enabled) && sources.is_empty() {
                return Err("intake policy needs eligible sources; Slack and Confluence supply context only".into());
            }
            let mode = name(mode);
            let sources = sources.into_iter().map(name).collect::<Vec<_>>();
            tx.execute(
                "INSERT INTO policy VALUES (?1,?2,?3)
                 ON CONFLICT(repo) DO UPDATE SET mode=excluded.mode,sources=excluded.sources",
                params![repo, mode, serde_json::to_string(&sources)?],
            )?;
            Ok(json!({"repo":repo,"mode":mode,"sources":sources}))
        }
        Action::Claim {
            resource,
            worker,
            seconds,
        } => claim(tx, resource, worker, seconds, now),
        Action::Release { claim } => {
            if tx.execute("DELETE FROM claims WHERE token=?1 AND NOT EXISTS
                (SELECT 1 FROM receipts WHERE token=?1 AND result IN ('pending','unknown','observing','reverting'))", [&claim])? != 1 {
                let settled = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM receipts WHERE token=?1)
                     AND NOT EXISTS(SELECT 1 FROM receipts WHERE token=?1
                         AND result IN ('pending','unknown','observing','reverting'))",
                    [&claim],
                    |row| row.get::<_, bool>(0),
                )?;
                if !settled {
                    return Err("claim missing or has an unresolved write".into());
                }
            }
            Ok(json!({"released":true}))
        }
        Action::Renew { claim, seconds } => {
            let expires = now + i64::from(seconds);
            if tx.execute(
                "UPDATE claims SET expires=?3 WHERE token=?1 AND expires>?2",
                params![claim, now, expires],
            )? != 1
            {
                return Err("claim missing or expired".into());
            }
            Ok(json!({"claim":claim,"expires":expires}))
        }
        Action::Prepare {
            claim,
            action,
            expected,
            observed,
            intent,
            before,
            after,
            work,
            approval,
            deadline,
        } => {
            required(&expected, 500)?;
            required(&intent, 1000)?;
            if matches!(
                action,
                Effect::Review | Effect::Task | Effect::Merge | Effect::CiRetry
            ) && observed.as_deref() != Some(&expected)
            {
                return Err("provider head differs from the reviewed head or was not read".into());
            }
            for field in [&before, &after, &approval].into_iter().flatten() {
                required(field, 1000)?;
            }
            let rollout = action == Effect::Rollout;
            let valid_deadline = deadline.is_some_and(|d| d > now);
            if rollout
                && (before.is_none() || after.is_none() || approval.is_none() || !valid_deadline)
            {
                return Err("a rollout action needs prior and target values, approval, and an observation deadline".into());
            }
            let resource = tx
                .query_row(
                    "SELECT resource FROM claims WHERE token=?1 AND expires>?2",
                    params![claim, now],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .ok_or("claim missing or expired")?;
            if action == Effect::Task && !resource.starts_with("pr:bitbucket/") {
                return Err("a native task action needs a Bitbucket PR claim".into());
            }
            if action == Effect::CiRetry {
                pr_resource(&resource)?;
                if !is_git_hash(&expected) {
                    return Err("a CI retry needs the observed PR source commit hash".into());
                }
                let check = before
                    .as_deref()
                    .ok_or("a CI retry needs --before with the required check key")?;
                let attempted: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM receipts WHERE resource=?1 AND action='ci-retry'
                     AND prior=?2 AND result<>'absent'
                     AND (substr(lower(expected),1,length(?3))=lower(?3)
                       OR substr(lower(?3),1,length(expected))=lower(expected)))",
                    params![resource, check, expected],
                    |row| row.get(0),
                )?;
                if attempted {
                    return Err(
                        "this required check already has a retry receipt for the observed head"
                            .into(),
                    );
                }
            }
            if rollout && !resource.starts_with("switcheroo:alta-service/stg-east/") {
                return Err("operational write outside the scheduled ALTA staging scope".into());
            }
            let handoff = if let Some(key) = &work {
                required(key, 240)?;
                let assignment_error =
                    "dispatch work must be open and assigned to the claimed chat";
                if action != Effect::Dispatch || !resource.starts_with("chat:") {
                    return Err(assignment_error.into());
                }
                let (repo, criterion, evidence, repair): (String, String, String, bool) = tx
                    .query_row(
                        "SELECT repo,criterion,evidence,repair_detected_at IS NOT NULL FROM work WHERE key=?1 AND owner=?2
                         AND state IN ('ready','active','waiting','blocked')",
                        params![key, resource],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?
                    .ok_or(assignment_error)?;
                Some(format!(
                    "Use my $drive-to-completion skill to continue the existing task.\n\n\
                     Factory criterion: {key}\nRepository: {repo}\nOutcome to verify: {criterion}\n\
                     Action for this turn: {intent}\nRecorded evidence: {evidence}\n\n\
                     Confirm the action against my latest scope and fresh evidence, then take it in the existing worktree. \
                     Continue independent authorized work and update this criterion with what advanced or the exact gate, owner, and next check.\n\n\
                     For a full local integration environment or local timing benchmark, use the project's existing authorized hosted workflow and keep the original acceptance criteria. \
                     If the check specifically requires this Mac, leave it due and continue independent work unless I explicitly requested the local run.{}",
                    if repair {
                        "\n\nKeep this repair due until you take a substantive action and record its evidence with put --first-action, or record the current external dependency with put --dependency. Record clear only from fresh provider proof."
                    } else {
                        ""
                    }
                ))
            } else {
                None
            };
            tx.execute("INSERT INTO receipts(resource,token,action,expected,intent,prior,target,approval,deadline,prepared,result)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'pending')",
                params![resource,claim,name(action),expected,intent,before,work.or(after),approval,deadline,now])?;
            let mut prepared = json!({"receipt":tx.last_insert_rowid(),"resource":resource});
            if let Some(message) = handoff {
                prepared["message"] = json!(message);
            }
            Ok(prepared)
        }
        Action::Pending { resource } => receipts(tx, resource.as_deref(), None, false, 200),
        Action::Receipts {
            resource,
            action,
            limit,
        } => {
            required(&resource, 300)?;
            receipts(tx, Some(&resource), action, true, limit.clamp(1, 200))
        }
        Action::Resolve {
            receipt,
            result,
            evidence,
            destination_turn,
        } => {
            required(&evidence, 1000)?;
            let result = name(result);
            let (resource, action, previous, expected, prior, target) = tx.query_row(
                "SELECT resource,action,result,expected,prior,target FROM receipts WHERE id=?1",
                [receipt],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                    ))
                },
            )?;
            let chat_dispatch = action == "dispatch" && resource.starts_with("chat:");
            if let Some(turn) = &destination_turn {
                required(turn, 500)?;
                if !chat_dispatch
                    || result != "applied"
                    || turn == &expected
                    || previous == "applied" && prior.as_ref() != Some(turn)
                {
                    return Err("destination turn must confirm the applied chat dispatch".into());
                }
            } else if chat_dispatch
                && target.is_some()
                && previous != "applied"
                && result == "applied"
            {
                return Err("record the destination turn for this work dispatch".into());
            }
            let result = if action == "rollout" && result == "applied" {
                "observing"
            } else {
                &result
            };
            if previous != result {
                let valid = match previous.as_str() {
                    "pending" | "unknown" => matches!(
                        result,
                        "applied" | "absent" | "unknown" | "observing" | "superseded"
                    ),
                    "observing" => matches!(result, "observed" | "reverting" | "superseded"),
                    "reverting" => matches!(result, "reverted" | "superseded"),
                    _ => false,
                };
                if !valid
                    || action != "rollout"
                        && matches!(
                            result,
                            "observing" | "observed" | "reverting" | "reverted" | "superseded"
                        )
                {
                    return Err("receipt cannot transition to the requested outcome".into());
                }
                tx.execute(
                    "UPDATE receipts SET result=?2,resolved=?3,evidence=?4,prior=coalesce(?5,prior) WHERE id=?1",
                    params![receipt, result, now, evidence, destination_turn],
                )?;
                if !matches!(result, "unknown" | "observing" | "reverting") {
                    tx.execute(
                        "DELETE FROM claims WHERE token=(SELECT token FROM receipts WHERE id=?1)",
                        [receipt],
                    )?;
                }
            }
            Ok(json!({"receipt":receipt,"result":result,"changed":previous != result}))
        }
        Action::Guide | Action::Watchdog { .. } => unreachable!("handled outside the transaction"),
    }
}

fn put(tx: &Transaction<'_>, work: Work, admit: bool, now: i64) -> Result<Value> {
    for field in [&work.key, &work.repo, &work.owner, &work.capability] {
        required(field, 240)?;
    }
    for field in [&work.criterion, &work.next_action, &work.evidence] {
        required(field, 1200)?;
    }
    for field in [
        &work.baseline,
        &work.signal,
        &work.decision,
        &work.impact,
        &work.corroboration,
        &work.first_action,
        &work.dependency,
    ]
    .into_iter()
    .flatten()
    {
        required(field, 1200)?;
    }
    if work.due < 0 {
        return Err("due must be Unix seconds".into());
    }
    let source = name(work.source);
    let existing = tx
        .query_row(
            "SELECT repo,source,state,admitted,repair_detected_at IS NOT NULL FROM work WHERE key=?1",
            [&work.key],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, bool>(4)?,
                ))
            },
        )
        .optional()?;
    if (work.first_action.is_some() || work.dependency.is_some())
        && !existing.as_ref().is_some_and(|row| row.4)
    {
        return Err("repair progress requires an observed PR repair".into());
    }
    if work.dependency.is_some() && !matches!(work.state, State::Waiting | State::Blocked) {
        return Err("a dependency requires waiting or blocked repair state".into());
    }
    // A malformed legacy record can still be retired.
    if work.capability == "pr-task" && (work.state != State::Canceled || existing.is_none()) {
        validate_task_key(&work.key, &work.repo)?;
    }
    if let Some((repo, original_source, original_state, _, repair)) = &existing {
        if repo != &work.repo || original_source != &source {
            return Err("criterion key already belongs to another repository or source".into());
        }
        if *repair && matches!(work.state, State::Verified | State::Canceled) {
            return Err("PR repairs must be settled with observe-ci or observe-conflict".into());
        }
        if !admit
            && matches!(original_state.as_str(), "verified" | "canceled")
            && name(work.state) != *original_state
        {
            return Err("completed work needs a new criterion key for new work".into());
        }
    }
    let mut admitted = existing.as_ref().is_some_and(|row| row.3);
    let mut state = name(work.state);
    let mut decision = "recorded";
    if admit {
        if work.source == Source::Explicit || work.state != State::Candidate {
            return Err("admit requires an external candidate".into());
        }
        if let Some((_, _, state, admitted, _)) = &existing {
            if state != "candidate" {
                return Ok(
                    json!({"key":work.key,"state":state,"admitted":admitted,"decision":"existing"}),
                );
            }
        }
        let policy = tx
            .query_row(
                "SELECT sources FROM policy WHERE repo=?1 AND mode='enabled'",
                [&work.repo],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        let allowed = policy
            .map(|s| serde_json::from_str::<Vec<String>>(&s))
            .transpose()?
            .is_some_and(|sources| sources.contains(&source));
        let measurable =
            work.baseline.is_some() && work.signal.is_some() && work.decision.is_some();
        let worth_doing = work.impact.is_some() && work.corroboration.is_some();
        let occupied: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM work WHERE repo=?1 AND admitted=1
             AND state IN ('ready','active'))",
            [&work.repo],
            |r| r.get(0),
        )?;
        decision = if !allowed {
            "observe"
        } else if !measurable {
            "needs-measurement"
        } else if !worth_doing {
            "needs-corroboration"
        } else if occupied {
            "at-capacity"
        } else {
            "admitted"
        };
        if decision == "admitted" {
            admitted = true;
            state = "ready".into();
        }
    } else if work.source != Source::Explicit && !admitted && work.state != State::Candidate {
        let retiring_candidate = work.state == State::Canceled
            && existing.as_ref().is_some_and(|(_, _, state, _, _)| {
                matches!(state.as_str(), "candidate" | "canceled")
            });
        if !retiring_candidate {
            return Err(
                "external work must be admitted under policy before it can be advanced".into(),
            );
        }
    }
    tx.execute("INSERT INTO work(key,repo,source,criterion,owner,next_action,capability,due,state,evidence,admitted,updated,baseline,signal,decision,impact,corroboration,
        repair_started_at,repair_start_evidence,repair_dependency)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)
        ON CONFLICT(key) DO UPDATE SET criterion=excluded.criterion,owner=excluded.owner,
        next_action=excluded.next_action,capability=excluded.capability,due=excluded.due,state=excluded.state,
        evidence=excluded.evidence,admitted=excluded.admitted,updated=excluded.updated,
        baseline=coalesce(excluded.baseline,work.baseline),
        signal=CASE WHEN work.repair_detected_at IS NOT NULL THEN work.signal ELSE coalesce(excluded.signal,work.signal) END,
        decision=coalesce(excluded.decision,work.decision),impact=coalesce(excluded.impact,work.impact),
        corroboration=coalesce(excluded.corroboration,work.corroboration),
        repair_started_at=coalesce(work.repair_started_at,excluded.repair_started_at),
        repair_start_evidence=coalesce(work.repair_start_evidence,excluded.repair_start_evidence),
        repair_dependency=excluded.repair_dependency",
        params![work.key,work.repo,source,work.criterion,work.owner,work.next_action,
            work.capability,work.due,state,work.evidence,admitted,now,work.baseline,work.signal,work.decision,work.impact,work.corroboration,
            work.first_action.as_ref().map(|_| now),work.first_action,work.dependency])?;
    Ok(json!({"key":work.key,"state":state,"admitted":admitted,"decision":decision}))
}

fn pr_resource(resource: &str) -> Result<(String, &'static str)> {
    let parts: Vec<_> = resource.split('/').collect();
    let [provider, owner, repository, id] = parts.as_slice() else {
        return Err("use pr:bitbucket/WORKSPACE/REPO/ID or pr:github/OWNER/REPO/ID".into());
    };
    let lane = match *provider {
        "pr:bitbucket" => "merge-bitbucket",
        "pr:github" => "merge-github",
        _ => return Err("a supported PR provider is required".into()),
    };
    let valid_slug = |slug: &str| {
        !slug.is_empty()
            && slug
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    };
    if !valid_slug(owner)
        || !valid_slug(repository)
        || id.starts_with('0')
        || !id.bytes().all(|byte| byte.is_ascii_digit())
        || !id.parse::<u64>().is_ok_and(|n| n > 0)
    {
        return Err("a repository and canonical positive PR number are required".into());
    }
    required(resource, 230)?;
    Ok((format!("{owner}/{repository}"), lane))
}

fn validate_task_key(key: &str, repository: &str) -> Result<()> {
    const INVALID: &str =
        "use pr:bitbucket/WORKSPACE/REPO/PR_ID:task:TASK_ID for the matching repository";
    let (resource, task) = key.split_once(":task:").ok_or(INVALID)?;
    let (repo, lane) = pr_resource(resource)?;
    let task_id = task.split(':').next().unwrap_or_default();
    if lane != "merge-bitbucket"
        || repo != repository
        || !task_id
            .parse::<u64>()
            .is_ok_and(|id| id > 0 && id.to_string() == task_id)
    {
        return Err(INVALID.into());
    }
    Ok(())
}

fn is_git_hash(sha: &str) -> bool {
    (12..=64).contains(&sha.len()) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn observe_conflict(
    tx: &Transaction<'_>,
    observation: ConflictObservation,
    now: i64,
) -> Result<Value> {
    let revisions = [&observation.source_sha, &observation.target_sha];
    if !revisions.iter().all(|sha| is_git_hash(sha)) {
        return Err("source and target revisions must be Git commit hashes".into());
    }
    let signal = format!(
        "{}/{}",
        revisions[0].to_ascii_lowercase(),
        revisions[1].to_ascii_lowercase()
    );
    let state = match observation.status {
        ConflictState::Conflicting => State::Ready,
        ConflictState::Clear => State::Verified,
        ConflictState::Closed => State::Canceled,
    };
    record_repair(
        tx,
        &observation.resource,
        RepairKind::Conflict,
        state,
        &signal,
        &observation.evidence,
        now,
    )
}

fn observe_ci(tx: &Transaction<'_>, observation: CiObservation, now: i64) -> Result<Value> {
    if !is_git_hash(&observation.source_sha) {
        return Err("source revision must be a Git commit hash".into());
    }
    let state = match observation.status {
        CiState::Failed => State::Ready,
        CiState::Clear => State::Verified,
        CiState::Closed => State::Canceled,
    };
    let head = observation.source_sha.to_ascii_lowercase();
    if state != State::Ready {
        let current: Option<String> = tx
            .query_row(
                "SELECT signal FROM work WHERE key=?1 AND state IN ('ready','active','waiting','blocked')",
                [format!("{}:ci", observation.resource)],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let expected = observation.previous_head.as_deref().unwrap_or(&head);
        if current.is_some_and(|head| !head.eq_ignore_ascii_case(expected)) {
            return Err(
                "CI repair has a different recorded head; reread the repair and provider".into(),
            );
        }
    }
    record_repair(
        tx,
        &observation.resource,
        RepairKind::Ci,
        state,
        &head,
        &observation.evidence,
        now,
    )
}

enum RepairKind {
    Conflict,
    Ci,
}

fn record_repair(
    tx: &Transaction<'_>,
    resource: &str,
    kind: RepairKind,
    state: State,
    signal: &str,
    evidence: &str,
    now: i64,
) -> Result<Value> {
    let (repo, lane) = pr_resource(resource)?;
    required(evidence, 1000)?;
    let (suffix, criterion, next_action, capability, label) = match kind {
        RepairKind::Conflict => (
            "conflict", "Provider confirms the PR branch conflict is clear",
            "Claim the PR, recheck both refs, merge the destination into the source, and verify provider mergeability",
            "Git branch repair and provider readback", "Source/target",
        ),
        RepairKind::Ci => (
            "ci", "Required CI passes on the current PR source head",
            "Identify the failed required check on the live head and take the first authorized repair action",
            "Required CI repair and provider readback", "Source",
        ),
    };
    let key = format!("{resource}:{suffix}");
    let previous = tx
        .query_row(
            "SELECT state,signal,due,repair_detected_at IS NOT NULL AND repair_verified_at IS NULL FROM work WHERE key=?1",
            [&key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            },
        )
        .optional()?;
    let evidence = format!("{label} {signal}. {evidence}");
    if state == State::Ready {
        if let Some((prior_state, Some(prior), due, _)) = &previous {
            if prior == signal && !matches!(prior_state.as_str(), "verified" | "canceled") {
                tx.execute(
                    "UPDATE work SET repair_detected_at=?2 WHERE key=?1 AND repair_detected_at IS NULL",
                    params![key, now],
                )?;
                return Ok(json!({"key":key,"state":prior_state,"due":due}));
            }
        }
        tx.execute(
            "INSERT INTO work(key,repo,source,criterion,owner,next_action,capability,due,state,evidence,admitted,updated,signal,repair_detected_at)
             VALUES (?1,?2,'explicit',?3,?4,?5,?6,?7,'ready',?8,0,?7,?9,?7)
             ON CONFLICT(key) DO UPDATE SET
                owner=CASE WHEN work.state IN ('verified','canceled') THEN excluded.owner ELSE work.owner END,
                next_action=excluded.next_action,capability=excluded.capability,
                due=excluded.due,state=excluded.state,evidence=excluded.evidence,updated=excluded.updated,
                signal=excluded.signal,repair_dependency=NULL,repair_verified_at=NULL,
                repair_detected_at=CASE WHEN work.state IN ('verified','canceled') THEN excluded.repair_detected_at
                    ELSE coalesce(work.repair_detected_at,excluded.repair_detected_at) END,
                repair_started_at=CASE WHEN work.state IN ('verified','canceled') THEN NULL ELSE work.repair_started_at END,
                repair_start_evidence=CASE WHEN work.state IN ('verified','canceled') THEN NULL ELSE work.repair_start_evidence END",
            params![key, repo, criterion, lane, next_action, capability, now, evidence, signal],
        )?;
        return Ok(json!({"key":key,"state":"ready","due":now}));
    }
    let Some((prior_state, _, _, missing_verification)) = previous else {
        return Ok(json!({"key":key,"state":null,"due":null}));
    };
    let restore_verification =
        prior_state == "verified" && state == State::Verified && missing_verification;
    if !restore_verification && matches!(prior_state.as_str(), "verified" | "canceled") {
        return Ok(json!({"key":key,"state":prior_state,"due":null}));
    }
    tx.execute(
        "UPDATE work SET state=?2,evidence=?3,signal=?4,updated=?5,repair_dependency=NULL,
         repair_verified_at=?6 WHERE key=?1",
        params![
            key,
            name(state),
            evidence,
            signal,
            now,
            (state == State::Verified).then_some(now)
        ],
    )?;
    Ok(json!({"key":key,"state":name(state),"due":null}))
}

fn settle_merge(tx: &Transaction<'_>, proof: MergeProof, now: i64) -> Result<Value> {
    let resource = proof
        .merge_check
        .strip_suffix(":merge")
        .ok_or("merge settlement requires the PR's terminal merge criterion")?;
    let (expected_repo, _) = pr_resource(resource)?;
    if let Some(acceptance) = &proof.acceptance {
        let criterion = acceptance
            .strip_prefix(resource)
            .and_then(|value| value.strip_prefix(':'));
        if !criterion.is_some_and(|value| !matches!(value, "" | "merge" | "conflict")) {
            return Err("merge and acceptance criteria must belong to the same pull request and serve separate outcomes".into());
        }
    }
    for revision in [&proof.source_sha, &proof.merge_sha] {
        if !matches!(revision.len(), 12..=64)
            || !revision.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("source and merge revisions must be Git commit hashes".into());
        }
    }
    required(&proof.evidence, 1000)?;
    let prefix = format!(
        "Merged {} from source {}.",
        proof.merge_sha.to_ascii_lowercase(),
        proof.source_sha.to_ascii_lowercase()
    );
    let (repo, merge_state, previous): (String, String, String) = tx
        .query_row(
            "SELECT repo,state,evidence FROM work WHERE key=?1",
            [&proof.merge_check],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or("record the terminal merge check before settling it")?;
    if repo != expected_repo {
        return Err("merge criterion repository does not match its PR key".into());
    }
    if merge_state == "canceled" || merge_state == "verified" && !previous.starts_with(&prefix) {
        return Err("merge check is canceled or already verified with different evidence".into());
    }
    if let Some(acceptance) = &proof.acceptance {
        let prior: String = tx
            .query_row(
                "SELECT evidence FROM work WHERE key=?1 AND repo=?2 AND state<>'canceled'",
                params![acceptance, repo],
                |row| row.get(0),
            )
            .optional()?
            .ok_or("record the acceptance check for this PR before settling the merge")?;
        if !prior.starts_with(&prefix) {
            let evidence = format!("{prefix} {prior}");
            required(&evidence, 1200)?;
            tx.execute(
                "UPDATE work SET evidence=?2,updated=?3,
                 due=CASE WHEN state='waiting' THEN min(due,?3) ELSE due END WHERE key=?1",
                params![acceptance, evidence, now],
            )?;
        }
    }
    if merge_state != "verified" {
        let evidence = format!("{prefix} {}", proof.evidence);
        tx.execute(
            "UPDATE work SET state='verified',evidence=?2,updated=?3 WHERE key=?1",
            params![proof.merge_check, evidence, now],
        )?;
    }
    Ok(json!({
        "merge_check": proof.merge_check,
        "acceptance": proof.acceptance,
        "merge_sha": proof.merge_sha,
        "state": "verified"
    }))
}

fn claim(
    tx: &Transaction<'_>,
    resource: String,
    worker: String,
    seconds: u32,
    now: i64,
) -> Result<Value> {
    required(&resource, 300)?;
    required(&worker, 200)?;
    let pending = tx.query_row("SELECT id FROM receipts WHERE resource=?1 AND result IN ('pending','unknown','observing','reverting')",
        [&resource], |r| r.get::<_, i64>(0)).optional()?;
    if let Some(id) = pending {
        return Err(format!("reconcile receipt {id} before claiming {resource}").into());
    }
    let expires = now + i64::from(seconds);
    let token = tx.query_row("SELECT lower(hex(randomblob(24)))", [], |r| {
        r.get::<_, String>(0)
    })?;
    if tx.execute("INSERT INTO claims VALUES(?1,?2,?3,?4) ON CONFLICT(resource) DO UPDATE
        SET worker=excluded.worker,token=excluded.token,expires=excluded.expires WHERE claims.expires<=?5",
        params![resource,worker,token,expires,now])? != 1 {
        return Err("resource already claimed".into());
    }
    Ok(json!({"resource":resource,"claim":token,"expires":expires}))
}

fn receipts(
    tx: &Transaction<'_>,
    resource: Option<&str>,
    action: Option<Effect>,
    include_resolved: bool,
    limit: u32,
) -> Result<Value> {
    let mut query = tx.prepare("SELECT id,resource,action,expected,intent,prior,target,approval,deadline,prepared,result,evidence
        FROM receipts WHERE (?1 IS NULL OR resource=?1) AND (?2 IS NULL OR action=?2)
        AND (?3 OR result IN ('pending','unknown','observing','reverting'))
        ORDER BY CASE WHEN ?3 THEN -id ELSE id END LIMIT ?4")?;
    let receipts = query
        .query_map(
            params![resource, action.map(name), include_resolved, limit],
            |r| {
                Ok(
                    json!({"id":r.get::<_,i64>(0)?,"resource":r.get::<_,String>(1)?,
            "action":r.get::<_,String>(2)?,"expected":r.get::<_,String>(3)?,
            "intent":r.get::<_,String>(4)?,"prior":r.get::<_,Option<String>>(5)?,
            "target":r.get::<_,Option<String>>(6)?,"approval":r.get::<_,Option<String>>(7)?,
            "deadline":r.get::<_,Option<i64>>(8)?,"prepared":r.get::<_,i64>(9)?,
            "result":r.get::<_,String>(10)?,"evidence":r.get::<_,Option<String>>(11)?}),
                )
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"receipts":receipts}))
}

fn status(tx: &Transaction<'_>, now: i64) -> Result<Value> {
    let installed = tx.query_row("SELECT at FROM installed", [], |r| r.get::<_, i64>(0))?;
    let mut lanes = Vec::with_capacity(LANES.len());
    let mut alerts = Vec::new();
    for (lane, cadence) in LANES {
        let optional = matches!(lane, Lane::Intake | Lane::Robustness);
        let lane = name(lane);
        let (started, ended, latest, detail, scanned, eligible) = tx
            .query_row(
                "SELECT started,ended,outcome,detail,scanned,eligible FROM runs WHERE lane=?1
             ORDER BY ended IS NOT NULL DESC,id DESC LIMIT 1",
                [&lane],
                |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<u32>>(4)?,
                        r.get::<_, Option<u32>>(5)?,
                    ))
                },
            )
            .optional()?
            .unwrap_or_default();
        let (first_started, last_complete, last_finished): (Option<i64>, Option<i64>, Option<i64>) =
            tx.query_row(
                "SELECT min(started), max(CASE WHEN outcome='complete' THEN ended END), max(ended)
             FROM runs WHERE lane=?1",
                [&lane],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        let first_expected = if optional {
            let Some(first_started) = first_started else {
                continue;
            };
            first_started
        } else {
            installed
        };
        let state = if now - last_finished.unwrap_or(first_expected) >= 2 * cadence {
            "overdue"
        } else {
            match latest.as_deref() {
                Some("complete") => "healthy",
                Some(_) => "degraded",
                None if started.is_some() => "running",
                None => "starting",
            }
        };
        if state == "overdue" || state == "degraded" {
            alerts.push(format!("{lane}: {state}"));
        }
        lanes.push(json!({"lane":lane,"state":state,"cadence_seconds":cadence,
            "started":started,"ended":ended,"coverage":latest,
            "last_complete":last_complete,"last_finished":last_finished,
            "scanned":scanned,"eligible":eligible,"detail":detail}));
    }
    let mut overdue = tx.prepare(
        "SELECT key,owner,next_action,due,repair_detected_at,repair_started_at FROM work
         WHERE (state IN ('ready','active') AND due<=?1)
            OR (state IN ('ready','active','waiting','blocked')
                AND repair_dependency IS NULL
                AND (repair_detected_at IS NOT NULL OR key GLOB 'pr:*:conflict')
                AND (due<=?1 OR (repair_started_at IS NULL AND repair_detected_at<=?2)))
         ORDER BY due,key LIMIT 50",
    )?;
    let items = overdue.query_map([now, now - MERGE_CADENCE], |r| Ok(json!({"key":r.get::<_,String>(0)?,
        "owner":r.get::<_,String>(1)?,"next_action":r.get::<_,String>(2)?,"due":r.get::<_,i64>(3)?,
        "repair_detected_at":r.get::<_,Option<i64>>(4)?,"repair_started_at":r.get::<_,Option<i64>>(5)?})))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !items.is_empty() {
        alerts.push("Eligible factory work is overdue".into());
    }
    let mut unsettled = tx.prepare("SELECT id,resource,deadline FROM receipts WHERE result IN ('pending','unknown','observing','reverting')
         AND (deadline<=?1 OR (result<>'observing' AND prepared<=?2)) ORDER BY id LIMIT 50")?;
    let receipts = unsettled.query_map(params![now, now - 3600], |r| Ok(json!({
        "id":r.get::<_,i64>(0)?,"resource":r.get::<_,String>(1)?,"deadline":r.get::<_,Option<i64>>(2)?
    })))?.collect::<rusqlite::Result<Vec<_>>>()?;
    if !receipts.is_empty() {
        alerts.push("Factory writes need readback".into());
    }
    Ok(
        json!({"schema_version":1,"lanes":lanes,"overdue":items,"unsettled":receipts,"alerts":alerts}),
    )
}
