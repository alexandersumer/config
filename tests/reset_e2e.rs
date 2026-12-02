//! Network E2E: standalone CLI, installed Git, real git-daemon, and persisted state.
mod common;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::net::TcpListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct Runtime {
    temp: Option<TempDir>,
    daemon: Option<Child>,
    binary: PathBuf,
    artifacts: PathBuf,
}
impl Runtime {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("create E2E workspace");
        let binary = temp.path().join("workctl");
        fs::copy(env!("CARGO_BIN_EXE_workctl"), &binary).expect("copy standalone executable");
        let artifacts = temp.path().join("artifacts");
        fs::create_dir(&artifacts).unwrap();
        Self {
            temp: Some(temp),
            daemon: None,
            binary,
            artifacts,
        }
    }
    fn root(&self) -> &Path {
        self.temp.as_ref().unwrap().path()
    }
    fn command(&self, path: &Path, program: impl AsRef<Path>) -> Command {
        let mut cmd = Command::new(program.as_ref());
        cmd.current_dir(path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "E2E")
            .env("GIT_AUTHOR_EMAIL", "e2e@example.com")
            .env("GIT_COMMITTER_NAME", "E2E")
            .env("GIT_COMMITTER_EMAIL", "e2e@example.com")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("NO_COLOR", "1")
            .env("TMPDIR", &self.artifacts)
            .env("WORKCTL_STATE_DIR", self.root().join("history"))
            .stdin(Stdio::null());
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_CONFIG_COUNT",
        ] {
            cmd.env_remove(name);
        }
        cmd
    }
    fn run(&self, mut cmd: Command) -> Output {
        let mut transcript = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.artifacts.join("commands.log"))
            .unwrap();
        writeln!(transcript, "Command: {cmd:?}").unwrap();
        let out = tempfile::tempfile().unwrap();
        let err = tempfile::tempfile().unwrap();
        cmd.stdout(out.try_clone().unwrap())
            .stderr(err.try_clone().unwrap())
            .process_group(0);
        let mut child = cmd
            .spawn()
            .expect("required E2E executable must be available");
        let deadline = Instant::now() + common::time(20);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.wait();
                panic!("E2E command deadline exceeded: {cmd:?}");
            }
            thread::sleep(Duration::from_millis(10));
        };
        // The command is reaped before its group is cleaned, as in the product.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        use std::io::{Read, Seek};
        let mut out = out;
        let mut err = err;
        out.rewind().unwrap();
        err.rewind().unwrap();
        let mut stdout = vec![];
        let mut stderr = vec![];
        out.read_to_end(&mut stdout).unwrap();
        err.read_to_end(&mut stderr).unwrap();
        writeln!(
            transcript,
            "Exit: {status}\n{}{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        )
        .unwrap();
        Output {
            status,
            stdout,
            stderr,
        }
    }
    fn git(&self, path: &Path, args: &[&str]) -> String {
        let mut cmd = self.command(path, "git");
        cmd.args(args);
        let out = self.run(cmd);
        assert!(out.status.success(), "git {args:?}: {}", text(&out));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }
    fn reset(&self, path: &Path, args: &[&str], code: i32) -> Output {
        let mut cmd = self.command(path, &self.binary);
        cmd.args(["git", "reset", "--keep-logs"]).args(args);
        let out = self.run(cmd);
        assert_eq!(out.status.code(), Some(code), "{}", text(&out));
        out
    }
    fn cleanup(&self, args: &[&str], code: i32) -> serde_json::Value {
        self.cleanup_with_policy(args, code, true)
    }
    fn cleanup_with_policy(&self, args: &[&str], code: i32, strict: bool) -> serde_json::Value {
        let mut cmd = self.command(self.root(), &self.binary);
        cmd.args(["git", "worktree", "clean", "--json"]);
        if strict {
            cmd.arg("--strict");
        }
        cmd.args(args);
        let out = self.run(cmd);
        assert_eq!(out.status.code(), Some(code), "{}", text(&out));
        assert!(
            !out.stdout.contains(&0x1b),
            "JSON must not contain terminal decoration"
        );
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["schema_version"], 2);
        result
    }
    fn serve(&mut self, origin: &Path) -> String {
        let deadline = Instant::now() + common::time(10);
        'bind: for _ in 0..5 {
            let port = TcpListener::bind("127.0.0.1:0")
                .expect("loopback networking required")
                .local_addr()
                .unwrap()
                .port();
            let log_path = self.artifacts.join("git-daemon.log");
            let log = File::create(&log_path).unwrap();
            let mut cmd = self.command(self.root(), "git");
            cmd.args([
                "daemon",
                "--verbose",
                "--export-all",
                "--strict-paths",
                "--listen=127.0.0.1",
            ])
            .arg(format!("--port={port}"))
            .arg(format!("--base-path={}", self.root().display()))
            .arg(origin)
            .env("LC_ALL", "C")
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .process_group(0);
            self.daemon = Some(cmd.spawn().expect("git daemon is required, not optional"));
            let url = format!("git://127.0.0.1:{port}/origin.git");
            loop {
                let exited = self.daemon.as_mut().unwrap().try_wait().unwrap();
                let log = fs::read_to_string(&log_path).unwrap();
                if let Some(status) = exited {
                    self.daemon.take();
                    if log.contains("Address already in use") && Instant::now() < deadline {
                        continue 'bind;
                    }
                    panic!("Git daemon exited ({status}): {log}");
                }
                // Wait for this daemon to bind before accepting a protocol response.
                if log.contains("Ready to rumble") {
                    let mut cmd = self.command(self.root(), "git");
                    cmd.args(["ls-remote", "--symref", &url, "HEAD"]);
                    let out = self.run(cmd);
                    assert!(
                        out.status.success(),
                        "Git protocol readiness failed: {}",
                        text(&out)
                    );
                    assert!(text(&out).contains("ref: refs/heads/trunk\tHEAD"));
                    return url;
                }
                assert!(
                    Instant::now() < deadline,
                    "Git daemon did not become ready: {log}"
                );
                thread::sleep(Duration::from_millis(20));
            }
        }
        panic!("Could not bind a Git daemon after five attempts");
    }
}

#[test]
fn vacant_partial_clone_initializes_with_verified_checkout_objects() {
    let mut rt = Runtime::new();
    let seed = rt.root().join("seed");
    rt.git(rt.root(), &["init", "-b", "trunk", path(&seed)]);
    fs::write(seed.join("file"), "base").unwrap();
    rt.git(&seed, &["add", "file"]);
    rt.git(&seed, &["commit", "-m", "base"]);
    let base = rt.git(&seed, &["rev-parse", "HEAD"]);
    rt.git(&seed, &["switch", "-c", "review"]);
    fs::write(seed.join("file"), "review").unwrap();
    rt.git(&seed, &["commit", "-am", "review"]);
    let review = rt.git(&seed, &["rev-parse", "HEAD"]);
    rt.git(&seed, &["switch", "trunk"]);
    let origin = rt.root().join("origin.git");
    rt.git(rt.root(), &["clone", "--bare", path(&seed), path(&origin)]);
    rt.git(&origin, &["config", "uploadpack.allowFilter", "true"]);
    rt.git(
        &origin,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    let url = rt.serve(&origin);
    let vacant = rt.root().join("vacant");
    rt.git(
        rt.root(),
        &[
            "clone",
            "--filter=blob:none",
            "--no-checkout",
            &url,
            path(&vacant),
        ],
    );
    rt.git(&vacant, &["update-ref", "refs/heads/review", &review]);
    rt.git(&vacant, &["symbolic-ref", "HEAD", "refs/heads/review"]);
    assert!(!vacant.join(".git/index").exists());
    fs::write(seed.join("file"), "tip").unwrap();
    rt.git(&seed, &["commit", "-am", "tip"]);
    rt.git(&seed, &["push", path(&origin), "trunk"]);
    let target = rt.git(&seed, &["rev-parse", "HEAD"]);

    let mut command = rt.command(&vacant, &rt.binary);
    command
        .args(["git", "reset", "--json", "--attempts=1"])
        .env("GIT_NO_LAZY_FETCH", "1");
    let result = rt.run(command);
    assert!(result.status.success(), "{}", text(&result));
    assert_eq!(rt.git(&vacant, &["rev-parse", "HEAD"]), target);
    assert_eq!(rt.git(&vacant, &["rev-parse", "review"]), review);
    assert_eq!(rt.git(&vacant, &["rev-parse", "@{upstream}"]), target);
    assert_eq!(rt.git(&vacant, &["status", "--porcelain"]), "");
    assert_eq!(fs::read_to_string(vacant.join("file")).unwrap(), "tip");
    assert_eq!(
        rt.git(
            &vacant,
            &[
                "for-each-ref",
                "--format=%(objectname)",
                "refs/home-reset-backups"
            ]
        ),
        base
    );
}

#[test]
fn partial_sparse_reset_fetches_only_checkout_blobs_over_git_protocol() {
    let mut rt = Runtime::new();
    let seed = rt.root().join("seed");
    rt.git(rt.root(), &["init", "-b", "trunk", path(&seed)]);
    for name in ["included", "excluded"] {
        fs::create_dir(seed.join(name)).unwrap();
        fs::write(seed.join(name).join("file"), format!("base {name}")).unwrap();
    }
    rt.git(&seed, &["add", "."]);
    rt.git(&seed, &["commit", "-m", "base"]);
    let origin = rt.root().join("origin.git");
    rt.git(rt.root(), &["clone", "--bare", path(&seed), path(&origin)]);
    rt.git(&origin, &["config", "uploadpack.allowFilter", "true"]);
    rt.git(
        &origin,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    let url = rt.serve(&origin);
    let partial = rt.root().join("partial");
    rt.git(
        rt.root(),
        &[
            "clone",
            "--filter=blob:none",
            "--no-checkout",
            &url,
            path(&partial),
        ],
    );
    rt.git(&partial, &["sparse-checkout", "set", "--cone", "included"]);
    rt.git(&partial, &["checkout", "trunk"]);
    for name in ["included", "excluded"] {
        fs::write(seed.join(name).join("file"), format!("tip {name}")).unwrap();
    }
    rt.git(&seed, &["commit", "-am", "new"]);
    rt.git(&seed, &["push", path(&origin), "trunk"]);
    let target = rt.git(&seed, &["rev-parse", "HEAD"]);
    let included = rt.git(&seed, &["rev-parse", "HEAD:included/file"]);
    let excluded = rt.git(&seed, &["rev-parse", "HEAD:excluded/file"]);

    let mut command = rt.command(&partial, &rt.binary);
    command
        .args(["git", "reset", "--json", "--keep-logs", "--attempts=1"])
        .env("GIT_NO_LAZY_FETCH", "1");
    let result = rt.run(command);
    assert!(result.status.success(), "{}", text(&result));
    assert_eq!(rt.git(&partial, &["rev-parse", "HEAD"]), target);
    assert_eq!(rt.git(&partial, &["rev-parse", "@{upstream}"]), target);
    assert_eq!(
        fs::read_to_string(partial.join("included/file")).unwrap(),
        "tip included"
    );
    assert!(!partial.join("excluded/file").exists());
    assert_eq!(
        rt.git(&partial, &["--no-lazy-fetch", "cat-file", "-t", &included]),
        "blob"
    );
    let mut missing = rt.command(&partial, "git");
    missing.args(["--no-lazy-fetch", "cat-file", "-e", &excluded]);
    assert!(
        !rt.run(missing).status.success(),
        "excluded blob must remain promised"
    );
    assert!(rt.git(&partial, &["status", "--porcelain"]).is_empty());
}

#[test]
fn standalone_cleanup_uses_current_git_protocol_evidence_and_explicit_discard() {
    let mut rt = Runtime::new();
    let seed = rt.root().join("seed");
    fs::create_dir(&seed).unwrap();
    rt.git(&seed, &["init", "-b", "trunk"]);
    fs::write(seed.join("file"), "published\n").unwrap();
    rt.git(&seed, &["add", "."]);
    rt.git(&seed, &["commit", "-m", "published baseline"]);
    let baseline = rt.git(&seed, &["rev-parse", "HEAD"]);
    let origin = rt.root().join("origin.git");
    rt.git(rt.root(), &["clone", "--bare", path(&seed), path(&origin)]);
    let url = rt.serve(&origin);
    let primary = rt.root().join("primary checkout");
    rt.git(rt.root(), &["clone", &url, path(&primary)]);
    let published = rt.root().join("published linked worktree");
    let private = rt.root().join("private linked worktree");
    rt.git(
        &primary,
        &["worktree", "add", "-b", "published", path(&published)],
    );
    rt.git(
        &primary,
        &["worktree", "add", "-b", "private", path(&private)],
    );
    fs::write(private.join("private-commit"), "unpublished work\n").unwrap();
    rt.git(&private, &["add", "."]);
    rt.git(&private, &["commit", "-m", "private commit"]);
    let private_head = rt.git(&private, &["rev-parse", "HEAD"]);
    let registrations = rt.git(&primary, &["worktree", "list", "--porcelain"]);

    let preview = rt.cleanup(&[path(&primary)], 1);
    assert_eq!(preview["status"], "blocked");
    assert_eq!(preview["summary"]["would_remove"], 1);
    assert_eq!(preview["summary"]["blocked"], 1);
    assert_eq!(
        rt.git(&primary, &["worktree", "list", "--porcelain"]),
        registrations
    );
    assert!(
        published.is_dir() && private.is_dir(),
        "preview must not delete files"
    );

    let partial = rt.cleanup(&["--apply", path(&primary)], 1);
    assert_eq!(
        partial["status"], "blocked",
        "partial cleanup must not claim success"
    );
    assert_eq!(partial["summary"]["removed"], 1);
    assert_eq!(partial["summary"]["blocked"], 1);
    assert!(!published.exists() && private.is_dir());
    assert!(!rt
        .git(&primary, &["worktree", "list", "--porcelain"])
        .contains(path(&published)));
    assert_eq!(rt.git(&private, &["rev-parse", "HEAD"]), private_head);

    // Publish and cache the branch, then delete it remotely. The cached ref must
    // remain, so a cleanup that trusts it instead of current evidence is caught.
    rt.git(&private, &["push", path(&origin), "private:private"]);
    rt.git(&primary, &["fetch", "origin"]);
    rt.git(&primary, &["push", path(&origin), ":private"]);
    assert_eq!(
        rt.git(&primary, &["rev-parse", "origin/private"]),
        private_head
    );
    let fetch_head = fs::read(primary.join(".git/FETCH_HEAD")).unwrap();
    let cached = rt.cleanup(&["--apply", path(&private)], 1);
    assert_eq!(cached["summary"]["blocked"], 1);
    assert!(cached["results"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("unpublished"));
    assert!(private.is_dir());
    assert_eq!(rt.git(&private, &["rev-parse", "HEAD"]), private_head);
    assert_eq!(
        rt.git(&primary, &["rev-parse", "origin/private"]),
        private_head
    );
    assert_eq!(
        fs::read(primary.join(".git/FETCH_HEAD")).unwrap(),
        fetch_head
    );

    rt.git(&private, &["push", path(&origin), "private:private"]);
    let local_file = private.join("precious local file");
    fs::write(&local_file, "preserve without explicit discard\n").unwrap();
    let local = rt.cleanup(&["--apply", path(&private)], 1);
    assert_eq!(local["summary"]["blocked"], 1);
    assert!(local["results"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("--discard-local"));
    assert_eq!(
        fs::read_to_string(&local_file).unwrap(),
        "preserve without explicit discard\n"
    );

    let removed = rt.cleanup(
        &["--apply", "--discard-local", path(&private), path(&private)],
        0,
    );
    assert_eq!(removed["status"], "completed");
    assert_eq!(removed["results"][0]["status"], "removed");
    assert_eq!(removed["summary"]["removed"], 1);
    assert!(!private.exists());
    let remaining = rt.git(&primary, &["worktree", "list", "--porcelain"]);
    assert_eq!(
        remaining
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        1
    );
    assert!(remaining.contains(path(&primary)));
    assert_eq!(rt.git(&primary, &["rev-parse", "HEAD"]), baseline);
    assert!(rt.git(&primary, &["status", "--porcelain"]).is_empty());
    let repeated = rt.cleanup(&["--apply", path(&primary)], 0);
    assert_eq!(repeated["status"], "completed");
    assert_eq!(repeated["summary"]["removed"], 0);

    // The public default must also work when the real remote is unavailable.
    rt.git(&primary, &["worktree", "add", "--detach", path(&private)]);
    fs::write(private.join(".gitignore"), "cache/\n").unwrap();
    rt.git(&private, &["add", ".gitignore"]);
    rt.git(&private, &["commit", "-m", "offline unpublished history"]);
    let offline_head = rt.git(&private, &["rev-parse", "HEAD"]);
    fs::create_dir(private.join("cache")).unwrap();
    fs::write(private.join("cache/output"), "ignored output").unwrap();
    rt.git(
        &primary,
        &["worktree", "add", "-b", "active", path(&published)],
    );
    fs::write(published.join("file"), "active tracked changes").unwrap();
    let mut daemon = rt.daemon.take().unwrap();
    unsafe {
        libc::kill(-(daemon.id() as i32), libc::SIGKILL);
    }
    daemon.wait().unwrap();
    for apply in [false, true] {
        let mut cmd = rt.command(rt.root(), &rt.binary);
        cmd.args(["git", "worktree", "clean", "--json"]);
        if apply {
            cmd.arg("--apply");
        }
        cmd.arg(&primary);
        let out = rt.run(cmd);
        assert!(out.status.success(), "{}", text(&out));
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["policy"], "pragmatic");
        assert_eq!(result["summary"]["protected_worktrees"], 1);
        assert_eq!(
            result["summary"][if apply { "removed" } else { "would_remove" }],
            1
        );
        assert_eq!(
            fs::read_to_string(published.join("file")).unwrap(),
            "active tracked changes"
        );
        if !apply {
            assert!(private.join("cache/output").is_file());
            assert!(rt
                .git(&primary, &["for-each-ref", "refs/workctl/cleanup/"])
                .is_empty());
        }
    }
    assert!(!private.exists());
    assert_eq!(
        rt.git(
            &primary,
            &["rev-parse", &format!("refs/workctl/cleanup/{offline_head}")]
        ),
        offline_head
    );
    assert_eq!(
        rt.git(
            &primary,
            &[
                "show",
                &format!("refs/workctl/cleanup/{offline_head}:.gitignore")
            ]
        ),
        "cache/"
    );
    assert_eq!(rt.git(&primary, &["rev-parse", "HEAD"]), baseline);
    assert!(rt.git(&primary, &["status", "--porcelain"]).is_empty());
}
impl Drop for Runtime {
    fn drop(&mut self) {
        if let Some(mut daemon) = self.daemon.take() {
            unsafe {
                libc::kill(-(daemon.id() as i32), libc::SIGKILL);
            }
            let _ = daemon.wait();
        }
        if let Some(destination) = std::env::var_os("RESET_E2E_ARTIFACT_DIR") {
            let destination = PathBuf::from(destination).join(self.root().file_name().unwrap());
            for entry in walkdir::WalkDir::new(&self.artifacts) {
                let entry = entry.expect("read E2E artifacts");
                let target = destination.join(entry.path().strip_prefix(&self.artifacts).unwrap());
                if entry.file_type().is_dir() {
                    fs::create_dir_all(target).expect("preserve E2E artifacts");
                } else if entry.file_type().is_file() {
                    fs::copy(entry.path(), target).expect("preserve E2E artifact");
                }
            }
        } else if thread::panicking() {
            let retained = self.temp.take().unwrap().keep();
            eprintln!(
                "E2E daemon stopped; failure workspace retained: {}",
                retained.display()
            );
        }
    }
}
fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}
fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}

struct OrphanWorkspace {
    rt: Runtime,
    scope: PathBuf,
    primary: PathBuf,
    eligible: PathBuf,
    active: PathBuf,
    orphan: PathBuf,
    nested: PathBuf,
    marker: Vec<u8>,
    old_tip: String,
    upstream: String,
    private_tip: String,
}
impl OrphanWorkspace {
    fn new() -> Self {
        let mut rt = Runtime::new();
        let seed = rt.root().join("seed");
        fs::create_dir(&seed).unwrap();
        rt.git(&seed, &["init", "-b", "trunk"]);
        fs::write(seed.join("file"), "initial\n").unwrap();
        rt.git(&seed, &["add", "."]);
        rt.git(&seed, &["commit", "-m", "baseline"]);
        let origin = rt.root().join("origin.git");
        rt.git(rt.root(), &["clone", "--bare", path(&seed), path(&origin)]);
        let url = rt.serve(&origin);
        let scope = rt.root().join("workspace");
        fs::create_dir(&scope).unwrap();
        let scope = scope.canonicalize().unwrap();
        let primary = scope.join("primary");
        rt.git(rt.root(), &["clone", &url, path(&primary)]);
        let eligible = scope.join("eligible");
        rt.git(
            &primary,
            &["worktree", "add", "-b", "private", path(&eligible)],
        );
        fs::write(
            eligible.join("private-commit"),
            "recover unpublished history\n",
        )
        .unwrap();
        rt.git(&eligible, &["add", "."]);
        rt.git(&eligible, &["commit", "-m", "private worktree commit"]);
        let private_tip = rt.git(&eligible, &["rev-parse", "HEAD"]);
        let active = scope.join("active");
        rt.git(
            &primary,
            &["worktree", "add", "-b", "active", path(&active)],
        );
        fs::write(active.join("file"), "active edits\n").unwrap();
        let orphan = scope.join("orphan with spaces");
        rt.git(&primary, &["worktree", "add", "--detach", path(&orphan)]);
        let admin = PathBuf::from(rt.git(&orphan, &["rev-parse", "--absolute-git-dir"]));
        fs::remove_dir_all(&admin).unwrap();
        // Git emits absolute gitfiles; also exercise the supported relative form.
        let marker = format!(
            "gitdir: ../primary/.git/worktrees/{}\n",
            admin.file_name().unwrap().to_str().unwrap()
        )
        .into_bytes();
        fs::write(orphan.join(".git"), &marker).unwrap();
        fs::write(orphan.join("precious"), "orphan edits\n").unwrap();
        let nested = orphan.join("nested-primary");
        fs::create_dir(&nested).unwrap();
        rt.git(&nested, &["init", "-b", "trunk"]);
        fs::write(primary.join("local-commit"), "recover old main tip\n").unwrap();
        rt.git(&primary, &["add", "."]);
        rt.git(&primary, &["commit", "-m", "divergent local tip"]);
        let old_tip = rt.git(&primary, &["rev-parse", "HEAD"]);
        fs::write(seed.join("file"), "upstream\n").unwrap();
        rt.git(&seed, &["commit", "-am", "advance upstream"]);
        rt.git(&seed, &["push", path(&origin), "trunk"]);
        let upstream = rt.git(&seed, &["rev-parse", "HEAD"]);
        Self {
            rt,
            scope,
            primary,
            eligible,
            active,
            orphan,
            nested,
            marker,
            old_tip,
            upstream,
            private_tip,
        }
    }
    fn assert_preserved(&self) {
        assert_eq!(fs::read(self.orphan.join(".git")).unwrap(), self.marker);
        assert_eq!(
            fs::read_to_string(self.orphan.join("precious")).unwrap(),
            "orphan edits\n"
        );
        assert_eq!(
            fs::read_to_string(self.orphan.join("file")).unwrap(),
            "initial\n"
        );
        assert_eq!(
            fs::read_to_string(self.active.join("file")).unwrap(),
            "active edits\n"
        );
        assert!(self.nested.join(".git").is_dir());
        assert!(!self.nested.join(".git/FETCH_HEAD").exists());
        assert!(self
            .rt
            .git(&self.primary, &["status", "--porcelain"])
            .is_empty());
    }
    fn assert_skip(&self, result: &serde_json::Value) {
        assert_eq!(result["skipped"].as_array().unwrap().len(), 1);
        assert_eq!(result["skipped"][0]["path"], path(&self.orphan));
        assert_eq!(
            result["skipped"][0]["path_bytes"],
            serde_json::json!(self.orphan.as_os_str().as_encoded_bytes())
        );
        assert!(result["skipped"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("missing worktree registration"));
    }
}

#[test]
fn standalone_reset_skips_orphans_and_refuses_conflicting_explicit_scopes() {
    let f = OrphanWorkspace::new();
    let before = f.rt.git(&f.primary, &["show-ref", "--head"]);
    let listing = f.rt.reset(
        f.rt.root(),
        &["--list", "--json", path(&f.scope), path(&f.scope)],
        0,
    );
    let listed: serde_json::Value = serde_json::from_slice(&listing.stdout).unwrap();
    f.assert_skip(&listed);
    assert_eq!(listed["checkouts"], serde_json::json!([path(&f.primary)]));
    assert_eq!(listed["excluded"].as_array().unwrap().len(), 2);
    assert_eq!(f.rt.git(&f.primary, &["show-ref", "--head"]), before);
    assert!(!f.primary.join(".git/FETCH_HEAD").exists());
    for explicit in [&f.orphan, &f.nested] {
        for paths in [
            [path(&f.scope), path(explicit)],
            [path(explicit), path(&f.scope)],
        ] {
            let out = f.rt.reset(f.rt.root(), &["--json", paths[0], paths[1]], 1);
            assert_eq!(
                f.rt.git(&f.primary, &["show-ref", "--head"]),
                before,
                "explicit orphan scopes must refuse before any target fetches or resets"
            );
            assert!(!f.primary.join(".git/FETCH_HEAD").exists());
            assert!(f.eligible.exists());
            let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let error = result["error"].as_str().unwrap();
            assert!(
                error.contains(if explicit == &f.orphan {
                    "missing Git metadata"
                } else {
                    "explicit target is inside skipped orphaned worktree"
                }),
                "{result}"
            );
            f.assert_preserved();
        }
    }
    let out = f.rt.reset(f.rt.root(), &["--json", path(&f.scope)], 0);
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    f.assert_skip(&result);
    assert_eq!(result["summary"]["succeeded"], 1);
    assert_eq!(result["summary"]["skipped"], 1);
    assert_eq!(f.rt.git(&f.primary, &["rev-parse", "HEAD"]), f.upstream);
    assert_eq!(
        fs::read_to_string(f.primary.join("file")).unwrap(),
        "upstream\n"
    );
    assert!(f
        .rt
        .git(
            &f.primary,
            &[
                "for-each-ref",
                "--format=%(objectname)",
                "refs/home-reset-backups/"
            ]
        )
        .lines()
        .any(|oid| oid == f.old_tip));
    assert_eq!(f.rt.git(&f.eligible, &["rev-parse", "HEAD"]), f.private_tip);
    assert_eq!(
        fs::read_to_string(f.eligible.join("private-commit")).unwrap(),
        "recover unpublished history\n"
    );
    let log = Path::new(result["diagnostics"].as_str().unwrap()).join("skipped-worktrees.json");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(log).unwrap()).unwrap(),
        result["skipped"]
    );
    f.assert_preserved();
}

#[test]
fn standalone_cleanup_skips_orphans_and_refuses_conflicting_explicit_scopes() {
    let f = OrphanWorkspace::new();
    let before = f.rt.git(&f.primary, &["show-ref", "--head"]);
    let registrations = f.rt.git(&f.primary, &["worktree", "list", "--porcelain"]);
    let preview = f.rt.cleanup_with_policy(&[path(&f.scope)], 0, false);
    f.assert_skip(&preview);
    assert_eq!(preview["policy"], "pragmatic");
    assert_eq!(preview["summary"]["would_remove"], 1);
    assert_eq!(preview["summary"]["protected_worktrees"], 1);
    assert_eq!(f.rt.git(&f.primary, &["show-ref", "--head"]), before);
    assert_eq!(
        f.rt.git(&f.primary, &["worktree", "list", "--porcelain"]),
        registrations
    );
    for explicit in [&f.orphan, &f.nested] {
        for paths in [
            [path(&f.scope), path(explicit)],
            [path(explicit), path(&f.scope)],
        ] {
            let result =
                f.rt.cleanup_with_policy(&["--apply", paths[0], paths[1]], 1, false);
            assert!(
                result["error"]
                    .as_str()
                    .unwrap()
                    .contains(if explicit == &f.orphan {
                        "missing Git metadata"
                    } else {
                        "explicit target is inside skipped orphaned worktree"
                    }),
                "{result}"
            );
            assert_eq!(f.rt.git(&f.primary, &["show-ref", "--head"]), before);
            assert_eq!(
                f.rt.git(&f.primary, &["worktree", "list", "--porcelain"]),
                registrations
            );
            assert!(f.eligible.exists());
            f.assert_preserved();
        }
    }
    // Strict mode must use fresh protocol evidence and still report the orphan.
    let strict = f.rt.cleanup(&[path(&f.scope)], 1);
    f.assert_skip(&strict);
    assert_eq!(strict["summary"]["blocked"], 2);
    assert!(strict["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["reason"].as_str().unwrap().contains("unpublished")));
    assert_eq!(f.rt.git(&f.primary, &["show-ref", "--head"]), before);
    let applied =
        f.rt.cleanup_with_policy(&["--apply", path(&f.scope)], 0, false);
    f.assert_skip(&applied);
    assert_eq!(applied["summary"]["removed"], 1);
    assert_eq!(applied["summary"]["protected_worktrees"], 1);
    assert!(!f.eligible.exists());
    assert!(!f
        .rt
        .git(&f.primary, &["worktree", "list", "--porcelain"])
        .contains(path(&f.eligible)));
    let recovery = format!("refs/workctl/cleanup/{}", f.private_tip);
    assert_eq!(
        f.rt.git(&f.primary, &["rev-parse", &recovery]),
        f.private_tip
    );
    assert_eq!(
        f.rt.git(&f.primary, &["show", &format!("{recovery}:private-commit")]),
        "recover unpublished history"
    );
    assert_eq!(f.rt.git(&f.primary, &["rev-parse", "HEAD"]), f.old_tip);
    assert!(!f.primary.join(".git/FETCH_HEAD").exists());
    f.assert_preserved();
    let after = f.rt.git(&f.primary, &["show-ref", "--head"]);
    let repeated =
        f.rt.cleanup_with_policy(&["--apply", path(&f.scope)], 0, false);
    f.assert_skip(&repeated);
    assert_eq!(repeated["summary"]["removed"], 0);
    assert_eq!(repeated["summary"]["protected_worktrees"], 1);
    assert_eq!(f.rt.git(&f.primary, &["show-ref", "--head"]), after);
    f.assert_preserved();
}

#[test]
fn standalone_cli_resets_over_git_protocol_and_preserves_dirty_batch_member() {
    let mut rt = Runtime::new();
    let seed = rt.root().join("seed");
    fs::create_dir(&seed).unwrap();
    rt.git(&seed, &["init", "-b", "trunk"]);
    fs::write(seed.join("file"), "initial\n").unwrap();
    rt.git(&seed, &["add", "."]);
    rt.git(&seed, &["commit", "-m", "initial"]);
    let old = rt.git(&seed, &["rev-parse", "HEAD"]);
    let origin = rt.root().join("origin.git");
    rt.git(rt.root(), &["clone", "--bare", path(&seed), path(&origin)]);
    rt.git(&seed, &["remote", "add", "origin", path(&origin)]);
    let url = rt.serve(&origin);
    let single = rt.root().join("single");
    let first = rt.root().join("first");
    let second = rt.root().join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    let alpha = first.join("alpha");
    let beta = second.join("beta");
    let dirty = second.join("dirty");
    for repo in [&single, &alpha, &beta, &dirty] {
        rt.git(rt.root(), &["clone", &url, path(repo)]);
    }
    rt.git(&single, &["branch", "feature"]);
    fs::write(single.join("local-commit"), "recover\n").unwrap();
    rt.git(&single, &["add", "."]);
    rt.git(&single, &["commit", "-m", "divergent local commit"]);
    let local = rt.git(&single, &["rev-parse", "HEAD"]);
    fs::write(single.join("scratch"), "preserve\n").unwrap();
    fs::create_dir_all(single.join(".claude/.cc-writes")).unwrap();
    fs::write(single.join(".claude/.cc-writes/local"), "preserve\n").unwrap();
    fs::create_dir(seed.join(".claude")).unwrap();
    fs::write(seed.join(".claude/settings.json"), "{}\n").unwrap();
    fs::write(seed.join("file"), "advanced\n").unwrap();
    rt.git(&seed, &["add", "."]);
    rt.git(&seed, &["commit", "-am", "advance remote"]);
    rt.git(&seed, &["push", "origin", "trunk"]);
    let new = rt.git(&seed, &["rev-parse", "HEAD"]);
    for name in ["NOISSUE/topic", "noissue/topic"] {
        rt.git(
            &origin,
            &["update-ref", &format!("refs/heads/{name}"), &new],
        );
        rt.git(&origin, &["pack-refs", "--all"]);
        rt.git(
            &single,
            &["update-ref", &format!("refs/remotes/origin/{name}"), &old],
        );
        rt.git(&single, &["pack-refs", "--all"]);
    }
    let unrelated = rt.git(
        &single,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/remotes/origin/NOISSUE",
            "refs/remotes/origin/noissue",
        ],
    );

    rt.reset(&single, &["--version"], 0);
    let listing = rt.reset(rt.root(), &["--list", "first", "second"], 0);
    assert_eq!(String::from_utf8_lossy(&listing.stdout).lines().count(), 3);
    assert_eq!(
        rt.git(&alpha, &["rev-parse", "origin/trunk"]),
        old,
        "listing must not fetch"
    );
    let single_out = rt.reset(&single, &[], 0);
    assert!(text(&single_out).contains(&format!(
        "Reset {} to origin/trunk",
        single.canonicalize().unwrap().display()
    )));
    assert_eq!(rt.git(&single, &["rev-parse", "HEAD"]), new);
    assert_eq!(
        rt.git(&single, &["symbolic-ref", "--short", "HEAD"]),
        "trunk"
    );
    assert_eq!(rt.git(&single, &["rev-parse", "feature"]), old);
    assert_eq!(
        rt.git(
            &single,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/remotes/origin/NOISSUE",
                "refs/remotes/origin/noissue"
            ]
        ),
        unrelated
    );
    assert_eq!(
        fs::read_to_string(single.join(".claude/.cc-writes/local")).unwrap(),
        "preserve\n"
    );
    assert_eq!(
        fs::read_to_string(single.join(".claude/settings.json")).unwrap(),
        "{}\n"
    );
    assert_eq!(
        fs::read_to_string(single.join("scratch")).unwrap(),
        "preserve\n"
    );
    let refs = rt.git(
        &single,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/home-reset-backups/",
        ],
    );
    assert!(
        refs.lines().any(|oid| oid == local),
        "divergent commit must remain recoverable"
    );

    fs::write(dirty.join("file"), "unsaved edits\n").unwrap();
    let config = fs::read(dirty.join(".git/config")).unwrap();
    let batch = rt.reset(rt.root(), &["first", "second"], 1);
    assert!(text(&batch).contains("Workers        3"));
    assert!(text(&batch).contains("2 succeeded\n  1 failed"));
    for repo in [&alpha, &beta] {
        assert_eq!(rt.git(repo, &["rev-parse", "HEAD"]), new);
    }
    assert_eq!(
        fs::read_to_string(dirty.join("file")).unwrap(),
        "unsaved edits\n",
        "dirty tracked files must not be overwritten"
    );
    assert_eq!(rt.git(&dirty, &["rev-parse", "HEAD"]), old);
    assert_eq!(
        rt.git(&dirty, &["rev-parse", "origin/trunk"]),
        old,
        "dirty refusal must precede network fetch"
    );
    assert_eq!(fs::read(dirty.join(".git/config")).unwrap(), config);
    let batch_text = String::from_utf8_lossy(&batch.stderr);
    let run_id = batch_text
        .lines()
        .find_map(|line| line.strip_prefix("Run: "))
        .expect("durable reset run ID");
    fs::write(dirty.join("file"), "initial\n").unwrap();
    fs::write(
        alpha.join("file"),
        "successful target must not be retried\n",
    )
    .unwrap();
    let retried = rt.reset(rt.root(), &["--retry", run_id, "--json"], 0);
    let retried: serde_json::Value = serde_json::from_slice(&retried.stdout).unwrap();
    assert_eq!(retried["results"].as_array().unwrap().len(), 1);
    assert_eq!(
        retried["results"][0]["path"],
        dirty.canonicalize().unwrap().to_string_lossy().as_ref()
    );
    assert_eq!(
        fs::read_to_string(alpha.join("file")).unwrap(),
        "successful target must not be retried\n"
    );
    assert_eq!(rt.git(&dirty, &["rev-parse", "HEAD"]), new);
    assert!(rt.git(&dirty, &["status", "--porcelain"]).is_empty());
    assert!(rt
        .git(rt.root(), &["ls-remote", &url, "refs/heads/trunk"])
        .starts_with(&new));
}
