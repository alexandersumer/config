//! Conservative linked-worktree policy. Preview never removes files or registrations.
use super::{discover, display, git, git::diagnostic, lock};
use crate::presentation::shell_arg;
use crate::{presentation, runtime};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{Read, Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStringExt, fs::MetadataExt, process::CommandExt};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex, RwLock,
};
use std::time::{Duration, Instant};

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Checkout, linked worktree, or container directories (default: current directory)
    #[arg(value_name="PATH", value_hint=clap::ValueHint::DirPath)]
    paths: Vec<PathBuf>,
    #[command(flatten)]
    scope: crate::workspace::ScopeArgs,
    /// Select creation timestamps strictly before one invocation cutoff (for example 7d)
    #[arg(long, value_parser=crate::workspace::duration)]
    older_than: Option<Duration>,
    /// Authorize tracked, untracked and ignored file loss only within the resolved selection
    #[arg(long)]
    discard_all_local: bool,
    /// Discard abandoned merge/rebase state after preserving operation commits; never bypass locks
    #[arg(long)]
    discard_operations: bool,
    /// Explicitly remove verified directories whose worktree registration is missing
    #[arg(long)]
    remove_orphans: bool,
    /// Reconcile unsuccessful targets from a cleanup run; preview unless --apply is explicitly repeated
    #[arg(long, conflicts_with_all=["paths","scope"])]
    reconcile: Option<String>,
    /// Measure allocated storage; estimates do not guarantee APFS reclamation
    #[arg(long)]
    storage: bool,
    #[arg(skip)]
    inventory: bool,
    /// Remove idle worktrees and ignored files; save HEAD locally and protect tracked/untracked changes
    #[arg(long)]
    apply: bool,
    /// Authorize loss of tracked changes, untracked files, and ignored files at this exact worktree; repeat per path
    #[arg(long, value_name="PATH", value_hint=clap::ValueHint::DirPath)]
    discard_local: Vec<PathBuf>,
    /// Authorize loss of ignored files only at this exact worktree; tracked and untracked data remain protected
    #[arg(long, value_name="PATH", value_hint=clap::ValueHint::DirPath)]
    discard_ignored: Vec<PathBuf>,
    /// Require remote publication and exact ignored-file approval instead of pragmatic cleanup
    #[arg(long)]
    strict: bool,
    /// Preserve committed history in a local recovery ref at this exact worktree (also available in strict mode)
    #[arg(long, value_name="PATH", value_hint=clap::ValueHint::DirPath)]
    preserve_commits: Vec<PathBuf>,
    /// Remote whose current heads and tags must contain every commit being removed in strict mode
    #[arg(long, default_value="origin", value_parser=super::git_name)]
    remote: String,
    /// Deadline for inspecting, removing, and verifying each worktree (1-86400 seconds)
    #[arg(long, default_value_t=300, value_parser=clap::value_parser!(u32).range(1..=86_400), value_name="SECONDS")]
    timeout: u32,
    /// Concurrent worktrees (1-32); repositories remain exclusively locked
    #[arg(long, default_value_t=4, value_parser=clap::value_parser!(u32).range(1..=32), value_name="N")]
    jobs: u32,
    /// Show successful Git diagnostic output on stderr
    #[arg(short, long)]
    verbose: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Registration {
    path: PathBuf,
    head: Option<String>,
    locked: bool,
    prunable: bool,
    bare: bool,
}
fn registrations(bytes: &[u8]) -> Result<Vec<Registration>, String> {
    let mut records = Vec::new();
    let mut current = None;
    for field in bytes.split(|b| *b == 0) {
        if field.is_empty() {
            if let Some(r) = current.take() {
                records.push(r);
            }
        } else if let Some(path) = field.strip_prefix(b"worktree ") {
            if current.is_some() {
                return Err("malformed worktree registrations".into());
            }
            current = Some(Registration {
                path: PathBuf::from(OsString::from_vec(path.to_vec())),
                head: None,
                locked: false,
                prunable: false,
                bare: false,
            });
        } else {
            let r = current.as_mut().ok_or("malformed worktree registration")?;
            if let Some(oid) = field.strip_prefix(b"HEAD ") {
                r.head = Some(String::from_utf8(oid.to_vec()).map_err(|_| "invalid HEAD")?);
            } else if field.starts_with(b"locked") {
                r.locked = true;
            } else if field.starts_with(b"prunable") {
                r.prunable = true;
            } else if field == b"bare" {
                r.bare = true;
            } else if field != b"detached" && !field.starts_with(b"branch ") {
                return Err("unsupported worktree registration".into());
            }
        }
    }
    if let Some(r) = current {
        records.push(r);
    }
    if records.is_empty() {
        return Err("no primary worktree registration".into());
    }
    Ok(records)
}
fn list(repo: &Path) -> Result<Vec<Registration>, String> {
    registrations(&git::probe(
        repo,
        &["worktree", "list", "--porcelain", "-z"],
    )?)
}
struct Candidate {
    age: crate::workspace::Age,
    identity: Option<(u64, u64)>,
    storage: Option<serde_json::Value>,
    primary: PathBuf,
    common: PathBuf,
    registration: Registration,
}
struct Selection {
    candidates: Vec<Candidate>,
    protected: BTreeSet<PathBuf>,
    skipped: discover::Skipped,
}
fn select(
    paths: &[PathBuf],
    scope: &crate::workspace::Resolved,
    allow_orphans: bool,
) -> Result<Selection, String> {
    let mut progress = presentation::Discovery::new("worktrees")?;
    let mut containers = Vec::new();
    let mut explicit = BTreeSet::new();
    let mut explicit_linked = BTreeSet::new();
    let mut repos = BTreeMap::new();
    let mut walked = BTreeSet::new();
    let mut skipped = discover::Skipped::new();
    let mut explicit_paths = Vec::new();
    // Validate the entire scope before publication probes or mutation.
    for path in paths {
        progress.update()?;
        if allow_orphans && fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err("symlink roots cannot authorize orphan removal".into());
        }
        let p = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", display(path)))?;
        if !p.is_dir() {
            return Err(format!("{}: expected directory", display(path)));
        }
        if scope.excluded(&p) {
            continue;
        }
        explicit_paths.push(p.clone());
        let found = if allow_orphans && git::exists(&p.join(".git"))? {
            discover::discovered_repository(&p, &mut skipped)?
        } else {
            discover::repository(&p)?
        };
        if skipped.contains_key(&p) {
            continue;
        }
        if let Some((repo, linked)) = found {
            if linked {
                explicit_linked.insert(repo.path.clone());
            } else {
                explicit.insert(repo.common.clone());
            }
            repos.insert(repo.common, repo.path);
        } else {
            containers.push(p);
        }
    }
    let mut stack = containers.clone();
    while let Some(p) = stack.pop() {
        progress.update()?;
        if runtime::cancelled() {
            return Err("Discovery interrupted".into());
        }
        if scope.excluded(&p) || !walked.insert(p.clone()) {
            continue;
        }
        if git::exists(&p.join(".git"))? {
            if let Some((repo, _)) = discover::discovered_repository(&p, &mut skipped)? {
                repos.insert(repo.common, repo.path);
            }
            continue;
        }
        for e in fs::read_dir(&p).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            if e.file_name() != ".git" && e.file_type().map_err(|e| e.to_string())?.is_dir() {
                stack.push(e.path());
            }
        }
    }
    discover::validate_explicit(
        &explicit_paths
            .iter()
            .filter(|p| !allow_orphans || !skipped.contains_key(*p))
            .cloned()
            .collect::<Vec<_>>(),
        &skipped,
    )?;
    let mut candidates = Vec::new();
    let mut protected = BTreeSet::new();
    for (common, probe) in repos {
        progress.update()?;
        let registrations = list(&probe)?;
        let primary = registrations[0].path.clone();
        // Git's first registration is primary, but independently verify it.
        let (repo, linked) =
            discover::repository(&primary)?.ok_or("cannot verify primary checkout")?;
        if linked || repo.path != primary || repo.common != common {
            return Err("unverifiable primary checkout ownership".into());
        }
        protected.insert(primary.clone());
        for registration in registrations.into_iter().skip(1) {
            if scope.protected_target(&registration.path) {
                continue;
            }
            if skipped
                .keys()
                .any(|path| registration.path.starts_with(path))
            {
                continue;
            }
            if explicit.contains(&common)
                || explicit_linked.contains(&registration.path)
                || containers.iter().any(|p| registration.path.starts_with(p))
            {
                let stamp = crate::workspace::CreationStamp::read(&registration.path);
                candidates.push(Candidate {
                    storage: None,
                    age: stamp.age,
                    identity: stamp.identity,
                    primary: primary.clone(),
                    common: common.clone(),
                    registration,
                });
            }
        }
    }
    candidates.sort_by(|a, b| a.registration.path.cmp(&b.registration.path));
    Ok(Selection {
        candidates,
        protected,
        skipped,
    })
}
fn config_value(value: &[u8]) -> Result<Vec<u8>, String> {
    let mut quoted = vec![b'"'];
    for &byte in value {
        if byte.is_ascii_control() {
            return Err("control character in remote URL or reference".into());
        }
        if byte == b'"' || byte == b'\\' {
            quoted.push(b'\\');
        }
        quoted.push(byte);
    }
    quoted.push(b'"');
    Ok(quoted)
}

/// Private destructive-command protocol. The worker, not Git, owns the flock.
pub(crate) fn worker(args: &[OsString]) -> u8 {
    let descriptor = |name| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse::<i32>().ok())
            .filter(|&fd| fd > 2 && unsafe { libc::fcntl(fd, libc::F_GETFD) } != -1)
    };
    let Some(lock_fd) = descriptor("WORKCTL_CLEANUP_LOCK") else {
        return 2;
    };
    let Some(terminal_fd) = descriptor("WORKCTL_CLEANUP_TERMINAL") else {
        return 2;
    };
    let Some(timeout) = std::env::var("WORKCTL_CLEANUP_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&v| v > 0 && v <= 86_400_000)
    else {
        return 2;
    };
    if lock_fd == terminal_fd
        || unsafe { libc::getpgrp() != libc::getpid() }
        || !matches!(args.len(), 4 | 5)
        || args[0] != "worktree"
        || args[1] != "remove"
        || args[args.len() - 2] != "--"
        || (args.len() == 5 && args[2] != "--force")
    {
        return 2;
    }
    // Set these before any exec: filters, hooks and filesystem monitors may
    // intentionally outlive Git, but cannot retain repository coordination.
    for fd in [lock_fd, terminal_fd] {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
            return 2;
        }
    }
    let lock = unsafe { fs::File::from_raw_fd(lock_fd) };
    let mut terminal = unsafe { fs::File::from_raw_fd(terminal_fd) };
    if !lock.metadata().is_ok_and(|m| m.is_file())
        || !terminal.metadata().is_ok_and(|m| m.is_file())
    {
        return 2;
    }
    let Some(common) = std::env::var_os("WORKCTL_CLEANUP_COMMON") else {
        return 2;
    };
    let matching = lock
        .metadata()
        .ok()
        .zip(fs::metadata(PathBuf::from(common).join("repo-batch.lock")).ok())
        .is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino());
    if !matching {
        return 2;
    }
    let deadline = Instant::now() + Duration::from_millis(timeout);
    let cwd = match std::env::current_dir() {
        Ok(p) => p,
        Err(_) => return 1,
    };
    let _signals = match runtime::Signals::install() {
        Ok(s) => s,
        Err(_) => return 1,
    };
    let mut command = git::command(&cwd);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .process_group(0);
    let code = match command.spawn() {
        Ok(mut child) => {
            let code = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status.code().unwrap_or(1),
                    Ok(None) => {}
                    Err(e) => {
                        eprintln!("Cannot wait for cleanup Git: {e}");
                        break 1;
                    }
                }
                if runtime::cancelled() {
                    break 130;
                }
                if Instant::now() >= deadline {
                    break 124;
                }
                std::thread::sleep(Duration::from_millis(2));
            };
            // Never kill the final lock owner. Even an uninterruptible Git
            // filesystem operation must finish before exclusion is released.
            let mut reported = false;
            while let Err(error) = runtime::stop_group(&mut child) {
                if !reported {
                    eprintln!("Cleanup Git has not stopped; retaining repository lock: {error}");
                    reported = true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            code
        }
        Err(e) => {
            eprintln!("Cannot launch cleanup Git: {e}");
            1
        }
    };
    // A terminal result means Git and its entire group are already inert.
    if terminal.write_all(&i32::to_ne_bytes(code)).is_err() {
        return 1;
    }
    code as u8
}

struct Repository {
    lock: fs::File,
    recovery: Mutex<()>,
    registrations: RwLock<()>,
    active_removals: AtomicUsize,
    mutation_epoch: AtomicUsize,
}
struct RemovalActivity<'a>(&'a Repository);
impl<'a> RemovalActivity<'a> {
    fn new(repository: &'a Repository) -> Self {
        repository.active_removals.fetch_add(1, Ordering::SeqCst);
        repository.mutation_epoch.fetch_add(1, Ordering::SeqCst);
        Self(repository)
    }
}
impl Drop for RemovalActivity<'_> {
    fn drop(&mut self) {
        self.0.mutation_epoch.fetch_add(1, Ordering::SeqCst);
        self.0.active_removals.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct Timings {
    inspection: Cell<f64>,
    recovery: Cell<f64>,
    removal: Cell<f64>,
    inspections: Cell<usize>,
    registration_revalidations: Cell<usize>,
}
struct PhaseTimer<'a> {
    started: Instant,
    elapsed: &'a Cell<f64>,
}
impl<'a> PhaseTimer<'a> {
    fn new(elapsed: &'a Cell<f64>) -> Self {
        Self {
            started: Instant::now(),
            elapsed,
        }
    }
}
impl Drop for PhaseTimer<'_> {
    fn drop(&mut self) {
        self.elapsed
            .set(self.elapsed.get() + self.started.elapsed().as_secs_f64());
    }
}
struct Session<'a> {
    args: &'a Args,
    deadline: Instant,
    lock_fd: i32,
    common: &'a Path,
    timings: &'a Timings,
    repository: &'a Repository,
}
impl Session<'_> {
    fn coordinate<T>(
        &self,
        acquire: impl Fn() -> std::sync::TryLockResult<T>,
    ) -> Result<T, String> {
        loop {
            if runtime::cancelled() {
                return Err("Interrupted waiting for worktree registration coordination".into());
            }
            if Instant::now() >= self.deadline {
                return Err(
                    "Deadline exceeded waiting for worktree registration coordination".into(),
                );
            }
            match acquire() {
                Ok(guard) => return Ok(guard),
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return Err("worktree registration coordination failed".into());
                }
            }
        }
    }
    fn call(&self, path: &Path, args: &[&OsStr]) -> Result<Vec<u8>, String> {
        self.call_with_lock(path, args, false)
    }
    fn call_with_lock(
        &self,
        path: &Path,
        args: &[&OsStr],
        inherit_lock: bool,
    ) -> Result<Vec<u8>, String> {
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .ok_or("Deadline exceeded")?;
        let mut terminal = tempfile::tempfile().map_err(|e| e.to_string())?;
        let mut cmd = if inherit_lock {
            // A dedicated process holds exclusion until the entire destructive
            // group is stopped. Git and its hooks never receive the lock fd.
            let mut worker =
                std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
            worker
                .arg("--internal-cleanup-worker")
                .current_dir(path)
                .env("WORKCTL_CLEANUP_LOCK", self.lock_fd.to_string())
                .env("WORKCTL_CLEANUP_COMMON", self.common)
                .env("WORKCTL_CLEANUP_TERMINAL", terminal.as_raw_fd().to_string())
                .env(
                    "WORKCTL_CLEANUP_TIMEOUT_MS",
                    remaining.as_millis().to_string(),
                );
            worker
        } else {
            git::command(path)
        };
        cmd.args(args);
        let fd = self.lock_fd;
        let terminal_fd = terminal.as_raw_fd();
        unsafe {
            cmd.pre_exec(move || {
                for descriptor in [fd, terminal_fd] {
                    if libc::fcntl(
                        descriptor,
                        libc::F_SETFD,
                        if inherit_lock { 0 } else { libc::FD_CLOEXEC },
                    ) == -1
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let (mut code, out, err) = if inherit_lock {
            runtime::capture_guarded(cmd, remaining)?
        } else {
            runtime::capture(cmd, remaining, true)?
        };
        if inherit_lock {
            // The worker publishes a result only after its Git group is inert.
            let worker_code = code;
            terminal.rewind().map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            terminal
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            code = i32::from_ne_bytes(
                bytes
                    .try_into()
                    .map_err(|_| "Cleanup worker exited without a terminal result".to_string())?,
            );
            if code != worker_code {
                return Err("Cleanup worker exited without a matching terminal result".into());
            }
            if code == 124 {
                return Err("Deadline exceeded; process group terminated".into());
            }
        }
        if code != 0 {
            return Err(format!(
                "git {} failed (exit {code}): {}",
                args.iter().map(diagnostic).collect::<Vec<_>>().join(" "),
                diagnostic(OsString::from_vec(err))
            ));
        }
        if self.args.verbose && !err.is_empty() {
            writeln!(std::io::stderr(), "{}", diagnostic(OsString::from_vec(err)))
                .map_err(|e| e.to_string())?;
        }
        Ok(out)
    }
    fn probe(&self, path: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
        self.call(path, &args.iter().map(OsStr::new).collect::<Vec<_>>())
    }
    fn text(&self, path: &Path, args: &[&str]) -> Result<String, String> {
        String::from_utf8(self.probe(path, args)?)
            .map(|s| s.trim_end_matches('\n').to_owned())
            .map_err(|_| "non-UTF-8 Git reference".into())
    }
    fn list(&self, path: &Path) -> Result<Vec<Registration>, String> {
        registrations(&self.probe(path, &["worktree", "list", "--porcelain", "-z"])?)
    }
    fn publication(&self, c: &Candidate, head: &str) -> Result<(), String> {
        let shallow = self.text(&c.primary, &["rev-parse", "--is-shallow-repository"])? == "true";
        let urls = self.text(
            &c.primary,
            &["remote", "get-url", "--all", &self.args.remote],
        )?;
        if urls.lines().count() != 1 {
            return Err("remote must resolve to exactly one URL".into());
        }
        let raw_url = self.text(
            &c.primary,
            &[
                "config",
                "--get-all",
                &format!("remote.{}.url", self.args.remote),
            ],
        )?;
        if raw_url.lines().count() != 1 {
            return Err("remote must configure exactly one URL".into());
        }
        let rewrites = self.probe(
            &c.primary,
            &[
                "config",
                "--null",
                "--get-regexp",
                r"^url\..*\.insteadof$|^remote\..*\.url$",
            ],
        )?;
        let advertised = self
            .probe(
                &c.primary,
                &["ls-remote", "--heads", "--tags", "--", &self.args.remote],
            )
            .map_err(|error| format!("remote {}: {error}", diagnostic(&urls)))?;
        let evidence = tempfile::Builder::new()
            .prefix("workctl-publication-")
            .tempdir()
            .map_err(|e| e.to_string())?;
        let format = self.text(&c.primary, &["rev-parse", "--show-object-format"])?;
        let version = self.text(&c.primary, &["--version"])?;
        let version = version
            .split_whitespace()
            .nth(2)
            .unwrap_or("")
            .split('.')
            .take(2)
            .map(|part| part.parse::<u32>())
            .collect::<Result<Vec<_>, _>>();
        let reftable =
            version.is_ok_and(|parts| parts.len() == 2 && (parts[0], parts[1]) >= (2, 45));
        let object_format = format!("--object-format={format}");
        let mut init = vec!["init", "--bare", "--quiet", "--template=", &object_format];
        if reftable {
            init.push("--ref-format=reftable");
        }
        self.probe(evidence.path(), &init)?;
        let probe = evidence.path().join("case-probe");
        fs::write(&probe, []).map_err(|e| e.to_string())?;
        let case_sensitive = !git::exists(&evidence.path().join("CASE-PROBE"))?;
        fs::remove_file(probe).map_err(|e| e.to_string())?;
        let current_ref_fetch = reftable || case_sensitive;
        if shallow {
            // Preserve Git's boundary knowledge in the evidence store, without deepening the source.
            fs::write(
                evidence.path().join("shallow"),
                fs::read(c.common.join("shallow")).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }
        // Objects are read from the source only; no refs/FETCH_HEAD are written there.
        let objects = c.common.join("objects");
        if objects.as_os_str().as_encoded_bytes().contains(&b'\n') {
            return Err("object store path contains newline; cannot verify safely".into());
        }
        use std::io::Write;
        let mut alternates = fs::File::create(evidence.path().join("objects/info/alternates"))
            .map_err(|e| e.to_string())?;
        alternates
            .write_all(objects.as_os_str().as_encoded_bytes())
            .and_then(|_| alternates.write_all(b"\n"))
            .map_err(|e| e.to_string())?;
        // Give every advertised source ref a distinct portable destination name.
        // Only this disposable config changes; the source's ref backend stays intact.
        let default_branch = if shallow {
            let prefix = format!("refs/remotes/{}/", self.args.remote);
            self.text(
                &c.primary,
                &[
                    "for-each-ref",
                    "--format=%(symref)",
                    &format!("{prefix}HEAD"),
                ],
            )?
            .strip_prefix(&prefix)
            .map(|name| format!("refs/heads/{name}"))
        } else {
            None
        };
        let mut preferred_mapping = None;
        let remote_name = evidence
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("invalid evidence remote name")?;
        let mut config = b"\n[remote ".to_vec();
        config.extend(config_value(remote_name.as_bytes())?);
        config.extend(b"]\n\turl = ");
        config.extend(config_value(raw_url.as_bytes())?);
        config.push(b'\n');
        // Preserve source rewrite rules and pass the raw URL, so Git expands
        // it exactly once in the isolated store as it does in the source.
        for record in rewrites
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
        {
            let (key, value) = record.split_at(
                record
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .ok_or("invalid Git configuration record")?,
            );
            if let Some(base) = key
                .strip_prefix(b"url.")
                .and_then(|key| key.strip_suffix(b".insteadof"))
            {
                config.extend(b"[url ");
                config.extend(config_value(base)?);
                config.extend(b"]\n\tinsteadOf = ");
                config.extend(config_value(&value[1..])?);
                config.push(b'\n');
            }
        }
        config.extend(b"[remote ");
        config.extend(config_value(remote_name.as_bytes())?);
        config.extend(b"]\n");
        for (index, record) in advertised
            .split(|b| *b == b'\n')
            .filter(|r| !r.is_empty())
            .enumerate()
        {
            let separator = record
                .iter()
                .position(|b| *b == b'\t')
                .ok_or("invalid remote advertisement")?;
            let name = &record[separator + 1..];
            if name.ends_with(b"^{}") {
                continue;
            }
            if !name.starts_with(b"refs/heads/") && !name.starts_with(b"refs/tags/") {
                return Err("unexpected advertised reference".into());
            }
            let mut mapping = b"+".to_vec();
            mapping.extend(name);
            if current_ref_fetch {
                mapping.extend(b":refs/remotes/evidence/");
                mapping.extend(
                    name.strip_prefix(b"refs/")
                        .ok_or("invalid advertised reference")?,
                );
            } else {
                mapping.extend(format!(":refs/remotes/evidence/{index:08}").as_bytes());
            }
            if default_branch
                .as_ref()
                .is_some_and(|branch| branch.as_bytes() == name)
            {
                preferred_mapping = Some(OsString::from_vec(mapping.clone()));
            }
            if !current_ref_fetch {
                config.extend(b"\tfetch = ");
                config.extend(config_value(&mapping)?);
                config.push(b'\n');
            }
        }
        if current_ref_fetch {
            config.extend(b"\tfetch = +refs/heads/*:refs/remotes/evidence/heads/*\n\tfetch = +refs/tags/*:refs/remotes/evidence/tags/*\n");
        }
        fs::OpenOptions::new()
            .append(true)
            .open(evidence.path().join("config"))
            .and_then(|mut f| f.write_all(&config))
            .map_err(|e| e.to_string())?;
        let mut fetch = vec![
            OsStr::new("-c"),
            OsStr::new("maintenance.auto=false"),
            OsStr::new("-c"),
            OsStr::new("gc.auto=0"),
            OsStr::new("--git-dir"),
            evidence.path().as_os_str(),
            OsStr::new("fetch"),
            OsStr::new("--quiet"),
            OsStr::new("--prune"),
            OsStr::new("--no-tags"),
            OsStr::new("--filter=tree:0"),
            OsStr::new("--no-write-fetch-head"),
            OsStr::new("--no-recurse-submodules"),
        ];
        if shallow {
            fetch.push(OsStr::new("--unshallow"));
        }
        let walk = [
            "--no-replace-objects",
            "rev-list",
            head,
            "--not",
            "--all",
            "--",
        ];
        if let Some(mapping) = preferred_mapping {
            let mut preferred = fetch.clone();
            preferred.extend([
                OsStr::new("--"),
                OsStr::new(remote_name),
                mapping.as_os_str(),
            ]);
            self.call(&c.primary, &preferred)?;
            if self.text(evidence.path(), &walk)?.is_empty() {
                return Ok(());
            }
            if self.text(evidence.path(), &["rev-parse", "--is-shallow-repository"])? != "true" {
                fetch.retain(|arg| *arg != OsStr::new("--unshallow"));
            }
        }
        fetch.extend([OsStr::new("--"), OsStr::new(remote_name)]);
        // Preserve relative URL resolution by retaining the primary working directory.
        self.call(&c.primary, &fetch)?;
        let tips = self.text(
            evidence.path(),
            &[
                "for-each-ref",
                "--format=%(objectname)",
                "refs/remotes/evidence/",
                "refs/tags/",
            ],
        )?;
        if tips.is_empty() {
            return Err("remote has no published heads or tags".into());
        }
        let unpublished = self.text(evidence.path(), &walk)?;
        if !unpublished.is_empty() {
            if self.text(evidence.path(), &["rev-parse", "--is-shallow-repository"])? == "true" {
                return Err("publication not proven with shallow history; push unpublished work or deepen history before cleanup".into());
            }
            return Err(format!(
                "unpublished commits: {}; push or preserve them before cleanup",
                unpublished.lines().count()
            ));
        }
        Ok(())
    }
    fn local_state(
        &self,
        c: &Candidate,
        discard: bool,
        discard_ignored: bool,
    ) -> Result<(Snapshot, PathBuf), String> {
        let epoch = self.repository.mutation_epoch.load(Ordering::SeqCst);
        let removing = self.repository.active_removals.load(Ordering::SeqCst) > 0;
        match self.local_state_once(c, discard, discard_ignored) {
            Err(error)
                if error.starts_with("git worktree list --porcelain -z failed (exit 128):")
                    && (error.contains("Invalid path")
                        || (error.contains("failed to read .git/worktrees/")
                            && error.contains("/commondir:")))
                    && error.contains("No such file or directory")
                    && (removing
                        || self.repository.active_removals.load(Ordering::SeqCst) > 0
                        || self.repository.mutation_epoch.load(Ordering::SeqCst) != epoch) =>
            {
                // Git can lose a sibling registration while enumerating it.
                // Repeat the entire local-state check exactly once, with fresh
                // ownership and data facts, after our own mutations are quiet.
                self.timings
                    .registration_revalidations
                    .set(self.timings.registration_revalidations.get() + 1);
                writeln!(
                    std::io::stderr(),
                    "Revalidating registration after an overlapping owned removal: {error}"
                )
                .map_err(|report| {
                    format!("{error}; cannot report registration revalidation: {report}")
                })?;
                let _guard = self
                    .coordinate(|| self.repository.registrations.try_write())
                    .map_err(|wait| format!("{error}; cannot revalidate registration: {wait}"))?;
                self.local_state_once(c, discard, discard_ignored)
                    .map_err(|again| {
                        format!("{again}; registration revalidation followed: {error}")
                    })
            }
            result => result,
        }
    }

    fn local_state_once(
        &self,
        c: &Candidate,
        discard: bool,
        discard_ignored: bool,
    ) -> Result<(Snapshot, PathBuf), String> {
        let path = &c.registration.path;
        if c.registration.locked {
            return Err("worktree is locked; investigate and unlock explicitly".into());
        }
        if c.registration.prunable || c.registration.bare {
            return Err("missing or unsupported registration; ownership is unverifiable".into());
        }
        if path == &c.primary || c.primary.starts_with(path) || c.common.starts_with(path) {
            return Err("main checkout or Git metadata would be affected".into());
        }
        let metadata =
            fs::symlink_metadata(path).map_err(|e| format!("unverifiable ownership: {e}"))?;
        if c.identity != Some((metadata.dev(), metadata.ino())) {
            return Err("worktree directory identity changed since selection".into());
        }
        if !metadata.is_dir() || path.canonicalize().map_err(|e| e.to_string())? != *path {
            return Err("symlink or non-directory worktree; ownership is unverifiable".into());
        }
        let marker = fs::symlink_metadata(path.join(".git")).map_err(|e| e.to_string())?;
        if !marker.is_file() {
            return Err("worktree marker is not an owned regular file".into());
        }
        let common = git::path_output(&self.probe(
            path,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?)
        .canonicalize()
        .map_err(|e| e.to_string())?;
        let own = git::path_output(&self.probe(path, &["rev-parse", "--absolute-git-dir"])?)
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let top = git::path_output(&self.probe(
            path,
            &["rev-parse", "--path-format=absolute", "--show-toplevel"],
        )?)
        .canonicalize()
        .map_err(|e| e.to_string())?;
        if common != c.common
            || own == common
            || !own.starts_with(common.join("worktrees"))
            || top != *path
        {
            return Err("worktree ownership changed or cannot be verified".into());
        }
        let owner = git::path_output(&fs::read(own.join("gitdir")).map_err(|e| e.to_string())?);
        if owner != path.join(".git") {
            return Err("Git registration does not own this worktree marker".into());
        }
        let current = self.list(&c.primary)?;
        if !current.contains(&c.registration) {
            return Err("registration changed during inspection".into());
        }
        let check_operations = || -> Result<(), String> {
            for directory in [&own, &common] {
                for marker in [
                    "index.lock",
                    "HEAD.lock",
                    "packed-refs.lock",
                    "shallow.lock",
                    "config.lock",
                ] {
                    if git::exists(&directory.join(marker))? {
                        return Err(format!("Git lock or operation in progress: {marker}"));
                    }
                }
            }
            Ok(())
        };
        check_operations()?;
        let operations = operation_state(&own, &common, self.args.discard_operations)?;
        let operation_commits = operation_commit_ids(&operations)?;
        for oid in &operation_commits {
            let verified = self.text(
                path,
                &["rev-parse", "--verify", &format!("{oid}^{{commit}}")],
            )?;
            if verified != *oid {
                return Err("operation commit does not verify; refusing discard".into());
            }
        }

        let status = self.probe(
            path,
            &[
                "--no-optional-locks",
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignored=matching",
            ],
        )?;
        let flags = self.probe(path, &["ls-files", "-v", "-z"])?;
        let masked = flags
            .split(|b| *b == 0)
            .any(|e| !e.is_empty() && (e[0].is_ascii_lowercase() || e[0] == b'S'));
        let head = self.text(path, &["rev-parse", "--verify", "HEAD"])?;
        if c.registration.head.as_ref() != Some(&head) {
            return Err("HEAD changed since discovery".into());
        }
        let only_ignored = !masked
            && status
                .split(|b| *b == 0)
                .all(|entry| entry.is_empty() || entry.starts_with(b"!! "));
        let local_allowed =
            discard || (status.is_empty() && !masked) || (discard_ignored && only_ignored);
        if !local_allowed {
            return Err(format!(
                "local data ({}) requires {}{}",
                local_data(&status, &flags),
                if only_ignored {
                    "--discard-ignored PATH (ignored files only) or --discard-local PATH"
                } else {
                    "--discard-local PATH"
                },
                local_examples(&status, &flags)
            ));
        }
        check_operations()?;
        Ok((
            Snapshot {
                head,
                status,
                flags,
                device: metadata.dev(),
                inode: metadata.ino(),
                // Operation approval never authorizes file loss, so Git keeps its own
                // refusal for files that appear after the final inspection.
                force: discard,
                operations,
                operation_commits,
                recovery_ref: None,
                recovery_saved: false,
            },
            own,
        ))
    }
    fn inspect(
        &self,
        c: &Candidate,
        discard: bool,
        discard_ignored: bool,
    ) -> Result<Snapshot, String> {
        let _timing = PhaseTimer::new(&self.timings.inspection);
        self.timings
            .inspections
            .set(self.timings.inspections.get() + 1);
        let (before, own) = self.local_state(c, discard, discard_ignored)?;
        let path = &c.registration.path;
        let mut stack = vec![path.clone()];
        let mut scanned = Vec::new();
        while let Some(dir) = stack.pop() {
            if runtime::cancelled() || Instant::now() >= self.deadline {
                return Err("nested repository scan interrupted or timed out".into());
            }
            let metadata = fs::symlink_metadata(&dir).map_err(|e| e.to_string())?;
            if !metadata.is_dir() {
                return Err("directory changed during filesystem inspection".into());
            }
            let stamp = |m: &fs::Metadata| {
                (
                    m.dev(),
                    m.ino(),
                    m.mtime(),
                    m.mtime_nsec(),
                    m.ctime(),
                    m.ctime_nsec(),
                )
            };
            scanned.push((dir.clone(), stamp(&metadata)));
            for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                if entry.file_name() == ".git" {
                    if dir == *path {
                        continue;
                    } else {
                        return Err(format!("unsupported nested repository: {}", display(&dir)));
                    }
                }
                if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                    let child = entry.path();
                    if child.join("HEAD").is_file() && child.join("objects").is_dir() {
                        return Err(format!(
                            "unsupported nested bare repository: {}",
                            display(&child)
                        ));
                    }
                    stack.push(child);
                }
            }
        }
        let tree = self.probe(path, &["ls-files", "--stage", "-z"])?;
        for entry in tree
            .split(|b| *b == 0)
            .filter(|e| e.starts_with(b"160000 "))
        {
            let separator = entry
                .iter()
                .position(|b| *b == b'\t')
                .ok_or("invalid gitlink entry")?;
            let name = &entry[separator + 1..];
            let submodule = path.join(OsString::from_vec(name.to_vec()));
            match fs::symlink_metadata(&submodule) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Ok(m)
                    if m.is_dir()
                        && fs::read_dir(&submodule)
                            .map_err(|e| e.to_string())?
                            .next()
                            .is_none() => {}
                _ => {
                    return Err(format!(
                        "populated or unverifiable submodule path is protected: {}",
                        display(&submodule)
                    ))
                }
            }
        }
        // Removing the registration can also remove its private module object stores.
        if git::exists(&own.join("modules"))? {
            return Err("submodule repository data in worktree metadata is protected".into());
        }
        // A large ignored directory scan can outlast a commit, an index change,
        // or a new Git operation. Only return freshly revalidated local state.
        let (after, _) = self.local_state(c, discard, discard_ignored)?;
        if before != after {
            return Err("worktree changed during filesystem inspection; refusing removal".into());
        }
        // The final Git probes can invoke hooks or filters. Preserve nested
        // repository data created after its parent directory was scanned.
        for (directory, before) in scanned {
            if runtime::cancelled() || Instant::now() >= self.deadline {
                return Err("filesystem revalidation interrupted or timed out".into());
            }
            let m = fs::symlink_metadata(directory).map_err(|e| e.to_string())?;
            if !m.is_dir()
                || before
                    != (
                        m.dev(),
                        m.ino(),
                        m.mtime(),
                        m.mtime_nsec(),
                        m.ctime(),
                        m.ctime_nsec(),
                    )
            {
                return Err(
                    "directory changed during filesystem inspection; refusing removal".into(),
                );
            }
        }
        if git::exists(&own.join("modules"))? {
            return Err("submodule repository data in worktree metadata is protected".into());
        }
        Ok(after)
    }
}
#[derive(Clone, PartialEq, Eq)]
struct Snapshot {
    head: String,
    status: Vec<u8>,
    flags: Vec<u8>,
    device: u64,
    inode: u64,
    force: bool,
    operations: Vec<(PathBuf, Vec<u8>)>,
    operation_commits: Vec<String>,
    recovery_ref: Option<String>,
    recovery_saved: bool,
}

fn local_data(status: &[u8], flags: &[u8]) -> String {
    let mut tracked = 0;
    let mut untracked = 0;
    let mut ignored = 0;
    let mut entries = status.split(|b| *b == 0).filter(|e| !e.is_empty());
    while let Some(entry) = entries.next() {
        if entry.starts_with(b"?? ") {
            untracked += 1;
        } else if entry.starts_with(b"!! ") {
            ignored += 1;
        } else {
            tracked += 1;
            if entry
                .get(..2)
                .is_some_and(|s| s.contains(&b'R') || s.contains(&b'C'))
            {
                entries.next();
            }
        }
    }
    let masked = flags
        .split(|b| *b == 0)
        .filter(|e| !e.is_empty() && (e[0].is_ascii_lowercase() || e[0] == b'S'))
        .count();
    format!("{tracked} tracked changes, {untracked} untracked entries, {ignored} ignored entries, {masked} masked tracked paths")
}
fn local_examples(status: &[u8], flags: &[u8]) -> String {
    let mut groups: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut entries = status.split(|b| *b == 0).filter(|e| !e.is_empty());
    while let Some(entry) = entries.next() {
        if entry.len() < 3 {
            continue;
        }
        let kind = if entry.starts_with(b"?? ") {
            "Untracked"
        } else if entry.starts_with(b"!! ") {
            "Ignored"
        } else {
            "Tracked"
        };
        groups
            .entry(kind)
            .or_default()
            .push(display(OsString::from_vec(entry[3..].to_vec())));
        if kind == "Tracked" && entry[..2].iter().any(|b| *b == b'R' || *b == b'C') {
            entries.next();
        }
    }
    for entry in flags
        .split(|b| *b == 0)
        .filter(|e| e.len() > 2 && (e[0].is_ascii_lowercase() || e[0] == b'S'))
    {
        groups
            .entry("Masked")
            .or_default()
            .push(display(OsString::from_vec(entry[2..].to_vec())));
    }
    groups
        .into_iter()
        .map(|(kind, paths)| {
            format!(
                "\n{kind} examples: {}{}",
                paths.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
                if paths.len() > 3 {
                    format!(" (+{} more)", paths.len() - 3)
                } else {
                    String::new()
                }
            )
        })
        .collect()
}

struct Failure {
    status: &'static str,
    reason: String,
    evidence: Option<Box<Snapshot>>,
}
impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Self {
            status: "blocked",
            reason,
            evidence: None,
        }
    }
}
impl From<&str> for Failure {
    fn from(reason: &str) -> Self {
        reason.to_owned().into()
    }
}
fn execute(
    args: &Args,
    candidate: &Candidate,
    discard: bool,
    discard_ignored: bool,
    preserve_commits: bool,
    repository: &Repository,
    timings: &Timings,
) -> Result<Snapshot, Failure> {
    if runtime::cancelled() {
        return Err("Interrupted before inspection".into());
    }
    let session = Session {
        args,
        deadline: Instant::now() + Duration::from_secs(args.timeout.into()),
        lock_fd: repository.lock.as_raw_fd(),
        common: &candidate.common,
        timings,
        repository,
    };
    if args.discard_operations && !preserve_commits {
        return Err("operation discard requires local committed-history recovery; use --preserve-commits PATH in strict mode".into());
    }
    let mut first = session.inspect(candidate, discard, discard_ignored)?;
    if !preserve_commits {
        session.publication(candidate, &first.head)?;
    }
    if args.apply {
        let immediate = if preserve_commits {
            // Local recovery is followed by a full inspection below. There is
            // no remote I/O to justify additional scans before saving the ref.
            first.clone()
        } else {
            let second = session.inspect(candidate, discard, discard_ignored)?;
            if first != second {
                return Err("worktree changed during inspection; refusing removal".into());
            }
            session.publication(candidate, &second.head)?;
            // Remote I/O may take time. Revalidate before native removal.
            let immediate = session.inspect(candidate, discard, discard_ignored)?;
            if second != immediate {
                return Err(
                    "worktree changed during publication verification; refusing removal".into(),
                );
            }
            immediate
        };
        if preserve_commits {
            {
                let _timing = PhaseTimer::new(&timings.recovery);
                let _recovery = repository
                    .recovery
                    .lock()
                    .map_err(|_| "repository recovery coordination failed")?;
                let recovery = format!("refs/workctl/cleanup/{}", first.head);
                // Atomic create-or-verify: never overwrite an existing recovery ref.
                if !session
                    .text(
                        &candidate.primary,
                        &["for-each-ref", "--format=%(symref)", &recovery],
                    )?
                    .trim()
                    .is_empty()
                {
                    return Err("recovery ref is symbolic; refusing removal".into());
                }
                let old = session.text(&candidate.primary, &["rev-parse", "--verify", &recovery]);
                if old.as_ref().is_ok_and(|head| head != &first.head) {
                    return Err("recovery ref points at different history; refusing removal".into());
                }
                if old.is_err() {
                    // Creating a recovery pin cannot remove worktree data. Keep
                    // hooks and their vetoes, but don't let a detached hook service
                    // inherit our flock. Destructive commands still inherit it so
                    // killing the supervisor cannot release it before removal ends.
                    let zero = "0".repeat(first.head.len());
                    session.call_with_lock(
                        &candidate.primary,
                        &["update-ref", "--no-deref", &recovery, &first.head, &zero]
                            .map(OsStr::new),
                        false,
                    )?;
                }
                if session.text(&candidate.primary, &["rev-parse", "--verify", &recovery])?
                    != first.head
                {
                    return Err("recovery ref did not verify; refusing removal".into());
                }
                for oid in &first.operation_commits {
                    let oid = oid.as_str();
                    let verified = session.text(
                        &candidate.primary,
                        &["rev-parse", "--verify", &format!("{oid}^{{commit}}")],
                    )?;
                    if verified != oid {
                        return Err("operation commit does not verify".into());
                    }
                    let pin = format!("refs/workctl/cleanup/{oid}");
                    match session.text(&candidate.primary, &["rev-parse", "--verify", &pin]) {
                        Ok(existing)
                            if existing == oid
                                && session
                                    .text(
                                        &candidate.primary,
                                        &["for-each-ref", "--format=%(symref)", &pin],
                                    )?
                                    .is_empty() => {}
                        Ok(_) => return Err("operation recovery ref conflict".into()),
                        Err(_) => {
                            session.probe(
                                &candidate.primary,
                                &[
                                    "update-ref",
                                    "--no-deref",
                                    &pin,
                                    oid,
                                    &"0".repeat(oid.len()),
                                ],
                            )?;
                        }
                    }
                    if session.text(&candidate.primary, &["rev-parse", "--verify", &pin])? != oid {
                        return Err("operation recovery ref did not verify".into());
                    }
                }
                first.recovery_ref = Some(recovery);
                first.recovery_saved = true;
            }
            // Saving a ref is another subprocess boundary. Recheck local state
            // afterwards so a commit or edit made during recovery cannot be lost.
            let final_state = match session.inspect(candidate, discard, discard_ignored) {
                Ok(state) => state,
                Err(reason) => {
                    return Err(Failure {
                        status: "blocked",
                        reason: format!("{reason}; recovery ref retained"),
                        evidence: Some(Box::new(first)),
                    })
                }
            };
            if final_state != immediate {
                return Err(Failure {
                    status: "blocked",
                    reason: "worktree changed while saving recovery history; refusing removal (recovery ref retained)".into(),
                    evidence: Some(Box::new(first)),
                });
            }
        }
        let path = &candidate.registration.path;
        let mut remove = vec![OsStr::new("worktree"), OsStr::new("remove")];
        if immediate.force {
            remove.push(OsStr::new("--force"));
        }
        remove.push(OsStr::new("--"));
        remove.push(path.as_os_str());
        let removal = {
            let _timing = PhaseTimer::new(&timings.removal);
            // Keep ordinary native removals parallel. Verification takes the
            // write lock so Git cannot list registrations during a removal.
            let (result, overlapped) =
                match session.coordinate(|| repository.registrations.try_read()) {
                    Ok(_guard) => {
                        let epoch = repository.mutation_epoch.load(Ordering::SeqCst);
                        let existing = repository.active_removals.load(Ordering::SeqCst) > 0;
                        let _activity = RemovalActivity::new(repository);
                        let result = session.call_with_lock(&candidate.primary, &remove, true);
                        let overlapped = existing
                            || repository.active_removals.load(Ordering::SeqCst) > 1
                            || repository.mutation_epoch.load(Ordering::SeqCst)
                                != epoch.wrapping_add(1);
                        (result, overlapped)
                    }
                    Err(error) => (Err(error), false),
                };
            match result {
                Err(error) if overlapped => {
                    let missing = error
                        .split_once(" failed (exit 128): fatal: Invalid path '")
                        .and_then(|(_, message)| {
                            message.rsplit_once("': No such file or directory")
                        })
                        .map(|(path, _)| Path::new(path))
                        .filter(|path| {
                            path.parent() == Some(candidate.common.join("worktrees").as_path())
                        });
                    if let Some(missing) = missing {
                        // Git enumerates siblings inside its remove command as well.
                        // Reinspect and retry once with our other removals paused.
                        let recheck = || {
                            let _guard =
                                session.coordinate(|| repository.registrations.try_write())?;
                            if git::exists(missing)? {
                                return Err("the missing registration is now present".into());
                            }
                            if !preserve_commits {
                                session.publication(candidate, &immediate.head)?;
                            }
                            if session.inspect(candidate, discard, discard_ignored)? != immediate {
                                return Err(
                                    "worktree changed during removal; refusing to retry".into()
                                );
                            }
                            let _activity = RemovalActivity::new(repository);
                            session.call_with_lock(&candidate.primary, &remove, true)
                        };
                        recheck().map_err(|reason| {
                            format!("{error}. Revalidation or removal failed: {reason}")
                        })
                    } else {
                        Err(error)
                    }
                }
                result => result,
            }
        };
        let verification = session
            .coordinate(|| repository.registrations.try_write())
            .and_then(|_guard| {
                git::exists(path).and_then(|exists| {
                    session.list(&candidate.primary).map(|registrations| {
                        !exists && !registrations.iter().any(|r| r.path == *path)
                    })
                })
            });
        let (status, reason) = match (removal, verification) {
            (Ok(_), Ok(true)) => return Ok(first),
            (Err(e), Ok(true)) => (
                "removed",
                format!("removal verified despite Git error: {e}"),
            ),
            (result, Ok(false)) => (
                "failed",
                format!(
                    "removal did not verify: path or Git registration remains{}",
                    result.err().map(|e| format!("; {e}")).unwrap_or_default()
                ),
            ),
            (result, Err(e)) => (
                "unverified",
                format!(
                    "removal outcome could not be verified: {e}{}",
                    result.err().map(|e| format!("; {e}")).unwrap_or_default()
                ),
            ),
        };
        return Err(Failure {
            status,
            reason,
            evidence: Some(Box::new(first)),
        });
    }
    if preserve_commits {
        first.recovery_ref = Some(format!("refs/workctl/cleanup/{}", first.head));
    }
    Ok(first)
}

fn next_step(
    args: &Args,
    path: &Path,
    status: &str,
    reason: Option<&str>,
    approvals: (bool, bool),
    exclusions: &BTreeSet<PathBuf>,
    json: bool,
) -> Option<serde_json::Value> {
    let (discard, discard_ignored) = approvals;
    let local = reason.is_some_and(|reason| reason.starts_with("local data ("));
    let ignored = local && reason.is_some_and(|reason| reason.contains("--discard-ignored PATH"));
    let unpublished = reason.is_some_and(|reason| {
        reason.starts_with("unpublished commits:")
            || reason.starts_with("publication not proven with shallow history")
    });
    let (action, destructive, mut command) = if status == "would remove" || ignored {
        let mut command: Vec<OsString> = ["workctl", "git", "worktree", "clean"]
            .iter()
            .map(OsString::from)
            .collect();
        if status == "would remove" {
            command.push("--apply".into());
        }
        if json {
            command.push("--json".into());
        }
        for excluded in exclusions {
            command.extend(["--exclude".into(), excluded.as_os_str().to_owned()]);
        }
        if args.strict {
            command.push("--strict".into());
        }
        if args.discard_operations {
            command.push("--discard-operations".into());
        }
        if let Some(age) = args.older_than {
            command.extend(["--older-than".into(), format!("{}s", age.as_secs()).into()]);
        }
        if args
            .preserve_commits
            .iter()
            .any(|approved| approved.canonicalize().ok().as_deref() == Some(path))
        {
            command.extend(["--preserve-commits".into(), path.as_os_str().to_owned()]);
        }
        if args.remote != "origin" {
            command.extend(["--remote".into(), args.remote.clone().into()]);
        }
        if args.timeout != 300 {
            command.extend(["--timeout".into(), args.timeout.to_string().into()]);
        }
        if discard {
            command.extend(["--discard-local".into(), path.as_os_str().to_owned()]);
        } else if ignored || discard_ignored {
            command.extend(["--discard-ignored".into(), path.as_os_str().to_owned()]);
        }
        (
            if ignored {
                "preview_ignored_removal"
            } else {
                "apply_eligible_removal"
            },
            !ignored,
            command,
        )
    } else if local || unpublished {
        let mut command: Vec<OsString> = ["git", "--no-optional-locks", "-C"]
            .iter()
            .map(OsString::from)
            .collect();
        command.push(path.as_os_str().to_owned());
        command.extend(
            if unpublished {
                vec!["log", "--oneline", "--decorate", "-20"]
            } else {
                vec![
                    "status",
                    "--short",
                    "--untracked-files=all",
                    "--ignored=matching",
                ]
            }
            .into_iter()
            .map(OsString::from),
        );
        return Some(
            serde_json::json!({"action":if unpublished {"inspect_commits"} else {"inspect_local_data"},"command":command.iter().map(|arg|shell_arg(arg)).collect::<Vec<_>>().join(" "),"destructive":false}),
        );
    } else {
        return None;
    };
    command.push(path.as_os_str().to_owned());
    Some(
        serde_json::json!({"action":action,"command":command.iter().map(|arg|shell_arg(arg)).collect::<Vec<_>>().join(" "),"destructive":destructive}),
    )
}

pub(crate) fn run(mut args: Args, json: bool) -> u8 {
    let _signals = match runtime::Signals::install() {
        Ok(s) => s,
        Err(e) => {
            super::report(&e);
            return 1;
        }
    };
    let reconciled = if let Some(id) = &args.reconcile {
        reconcile_paths(id, args.remove_orphans).map(|paths| {
            args.paths = paths;
        })
    } else {
        Ok(())
    };
    match reconciled.and_then(|_| run_inner(&args, json)) {
        Ok(code) => code,
        Err(e) => {
            super::report(&e);
            let code = if runtime::interrupted() { 130 } else { 1 };
            if json {
                let _ = presentation::json(
                    &serde_json::json!({"schema_version":2,"operation":"git.worktree.clean","status":if code==130 {"interrupted"}else{"failed"},"error":e}),
                );
            }
            code
        }
    }
}
fn blocker_kind(status: &str, reason: &str) -> &'static str {
    match reason {
        _ if status == "protected" => "local_work",
        "worktree is locked; investigate and unlock explicitly" => "worktree_locked",
        _ if reason.starts_with("unsupported nested") => "nested_repository",
        _ if reason.starts_with("Git lock or operation in progress:") => "git_operation",
        _ if reason.contains("submodule") => "submodule",
        _ if reason.contains("timed out") => "timeout",
        _ => "inspection_or_removal",
    }
}

fn run_inner(args: &Args, json: bool) -> Result<u8, String> {
    use std::io::Write;
    let started = Instant::now();
    if args.reconcile.is_some() && args.paths.is_empty() {
        let value = serde_json::json!({"schema_version":2,"operation":"git.worktree.clean","status":"planned","apply":args.apply,"results":[],"note":"All unsuccessful targets are verified absent with no registration; no remaining deletion."});
        return Ok(if json {
            presentation::json(&value)
        } else {
            u8::from(
                writeln!(
                    std::io::stdout(),
                    "No remaining deletion: filesystem and registrations reconciled."
                )
                .is_err(),
            )
        });
    }
    let scope = args.scope.resolve(&args.paths)?;
    if args.remove_orphans && scope.has_symlink_roots {
        return Err("symlink roots cannot authorize orphan removal".into());
    }
    let cutoff = args
        .older_than
        .map(|age| {
            std::time::SystemTime::now()
                .checked_sub(age)
                .ok_or("age cutoff precedes supported clock range")
        })
        .transpose()?;
    let mut selected = select(&scope.roots, &scope, args.remove_orphans)?;
    let mut unselected = Vec::new();
    selected.candidates.retain(|c| {
        let keep = cutoff.is_none_or(|cutoff| c.age.older(cutoff));
        if !keep { unselected.push(serde_json::json!({"path":c.registration.path.to_string_lossy(),"path_bytes":presentation::path_bytes(&c.registration.path),"age":c.age.evidence(),"reason":if c.age.created.is_none(){"unknown creation time; not age-selected"}else{"creation timestamp is not strictly older than cutoff"}})); }
        keep
    });
    for candidate in &unselected {
        writeln!(
            std::io::stderr(),
            "Not selected: {} ({})",
            super::display(candidate["path"].as_str().unwrap_or("unknown")),
            candidate["reason"].as_str().unwrap_or("unknown")
        )
        .map_err(|e| e.to_string())?;
    }
    let mut orphan_plans = Vec::new();
    if args.remove_orphans {
        if !args.discard_all_local {
            return Err("--remove-orphans requires --discard-all-local: commit recovery is unavailable for missing registration metadata".into());
        }
        for path in selected.skipped.keys() {
            if scope.protected_target(path) {
                continue;
            }
            let metadata =
                fs::symlink_metadata(path).map_err(|e| format!("orphan metadata: {e}"))?;
            let stamp = crate::workspace::CreationStamp::from_metadata(Ok(metadata.clone()));
            if cutoff.is_some_and(|cutoff| !stamp.age.older(cutoff)) {
                continue;
            }
            orphan_plans.push(Orphan::from_metadata(path, metadata)?);
        }
    }
    if args.inventory {
        return inventory(args, &selected, &scope, &unselected, json);
    }
    if args.storage {
        for c in &mut selected.candidates {
            c.storage = Some(crate::storage::measure(&c.registration.path));
        }
    }
    let mut discard = BTreeSet::new();
    let mut discard_ignored = BTreeSet::new();
    let mut preserve_commits = BTreeSet::new();
    for (option, paths, approved) in [
        ("--discard-local", &args.discard_local, &mut discard),
        (
            "--preserve-commits",
            &args.preserve_commits,
            &mut preserve_commits,
        ),
        (
            "--discard-ignored",
            &args.discard_ignored,
            &mut discard_ignored,
        ),
    ] {
        for p in paths {
            let p = p
                .canonicalize()
                .map_err(|e| format!("{option} path {}: {e}", display(p)))?;
            if !selected.candidates.iter().any(|c| c.registration.path == p) {
                return Err(format!(
                    "{option} path is not a selected linked worktree: {}",
                    display(p)
                ));
            }
            approved.insert(p);
        }
    }
    if args.discard_all_local {
        discard.extend(
            selected
                .candidates
                .iter()
                .map(|c| c.registration.path.clone()),
        );
    }
    discover::report_skipped(&selected.skipped)?;
    if !json || !selected.candidates.is_empty() {
        let mut overview: Box<dyn Write> = if json {
            Box::new(std::io::stderr())
        } else {
            Box::new(std::io::stdout())
        };
        writeln!(overview,"Git worktree cleanup{}\n\nScope          {}\nWorktrees      {}\nProtected      {} main checkouts\nWorkers        {}\n",if args.apply {""}else{" preview"},if args.paths.is_empty(){".".to_owned()}else{args.paths.iter().map(|p| super::output::short(p)).collect::<Vec<_>>().join(" ")},selected.candidates.len(),selected.protected.len(),(args.jobs as usize).min(selected.candidates.len())).map_err(|e|e.to_string())?;
        if args.scope.scope.is_some()
            || !args.scope.exclude.is_empty()
            || !scope.exclusions.is_empty()
            || args.older_than.is_some()
        {
            writeln!(
                overview,
                "Effective roots {}\nExclusions      {}\n",
                scope
                    .roots
                    .iter()
                    .map(|p| super::output::short(p))
                    .collect::<Vec<_>>()
                    .join(" "),
                scope
                    .exclusions
                    .iter()
                    .map(|p| super::output::short(p))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
            .map_err(|e| e.to_string())?;
        }
        overview.flush().map_err(|e| e.to_string())?;
        drop(overview);
    }
    if !selected.candidates.is_empty() {
        writeln!(
            std::io::stderr(),
            "{} worktrees…",
            if args.apply {
                "Revalidating and removing"
            } else {
                "Inspecting"
            }
        )
        .map_err(|e| e.to_string())?;
    }
    let workers = (args.jobs as usize).min(selected.candidates.len());
    let mut repositories = BTreeMap::new();
    for candidate in &selected.candidates {
        repositories
            .entry(candidate.common.clone())
            .or_insert_with(|| {
                lock::acquire(&candidate.common).map(|lock| Repository {
                    lock,
                    recovery: Mutex::new(()),
                    registrations: RwLock::new(()),
                    active_removals: AtomicUsize::new(0),
                    mutation_epoch: AtomicUsize::new(0),
                })
            });
    }
    let mut history = if args.apply && (!selected.candidates.is_empty() || !orphan_plans.is_empty())
    {
        Some(crate::history::Run::begin(
            "git.worktree.clean",
            scope.evidence(),
            serde_json::json!({"discard_all_local":args.discard_all_local,"discard_operations":args.discard_operations,"strict":args.strict,"older_than_seconds":args.older_than.map(|d|d.as_secs()),"remove_orphans":args.remove_orphans,"storage":args.storage,"cutoff_unix_seconds":cutoff.and_then(|t|t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d|d.as_secs_f64()),"remote":crate::history::safe_name(&args.remote),"timeout_seconds":args.timeout,"jobs":args.jobs}),
            selected
                .candidates
                .iter()
                .map(|c| {
                    let mut target = crate::history::target_with_identity(
                        &c.registration.path,
                        &c.common,
                        c.identity,
                    );
                    target["head"] = serde_json::json!(c.registration.head);
                    target["age"] = c.age.evidence();
                    target["discard_local"] =
                        serde_json::json!(discard.contains(&c.registration.path));
                    target["discard_ignored"] = serde_json::json!(
                        !args.strict || discard_ignored.contains(&c.registration.path)
                    );
                    target["preserve_commits"] = serde_json::json!(
                        !args.strict || preserve_commits.contains(&c.registration.path)
                    );
                    target
                })
                .chain(orphan_plans.iter().map(|o| {
                    let mut target =
                        crate::history::target_with_identity(&o.path, &o.common, Some(o.identity));
                    target["orphan"] = serde_json::json!(true);
                    target["age"] = o.age.evidence();
                    target["commit_recovery"] =
                        serde_json::json!("unavailable_missing_registration");
                    target
                }))
                .collect(),
        )?)
    } else {
        None
    };
    let mut orphan_results = Vec::new();
    for orphan in orphan_plans {
        // A registered worktree of the same repository already holds its lock
        // for this invocation; a second descriptor would only block on it.
        let locked = repositories
            .get(&orphan.common)
            .is_some_and(|repository| repository.is_ok());
        let result = orphan.execute(args.apply, args.storage, &mut history, locked);
        if let Some(run) = &mut history {
            run.outcome(
                &orphan.path,
                result["status"].as_str().unwrap_or("unverified"),
                vec![],
                serde_json::Value::Null,
            )?;
        }
        writeln!(
            std::io::stderr(),
            "Orphan {}: {}; commit recovery unavailable",
            display(&orphan.path),
            result["status"]
        )
        .map_err(|e| e.to_string())?;
        orphan_results.push(result);
    }
    let mut progress = presentation::Progress::new(selected.candidates.len());
    let mut results = Vec::new();
    let mut result_order = Vec::new();
    let next = AtomicUsize::new(0);
    std::thread::scope(|threads| -> Result<(), String> {
        let next = &next;
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..workers {
            let tx = tx.clone();
            let selected = &selected;
            let repositories = &repositories;
            let discard = &discard;
            let discard_ignored = &discard_ignored;
            let preserve_commits = &preserve_commits;
            threads.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(candidate) = selected.candidates.get(index) else { break };
                    let path = &candidate.registration.path;
                    let started = Instant::now();
                    let timings = Timings::default();
                    let free_before=args.storage.then(||crate::storage::available(&candidate.primary)).flatten();
                    let action = match &repositories[&candidate.common] {
                        Ok(repository) => execute(args, candidate, discard.contains(path),
                            !args.strict || discard_ignored.contains(path),
                            !args.strict || preserve_commits.contains(path), repository, &timings),
                        Err(error) => Err(Failure::from(error.clone())),
                    };
                    let timing = serde_json::json!({"elapsed_seconds":started.elapsed().as_secs_f64(),
                        "inspection_seconds":timings.inspection.get(), "inspection_count":timings.inspections.get(),
                        "registration_revalidations":timings.registration_revalidations.get(),
                        "recovery_seconds":timings.recovery.get(), "removal_seconds":timings.removal.get()});
                    let mut storage=candidate.storage.clone();
                    if let Some(storage)=&mut storage {
                        let after=crate::storage::available(&candidate.primary);
                        storage["measured_free_space_change_bytes"]=serde_json::json!(free_before.zip(after).map(|(before,after)|after as i128-before as i128));
                        storage["measurement_note"]=serde_json::json!("Observed filesystem free-space change during this target; concurrent filesystem activity and APFS sharing prevent attributing exact reclamation.");
                    }
                    if tx.send((index, action, timing, storage)).is_err() { break }
                }
            });
        }
        drop(tx);
        let outcome = (|| -> Result<(), String> {
            for _ in 0..selected.candidates.len() {
                let (index, action, timing, storage) = loop {
                    progress.update(
                        results.len(),
                        workers.min(selected.candidates.len() - results.len()),
                    )?;
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(result) => break result,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(error) => {
                            return Err(format!("cleanup worker reporting failed: {error}"))
                        }
                    }
                };
                let candidate = &selected.candidates[index];
                let path = &candidate.registration.path;
                let metadata = action.as_ref().map(Some).unwrap_or_else(|e| e.evidence.as_deref()).map(|snapshot| {
            let restore = snapshot.recovery_ref.as_ref().map(|recovery| {
                [OsString::from("git"), OsString::from("-C"), candidate.primary.as_os_str().to_owned(), OsString::from("worktree"), OsString::from("add"), OsString::from("--detach"), path.as_os_str().to_owned(), OsString::from(recovery)]
                    .iter().map(|arg| shell_arg(arg)).collect::<Vec<_>>().join(" ")
            });
            serde_json::json!({
                "head":snapshot.head,
                "local_data":local_data(&snapshot.status,&snapshot.flags),
                "remote":args.remote,
                "publication":if snapshot.recovery_ref.is_some(){"not_checked_local_recovery"}else{"verified"},
                "recovery_ref":snapshot.recovery_ref,
                "recovery_saved":snapshot.recovery_saved,
                "operation_metadata":snapshot.operations.iter().map(|(p,_)|p.to_string_lossy()).collect::<Vec<_>>(),
                "operation_recovery_refs":snapshot.operation_commits.iter().map(|oid|format!("refs/workctl/cleanup/{oid}")).collect::<Vec<_>>(),
                "restore_command":restore
            })
        });
                let (status, reason) = match action {
                    Ok(_) => (
                        if args.apply {
                            "removed"
                        } else {
                            "would remove"
                        },
                        None,
                    ),
                    Err(e) => {
                        let protected = !args.strict
                            && e.status == "blocked"
                            && e.reason.starts_with("local data (");
                        (
                            if runtime::cancelled() && e.status == "blocked" {
                                "interrupted"
                            } else if protected {
                                "protected"
                            } else {
                                e.status
                            },
                            Some(if protected {
                                e.reason.replacen(
                                    " requires --discard-local PATH",
                                    "; local work left in place",
                                    1,
                                )
                            } else {
                                e.reason
                            }),
                        )
                    }
                };
                if let Some(run) = &mut history {
                    let refs = metadata
                        .as_ref()
                        .map(|m| {
                            m["recovery_ref"]
                                .as_str()
                                .map(str::to_owned)
                                .into_iter()
                                .chain(
                                    m["operation_recovery_refs"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .filter_map(|r| r.as_str().map(str::to_owned)),
                                )
                                .collect()
                        })
                        .unwrap_or_default();
                    let outcome = reason
                        .as_deref()
                        .map(|reason| serde_json::json!({"kind": blocker_kind(status, reason)}))
                        .unwrap_or(serde_json::Value::Null);
                    run.outcome(path, status, refs, outcome)?;
                }
                let next = next_step(
                    args,
                    path,
                    status,
                    reason.as_deref(),
                    (discard.contains(path), discard_ignored.contains(path)),
                    &scope.exclusions,
                    json,
                );
                let mut detail = format!(
                    "  {}: {}{}",
                    presentation::status(status, reason.is_some() && status != "protected", json),
                    display(path),
                    reason
                        .as_ref()
                        .map(|e| e
                            .lines()
                            .map(|line| format!("\n    {}", display(line)))
                            .collect::<String>())
                        .unwrap_or_default()
                );
                detail.push_str(&format!(
                    "\n    Creation time: {} ({})",
                    candidate.age.evidence()["created_unix_seconds"],
                    candidate.age.evidence()["source"]
                        .as_str()
                        .unwrap_or("unknown")
                ));
                if let Some(storage) = &storage {
                    detail.push_str(&format!("\n    Allocated: {} bytes; estimated reclaimable: {} bytes; measured free-space change: {} bytes; scan {}",storage["allocated_bytes"],storage["estimated_reclaimable_bytes"],storage["measured_free_space_change_bytes"],if storage["complete"]==true {"complete"}else{"incomplete"}));
                    if let Some(errors) = storage["errors"].as_array() {
                        for error in errors {
                            detail.push_str(&format!(
                                "\n    Storage error: {}",
                                display(error.as_str().unwrap_or("unknown"))
                            ));
                        }
                    }
                }
                if let Some(evidence) = &metadata {
                    if let Some(recovery) = evidence["recovery_ref"].as_str() {
                        detail.push_str(&format!(
                            "\n    {}: {recovery}",
                            if evidence["recovery_saved"] == true {
                                "Recovery ref saved"
                            } else {
                                "Recovery ref planned"
                            }
                        ));
                    } else if evidence["publication"] == "verified" {
                        detail.push_str(&format!(
                            "\n    Remote publication verified: {}",
                            display(&args.remote)
                        ));
                    }
                    detail.push_str(&format!(
                        "\n    Local files: {}",
                        evidence["local_data"].as_str().unwrap_or("unknown")
                    ));
                    if status == "would remove" {
                        detail.push_str(if discard.contains(path) {
                            "\n    Discard approved: tracked changes, untracked files, and ignored files"
                        } else if !args.strict || discard_ignored.contains(path) {
                            "\n    Ignored files will be removed; tracked changes and untracked files stay protected"
                        } else {
                            "\n    Tracked changes, untracked files, and ignored files stay protected"
                        });
                    }
                }
                if args.verbose {
                    detail.push_str(&format!("\n    Timing: inspection {:.2}s ({} scans), recovery {:.2}s, removal {:.2}s",
                timing["inspection_seconds"].as_f64().unwrap_or(0.0), timing["inspection_count"],
                timing["recovery_seconds"].as_f64().unwrap_or(0.0), timing["removal_seconds"].as_f64().unwrap_or(0.0)));
                    if let Some(restore) = metadata
                        .as_ref()
                        .and_then(|e| e["restore_command"].as_str())
                    {
                        detail.push_str(&format!("\n    Restore committed files: {restore}"));
                    }
                }
                if let Some(next) = &next {
                    detail.push_str(&format!(
                        "\n    Next: {}",
                        next["command"]
                            .as_str()
                            .ok_or("invalid next-step command")?
                    ));
                }
                // Permanent rows preserve full deletion paths and block reasons.
                if json {
                    progress.message(&detail)?;
                }
                if !json {
                    progress.result(&detail)?;
                }
                results.push(serde_json::json!({"path":path.to_string_lossy(),"path_bytes":presentation::path_bytes(path),"age":candidate.age.evidence(),"storage":storage,"status":status,"reason":reason,"discard_local":discard.contains(path),"discard_ignored":!args.strict || discard_ignored.contains(path),"preserve_commits":!args.strict || preserve_commits.contains(path),"evidence":metadata,"next_step":next,"timing":timing}));
                result_order.push(index);
            }
            Ok(())
        })();
        if outcome.is_err() {
            runtime::cancel();
        }
        outcome
    })?;
    let mut ordered = result_order.into_iter().zip(results).collect::<Vec<_>>();
    ordered.sort_by_key(|(index, _)| *index);
    let mut results = ordered
        .into_iter()
        .map(|(_, result)| result)
        .collect::<Vec<_>>();
    results.extend(orphan_results);
    progress.finish();
    let removed = results.iter().filter(|r| r["status"] == "removed").count();
    let would_remove = results
        .iter()
        .filter(|r| r["status"] == "would remove")
        .count();
    let protected_worktrees = results
        .iter()
        .filter(|r| r["status"] == "protected")
        .count();
    let blocked = results.iter().filter(|r| r["status"] == "blocked").count();
    let interrupted = results
        .iter()
        .filter(|r| r["status"] == "interrupted")
        .count();
    let failed = results.iter().filter(|r| r["status"] == "failed").count();
    let unverified = results
        .iter()
        .filter(|r| r["status"] == "unverified")
        .count();
    let errors = results
        .iter()
        .filter(|r| {
            matches!(r["status"].as_str(), Some("failed" | "unverified"))
                || (r["status"] == "removed" && !r["reason"].is_null())
        })
        .count();
    let code = if runtime::interrupted() {
        130
    } else {
        u8::from(blocked > 0 || errors > 0 || interrupted > 0)
    };
    let status = if code == 130 {
        "interrupted"
    } else if errors > 0 {
        "failed"
    } else if code != 0 {
        "blocked"
    } else if args.apply {
        "completed"
    } else {
        "planned"
    };
    if let Some(run) = &mut history {
        run.finish(status)?;
    }
    if json {
        if presentation::json(
            &serde_json::json!({"schema_version":2,"operation":"git.worktree.clean","run_id":history.as_ref().map(|r|&r.id),"status":status,"apply":args.apply,"policy":if args.strict {"strict"}else{"pragmatic"},"scope":if args.scope.scope.is_some(){presentation::paths(&scope.roots)}else if args.paths.is_empty(){vec![".".to_owned()]}else{presentation::paths(&args.paths)},"selection":scope.evidence(),"cutoff_unix_seconds":cutoff.and_then(|t|t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d|d.as_secs_f64()),"not_selected":unselected,"protected":presentation::paths(&selected.protected),"skipped":discover::skipped_json(&selected.skipped),"results":results,"summary":{"skipped":selected.skipped.len(),"removed":removed,"would_remove":would_remove,"protected_worktrees":protected_worktrees,"workers":workers,"blocked":blocked,"failed":failed,"unverified":unverified,"errors":errors,"interrupted":interrupted,"elapsed_seconds":started.elapsed().as_secs_f64()}}),
        ) != 0
        {
            return Ok(1);
        }
    } else {
        let outcome = if code == 130 {
            "Interrupted"
        } else if errors > 0 {
            "Completed with errors"
        } else if code != 0 {
            "Completed with blockers"
        } else if args.apply {
            "Completed"
        } else {
            "Removal plan"
        };
        let mut out = std::io::stdout().lock();
        writeln!(
            out,
            "{}{}\n  {} {}",
            if selected.candidates.is_empty() {
                ""
            } else {
                "\n"
            },
            presentation::status(outcome, code != 0, false),
            if args.apply { removed } else { would_remove },
            if args.apply {
                "removed"
            } else {
                "would remove"
            }
        )
        .map_err(|e| e.to_string())?;
        if protected_worktrees > 0 {
            writeln!(
                out,
                "  {protected_worktrees} protected (local work left in place)"
            )
            .map_err(|e| e.to_string())?;
        }
        if blocked > 0 || args.strict || errors > 0 {
            writeln!(out, "  {blocked} blocked").map_err(|e| e.to_string())?;
        }
        if errors > 0 {
            writeln!(
                out,
                "  {failed} failed\n  {unverified} unverified\n  {errors} errors"
            )
            .map_err(|e| e.to_string())?;
        }
        if interrupted > 0 {
            writeln!(out, "  {interrupted} interrupted").map_err(|e| e.to_string())?;
        }
        writeln!(
            out,
            "  Elapsed {}",
            presentation::duration(started.elapsed())
        )
        .map_err(|e| e.to_string())?;
        if !args.apply && !selected.candidates.is_empty() {
            writeln!(out, "\nPreview only; nothing removed. Apply rechecks current state and may protect newly changed worktrees.").map_err(|e| e.to_string())?;
        }
        if results.iter().any(|result| {
            result["next_step"]["action"] == "preview_ignored_removal"
                || result["next_step"]["action"] == "inspect_local_data"
        }) {
            writeln!(out, "For protected worktrees, inspect local files before deciding whether to discard them.").map_err(|e| e.to_string())?;
        }
    }
    Ok(code)
}

fn operation_commit_ids(operations: &[(PathBuf, Vec<u8>)]) -> Result<Vec<String>, String> {
    let mut commits = BTreeSet::new();
    for (path, bytes) in operations {
        let name = path.file_name().and_then(|s| s.to_str());
        let list = matches!(name, Some("rewritten-list" | "rewritten-pending"));
        if !list
            && !matches!(
                name,
                Some(
                    "MERGE_HEAD"
                        | "ORIG_HEAD"
                        | "REBASE_HEAD"
                        | "MERGE_AUTOSTASH"
                        | "orig-head"
                        | "onto"
                        | "stopped-sha"
                        | "amend"
                        | "original-commit"
                        | "autostash"
                        | "abort-safety"
                        | "squash-onto"
                )
            )
        {
            continue;
        }
        let text =
            std::str::from_utf8(bytes).map_err(|_| "unsupported operation commit metadata")?;
        if !list && text.trim().is_empty() {
            return Err("empty operation commit metadata; refusing discard".into());
        }
        for oid in text.split_whitespace() {
            if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("malformed operation commit; refusing discard".into());
            }
            commits.insert(oid.to_owned());
        }
    }
    Ok(commits.into_iter().collect())
}

// Operation metadata can be abandoned, but process locks never become stale by age.
fn operation_state(
    own: &Path,
    common: &Path,
    discard: bool,
) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    let mut result = Vec::new();
    for directory in [own, common] {
        for marker in [
            "index.lock",
            "HEAD.lock",
            "packed-refs.lock",
            "shallow.lock",
            "config.lock",
        ] {
            if git::exists(&directory.join(marker))? {
                return Err(format!("Git lock or operation in progress: {marker}"));
            }
        }
        for unsupported in ["CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG", "sequencer"] {
            if git::exists(&directory.join(unsupported))? {
                return Err(format!(
                    "unsupported Git operation in progress: {unsupported}"
                ));
            }
        }
        for name in ["MERGE_HEAD", "rebase-merge", "rebase-apply"] {
            let root = directory.join(name);
            if !git::exists(&root)? {
                continue;
            }
            if directory != own || !discard {
                return Err(format!("Git operation in progress: {name}; selected worktree operations require --discard-operations independently of local-data discard"));
            }
            if name.starts_with("rebase-") {
                for required in ["orig-head", "onto"] {
                    if !root.join(required).is_file() {
                        return Err("incomplete rebase metadata; refusing operation discard".into());
                    }
                }
            }
            for entry in walkdir::WalkDir::new(&root).follow_links(false) {
                let entry = entry.map_err(|e| e.to_string())?;
                let m = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
                if entry.file_name().as_encoded_bytes().ends_with(b".lock") {
                    return Err("Git operation contains a process lock; refusing removal".into());
                }
                if m.is_dir() {
                    continue;
                }
                if !m.is_file() || m.len() > 1_048_576 {
                    return Err("unsupported operation metadata type or size".into());
                }
                result.push((
                    entry
                        .path()
                        .strip_prefix(own)
                        .map_err(|e| e.to_string())?
                        .to_owned(),
                    fs::read(entry.path()).map_err(|e| e.to_string())?,
                ));
            }
        }
    }
    if !result.is_empty() {
        for name in ["ORIG_HEAD", "REBASE_HEAD", "MERGE_AUTOSTASH"] {
            let p = own.join(name);
            if git::exists(&p)? {
                let m = fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
                if !m.is_file() || m.len() > 1024 {
                    return Err("unsupported operation recovery metadata".into());
                }
                result.push((PathBuf::from(name), fs::read(p).map_err(|e| e.to_string())?));
            }
        }
    }
    result.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(result)
}

#[derive(Debug, clap::Args)]
pub(crate) struct InventoryArgs {
    /// Checkout, linked worktree, or container directories (default: current directory)
    #[arg(value_name="PATH", value_hint=clap::ValueHint::DirPath)]
    paths: Vec<PathBuf>,
    #[command(flatten)]
    scope: crate::workspace::ScopeArgs,
    /// Select directory creation timestamps strictly older than this duration
    #[arg(long,value_parser=crate::workspace::duration)]
    older_than: Option<Duration>,
    /// Measure allocation estimates without following symlinks (30-second scan bound per target)
    #[arg(long)]
    storage: bool,
}
pub(crate) fn inventory_run(args: InventoryArgs, json: bool) -> u8 {
    run(
        Args {
            paths: args.paths,
            scope: args.scope,
            older_than: args.older_than,
            storage: args.storage,
            inventory: true,
            apply: false,
            discard_local: vec![],
            discard_ignored: vec![],
            discard_all_local: false,
            discard_operations: false,
            remove_orphans: false,
            reconcile: None,
            strict: false,
            preserve_commits: vec![],
            remote: "origin".into(),
            timeout: 300,
            jobs: 4,
            verbose: false,
        },
        json,
    )
}

fn inventory(
    args: &Args,
    selected: &Selection,
    scope: &crate::workspace::Resolved,
    unselected: &[serde_json::Value],
    json: bool,
) -> Result<u8, String> {
    let mut results = Vec::new();
    for c in &selected.candidates {
        let path = &c.registration.path;
        let probe = || -> Result<serde_json::Value, String> {
            let head = String::from_utf8(git::probe(path, &["rev-parse", "--verify", "HEAD"])?)
                .map_err(|_| "non-UTF-8 HEAD")?
                .trim()
                .to_owned();
            let branch =
                String::from_utf8(git::probe(path, &["rev-parse", "--abbrev-ref", "HEAD"])?)
                    .map_err(|_| "non-UTF-8 branch")?
                    .trim()
                    .to_owned();
            let status = git::probe(
                path,
                &[
                    "--no-optional-locks",
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--untracked-files=all",
                    "--ignored=matching",
                ],
            )?;
            let flags = git::probe(path, &["ls-files", "-v", "-z"])?;
            let own = git::path_output(&git::probe(path, &["rev-parse", "--absolute-git-dir"])?);
            let state = operation_state(&own, &c.common, false).err();
            Ok(
                serde_json::json!({"head":head,"branch":branch,"local_data":local_data(&status,&flags),"operation_state":state,"local_changes":status.split(|b|*b==0).any(|e|!e.is_empty()&&!e.starts_with(b"!! ")),"locked":c.registration.locked,"complete":true}),
            )
        };
        let (state, reason) = match probe() {
            Ok(state) => (state, None),
            Err(e) => (serde_json::json!({"complete":false}), Some(e)),
        };
        let protection = if let Some(reason) = &reason {
            Some(reason.clone())
        } else if c.registration.locked {
            Some("worktree locked".into())
        } else if state["local_changes"] == true {
            Some("local work protected unless explicitly discarded".into())
        } else {
            state["operation_state"].as_str().map(str::to_owned)
        };
        results.push(serde_json::json!({"path":path.to_string_lossy(),"path_bytes":presentation::path_bytes(path),"primary":c.primary.to_string_lossy(),"primary_bytes":presentation::path_bytes(&c.primary),"common":c.common.to_string_lossy(),"common_bytes":presentation::path_bytes(&c.common),"age":c.age.evidence(),"state":state,"protection_reason":protection,"error":reason,"orphan":false,"storage":if args.storage {Some(crate::storage::measure(path))}else{None}}));
    }
    let incomplete = results
        .iter()
        .any(|r| r["state"]["complete"] != true || r["storage"]["complete"] == false);
    let primary_inventory = selected.protected.iter().map(|p| {
        let inspect = (|| -> Result<serde_json::Value,String> {
            let status=git::probe(p,&["--no-optional-locks","status","--porcelain=v1","-z","--untracked-files=all","--ignored=matching"])?;
            let flags=git::probe(p,&["ls-files","-v","-z"])?;
            let text=|args:&[&str]| -> Result<String,String> {String::from_utf8(git::probe(p,args)?).map(|s|s.trim_end_matches('\n').to_owned()).map_err(|_|"non-UTF-8 reference".into())};
            let head=text(&["rev-parse","--verify","HEAD"])?;
            let branch=text(&["rev-parse","--abbrev-ref","HEAD"])?;
            let common=git::path_output(&git::probe(p,&["rev-parse","--path-format=absolute","--git-common-dir"])?);
            Ok(serde_json::json!({"head":head,"branch":branch,"common":common.to_string_lossy(),"common_bytes":presentation::path_bytes(&common),"local_data":local_data(&status,&flags),"operation_state":operation_state(&common,&common,false).err(),"complete":true}))
        })();
        let state=inspect.unwrap_or_else(|e|serde_json::json!({"complete":false,"error":e}));
        serde_json::json!({"path":p.to_string_lossy(),"path_bytes":presentation::path_bytes(p),"age":crate::workspace::Age::read(p).evidence(),"protection_reason":"primary checkout is never cleanup eligible","state":state,"orphan":false,"storage":if args.storage {Some(crate::storage::measure(p))}else{None}})
    }).collect::<Vec<_>>();
    let incomplete = incomplete
        || primary_inventory
            .iter()
            .any(|r| r["state"]["complete"] != true || r["storage"]["complete"] == false);
    let orphans=selected.skipped.iter().map(|(path,reason)|serde_json::json!({"path":path.to_string_lossy(),"path_bytes":presentation::path_bytes(path),"age":crate::workspace::Age::read(path).evidence(),"orphan":true,"protection_reason":reason,"local_changes":"unknown_missing_registration","commit_recovery":"unavailable_missing_registration","storage":if args.storage {Some(crate::storage::measure(path))}else{None}})).collect::<Vec<_>>();
    let incomplete = incomplete || orphans.iter().any(|r| r["storage"]["complete"] == false);
    let result = serde_json::json!({"schema_version":1,"operation":"git.worktree.inventory","status":if incomplete {"incomplete"}else{"completed"},"selection":scope.evidence(),"results":results,"primary_checkouts":presentation::paths(&selected.protected),"primary_inventory":primary_inventory,"orphans":orphans,"not_selected":unselected});
    if json {
        if presentation::json(&result) != 0 {
            return Ok(1);
        }
    } else {
        writeln!(
            std::io::stdout(),
            "{}",
            presentation::safe_text(
                &serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
            )
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(if runtime::interrupted() {
        130
    } else {
        u8::from(incomplete)
    })
}

fn reconcile_paths(id: &str, allow_orphans: bool) -> Result<Vec<PathBuf>, String> {
    let prior = crate::history::read(id)?;
    if prior["operation"] != "git.worktree.clean" {
        return Err("--reconcile requires a cleanup run".into());
    }
    let mut paths = Vec::new();
    for target in prior["targets"]
        .as_array()
        .ok_or("invalid history targets")?
        .iter()
        .filter(|t| crate::history::unsuccessful(t))
    {
        if !target["evidence"]["quarantine_bytes"].is_null() {
            let quarantine = crate::history::path(&target["evidence"], "quarantine_bytes")?;
            if git::exists(&quarantine)? {
                return Err(format!("orphan quarantine remains at {}; inspect and recover explicitly before any further cleanup",display(quarantine)));
            }
        }
        let path = crate::history::path(target, "path_bytes")?;
        let common = crate::history::path(target, "common_bytes")?;
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                crate::history::verify_identity(target)?;
                if allow_orphans && target["orphan"] == true {
                    let current = Orphan::inspect(&path)?;
                    if current.common != common {
                        return Err("orphan reconciliation repository changed".into());
                    }
                    paths.push(path);
                    continue;
                }
                let (repo, linked) = discover::repository(&path)?
                    .ok_or("reconciliation target is no longer a repository")?;
                if !linked || repo.path != path || repo.common != common {
                    return Err("cleanup reconciliation ownership changed".into());
                }
                paths.push(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let registrations = list(&common)?;
                if registrations.iter().any(|r| r.path == path) {
                    return Err("cleanup reconciliation found absent files with remaining registration; inspect metadata explicitly".into());
                }
                writeln!(
                    std::io::stderr(),
                    "Reconciled absent target: {}",
                    display(path)
                )
                .map_err(|e| e.to_string())?;
            }
            Err(e) => return Err(format!("cannot reconcile target: {e}")),
        }
    }
    Ok(paths)
}

struct Orphan {
    age: crate::workspace::Age,
    path: PathBuf,
    common: PathBuf,
    registration: PathBuf,
    identity: (u64, u64),
    marker: Vec<u8>,
}
impl Orphan {
    fn inspect(path: &Path) -> Result<Self, String> {
        Self::from_metadata(path, fs::symlink_metadata(path).map_err(|e| e.to_string())?)
    }
    fn from_metadata(path: &Path, metadata: fs::Metadata) -> Result<Self, String> {
        if !metadata.is_dir() || path.canonicalize().map_err(|e| e.to_string())? != path {
            return Err("orphan is a symlink or noncanonical directory".into());
        }
        let registration = discover::gitfile_target(path)?
            .ok_or("orphan marker is malformed or not a regular gitfile")?;
        if registration.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        }) {
            return Err("orphan marker must name normalized absolute metadata; relative or ambiguous ownership remains blocked".into());
        }
        if discover::orphan_reason(&registration)?.is_none() {
            return Err(
                "orphan common repository or missing registration cannot be verified".into(),
            );
        }
        let common = registration
            .parent()
            .and_then(|p| p.parent())
            .ok_or("orphan common repository missing")?
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let registrations = list(&common)?;
        if registrations
            .iter()
            .any(|r| r.path == path || r.path.starts_with(path))
            || common.starts_with(path)
        {
            return Err("orphan overlaps a registered worktree or Git metadata".into());
        }
        let marker = fs::read(path.join(".git")).map_err(|e| e.to_string())?;
        orphan_topology(path)?;
        let identity = (metadata.dev(), metadata.ino());
        let age = crate::workspace::CreationStamp::from_metadata(Ok(metadata)).age;
        Ok(Self {
            age,
            path: path.to_owned(),
            common,
            registration,
            identity,
            marker,
        })
    }
    fn execute(
        &self,
        apply: bool,
        storage: bool,
        history: &mut Option<crate::history::Run>,
        locked: bool,
    ) -> serde_json::Value {
        let mut measured = storage.then(|| crate::storage::measure(&self.path));
        let free_before = storage
            .then(|| crate::storage::available(&self.common))
            .flatten();
        let age = self.age.evidence();
        let mut removal_attempted = false;
        let outcome = (|| -> Result<(), String> {
            let _lock = if locked {
                None
            } else {
                Some(lock::acquire(&self.common)?)
            };
            operation_state(&self.common, &self.common, false)?;
            let fresh = Self::inspect(&self.path)?;
            if fresh.common != self.common
                || fresh.registration != self.registration
                || fresh.identity != self.identity
                || fresh.marker != self.marker
            {
                return Err(
                    "orphan identity, marker, or ownership changed; no deletion authorized".into(),
                );
            }
            if !apply {
                return Ok(());
            }
            if runtime::cancelled() {
                return Err("interrupted before orphan removal".into());
            }
            // Rename into a private sibling first, so a replacement at the old path
            // cannot be traversed by recursive removal. Reverify after the rename.
            let quarantine = tempfile::Builder::new()
                .prefix(".workctl-orphan-")
                .tempdir_in(self.path.parent().ok_or("orphan has no parent")?)
                .map_err(|e| e.to_string())?;
            let moved = quarantine.path().join("target");
            if let Some(run) = history {
                run.evidence(&self.path,serde_json::json!({"quarantine_bytes":presentation::path_bytes(quarantine.path())}))?;
            }
            removal_attempted = true;
            fs::rename(&self.path, &moved).map_err(|e| e.to_string())?;
            // Keep uncertain data on disk even when verification or interruption fails.
            let quarantine = quarantine.keep();
            let verify = (|| -> Result<(), String> {
                let m = fs::symlink_metadata(&moved).map_err(|e| e.to_string())?;
                if !m.is_dir()
                    || (m.dev(), m.ino()) != self.identity
                    || fs::read(moved.join(".git")).map_err(|e| e.to_string())? != self.marker
                    || git::exists(&self.registration)?
                {
                    return Err("orphan changed while quarantining; refusing deletion".into());
                }
                orphan_topology(&moved)?;
                operation_state(&self.common, &self.common, false)?;
                if runtime::cancelled() {
                    return Err("interrupted before quarantined removal".into());
                }
                fs::remove_dir_all(&moved).map_err(|e| e.to_string())?;
                if git::exists(&self.path)?
                    || git::exists(&moved)?
                    || git::exists(&self.registration)?
                    || list(&self.common)?.iter().any(|r| r.path == self.path)
                {
                    return Err(
                        "orphan removal did not verify; directory or registration remains".into(),
                    );
                }
                fs::remove_dir(&quarantine).map_err(|e| e.to_string())?;
                Ok(())
            })();
            verify.map_err(|e| {
                format!(
                    "{e}; inspect quarantine {} before any further removal",
                    display(quarantine)
                )
            })
        })();
        if let Some(measured) = &mut measured {
            measured["measured_free_space_change_bytes"] = serde_json::json!(free_before
                .zip(crate::storage::available(&self.common))
                .map(|(before, after)| after as i128 - before as i128));
        }
        let (status, error) = match outcome {
            Ok(()) => (if apply { "removed" } else { "would remove" }, None),
            Err(e) => (
                if removal_attempted {
                    "unverified"
                } else if runtime::cancelled() {
                    "interrupted"
                } else {
                    "blocked"
                },
                Some(e),
            ),
        };
        serde_json::json!({"path":self.path.to_string_lossy(),"path_bytes":presentation::path_bytes(&self.path),"status":status,"reason":error,"orphan":true,"commit_recovery":"unavailable_missing_registration","age":age,"storage":measured})
    }
}
fn orphan_topology(path: &Path) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    for entry in walkdir::WalkDir::new(path).follow_links(false) {
        if runtime::cancelled() || Instant::now() >= deadline {
            return Err("orphan topology scan interrupted or timed out".into());
        }
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_name() == ".git" && entry.depth() != 1 {
            return Err("orphan contains a nested repository; refusing removal".into());
        }
        if entry.file_name() == ".gitmodules" {
            return Err(
                "orphan has unsupported submodule state; commit recovery unavailable".into(),
            );
        }
        if entry.file_type().is_dir()
            && entry.path().join("HEAD").is_file()
            && entry.path().join("objects").is_dir()
        {
            return Err("orphan contains a nested bare repository".into());
        }
    }
    Ok(())
}
