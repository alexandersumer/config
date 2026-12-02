//! Public workctl safety and migration contracts against real disposable Git repositories.
mod common;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
const BIN: &str = env!("CARGO_BIN_EXE_workctl");
fn env(cmd: &mut Command) -> &mut Command {
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("WORKCTL_STATE_DIR", common::state_dir())
        .env(common::PACE, common::pace().to_string())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("NO_COLOR", "1")
        .env("TERM", "dumb");
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_CONFIG_COUNT",
    ] {
        cmd.env_remove(name);
    }
    cmd
}
fn git(path: &Path, args: &[&str]) -> String {
    let out = env(Command::new("git").current_dir(path))
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    String::from_utf8(out.stdout).unwrap().trim().into()
}
fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}
struct Fixture {
    temp: tempfile::TempDir,
    repo: PathBuf,
    remote: PathBuf,
    worktree: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        Self::with_object_format("sha1")
    }
    fn with_object_format(format: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let repo = root.join("main");
        let remote = root.join("remote.git");
        let worktree = root.join("linked with spaces");
        fs::create_dir(&repo).unwrap();
        git(
            &repo,
            &["init", &format!("--object-format={format}"), "-b", "main"],
        );
        fs::write(repo.join("file"), "published\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "initial"]);
        git(
            root,
            &[
                "clone",
                "--bare",
                repo.to_str().unwrap(),
                remote.to_str().unwrap(),
            ],
        );
        git(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feature",
                worktree.to_str().unwrap(),
            ],
        );
        Self {
            temp,
            repo,
            remote,
            worktree,
        }
    }
    // Existing remote-publication and explicit-data-approval contracts remain
    // meaningful under --strict; pragmatic defaults have separate real-Git tests.
    fn command(&self, extra: &[&str]) -> Command {
        let mut c = Command::new(BIN);
        env(&mut c);
        c.current_dir(&self.repo)
            .args(["git", "worktree", "clean", "--json", "--strict"])
            .args(extra);
        c
    }
    fn run(&self, extra: &[&str]) -> Output {
        self.command(extra).arg(&self.worktree).output().unwrap()
    }
    fn result(&self, extra: &[&str], code: i32) -> serde_json::Value {
        let out = self.run(extra);
        assert_eq!(out.status.code(), Some(code), "{}", text(&out));
        let result = serde_json::from_slice(&out.stdout).expect("stdout is one JSON document");
        assert!(!out.stdout.contains(&0x1b));
        result
    }
    fn unchanged(&self) {
        assert!(self.worktree.join("file").is_file());
        assert!(git(&self.repo, &["worktree", "list", "--porcelain"])
            .contains(self.worktree.to_str().unwrap()));
    }
    fn shim(&self, script: &str) -> PathBuf {
        let real = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        let bin = self.temp.path().join("shim");
        fs::create_dir(&bin).unwrap();
        fs::write(
            bin.join("git"),
            format!(
                "#!/bin/sh\n{}\n{script}\nexec '{}' \"$@\"\n",
                common::PACED_SHELL,
                String::from_utf8_lossy(&real.stdout).trim()
            ),
        )
        .unwrap();
        fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }
}

#[test]
fn stale_fsmonitor_cannot_hide_tracked_edits_from_cleanup() {
    for strict in [false, true] {
        let f = Fixture::new();
        let hook = f.repo.join(".git/hooks/stale-fsmonitor");
        fs::write(&hook, "#!/bin/sh\nprintf 'token\\0'\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        git(
            &f.repo,
            &["config", "core.fsmonitor", hook.to_str().unwrap()],
        );
        git(&f.repo, &["config", "core.fsmonitorHookVersion", "2"]);
        git(&f.worktree, &["status", "--porcelain"]);
        git(&f.worktree, &["update-index", "--fsmonitor-valid", "file"]);
        let index =
            PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"])).join("index");
        fs::File::open(index)
            .unwrap()
            .set_times(
                fs::FileTimes::new()
                    .set_modified(std::time::SystemTime::now() + Duration::from_secs(3600)),
            )
            .unwrap();
        fs::write(f.worktree.join("file"), "precious local edit\n").unwrap();
        assert!(git(
            &f.worktree,
            &["--no-optional-locks", "status", "--porcelain"]
        )
        .is_empty());

        for apply in [true, false] {
            let mut command = Command::new(BIN);
            env(&mut command);
            command.args(["git", "worktree", "clean", "--json"]);
            if strict {
                command.arg("--strict");
            }
            if apply {
                command.arg("--apply");
            }
            let out = command.arg(&f.worktree).output().unwrap();
            assert_eq!(
                fs::read_to_string(f.worktree.join("file")).unwrap(),
                "precious local edit\n"
            );
            assert_eq!(out.status.code(), Some(i32::from(strict)), "{}", text(&out));
            let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(
                result["results"][0]["status"],
                if strict { "blocked" } else { "protected" }
            );
            assert!(result["results"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("1 tracked changes"));
            assert!(git(&f.repo, &["for-each-ref", "refs/workctl/cleanup/"]).is_empty());
            f.unchanged();
        }
        assert_eq!(
            git(&f.repo, &["config", "core.fsmonitor"]),
            hook.to_str().unwrap()
        );
    }
}

#[test]
fn relative_remote_publication_preserves_source_resolution_without_mutating_refs() {
    let f = Fixture::new();
    git(&f.repo, &["remote", "set-url", "origin", "../remote.git"]);
    assert!(!git(&f.repo, &["ls-remote", "origin"]).is_empty());
    let refs = git(&f.repo, &["for-each-ref"]);
    let plan = f.result(&[], 0);
    assert_eq!(plan["summary"]["would_remove"], 1);
    f.unchanged();
    assert_eq!(git(&f.repo, &["for-each-ref"]), refs);
    assert!(!f.repo.join(".git/FETCH_HEAD").exists());
    let applied = f.result(&["--apply"], 0);
    assert_eq!(applied["summary"]["removed"], 1);
    assert!(!f.worktree.exists());
    assert_eq!(git(&f.repo, &["for-each-ref"]), refs);
    assert!(!f.repo.join(".git/FETCH_HEAD").exists());
    assert_eq!(
        git(&f.repo, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        1
    );
}

#[test]
fn special_coordination_files_refuse_promptly_in_reset_and_cleanup() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    for cleanup in [false, true] {
        let f = Fixture::new();
        let lock = f.repo.join(".git/repo-batch.lock");
        let name = CString::new(lock.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let mut cmd = Command::new(BIN);
        env(&mut cmd);
        let timeout = common::secs(1).to_string();
        cmd.args(if cleanup {
            vec![
                "git",
                "worktree",
                "clean",
                "--json",
                "--timeout",
                timeout.as_str(),
            ]
        } else {
            vec![
                "git",
                "reset",
                "--json",
                "--timeout",
                timeout.as_str(),
                "--attempts",
                "1",
            ]
        });
        cmd.arg(if cleanup { &f.worktree } else { &f.repo })
            .env("TMPDIR", f.temp.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let deadline = Instant::now() + common::time(5);
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                let out = child.wait_with_output().unwrap();
                panic!(
                    "special coordination file bypassed deadline: {}",
                    text(&out)
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(r["schema_version"], if cleanup { 2 } else { 1 });
        assert_eq!(r["status"], if cleanup { "blocked" } else { "failed" });
        assert_eq!(
            r["results"][0]["attempts"],
            if cleanup {
                serde_json::Value::Null
            } else {
                serde_json::json!(0)
            }
        );
        let detail = if cleanup {
            &r["results"][0]["reason"]
        } else {
            &r["results"][0]["detail"]
        };
        assert!(detail.as_str().unwrap().contains("repo-batch.lock"), "{r}");
        f.unchanged();
        assert_eq!(git(&f.repo, &["log", "-1", "--format=%s"]), "initial");
    }
}

#[test]
fn cleanup_uses_source_object_format_even_when_init_default_differs() {
    for (source, default) in [("sha256", "sha1"), ("sha1", "sha256")] {
        let f = Fixture::with_object_format(source);
        let out = f
            .command(&[])
            .arg(&f.worktree)
            .env("GIT_DEFAULT_HASH", default)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
        let plan: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(plan["summary"]["would_remove"], 1);
        f.unchanged();
        let out = f
            .command(&["--apply"])
            .arg(&f.worktree)
            .env("GIT_DEFAULT_HASH", default)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
        assert!(!f.worktree.exists());
        assert_eq!(
            git(&f.repo, &["worktree", "list", "--porcelain"])
                .lines()
                .filter(|line| line.starts_with("worktree "))
                .count(),
            1
        );
    }
}

#[test]
fn git_diagnostics_redact_query_values_in_results_and_retained_logs() {
    let f = Fixture::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    git(&f.repo, &["remote", "set-url", "origin", &format!("http://127.0.0.1:{port}/repo.git?access_token=query-secret&signature=signed-secret")]);
    let runtime = f.temp.path().join("runtime");
    fs::create_dir(&runtime).unwrap();
    for args in [
        vec!["git", "reset", "--attempts", "1", "--json", "--verbose"],
        vec![
            "git",
            "worktree",
            "clean",
            "--strict",
            "--apply",
            "--json",
            "--verbose",
        ],
    ] {
        let out = env(&mut Command::new(BIN))
            .args(args)
            .arg(&f.repo)
            .env("TMPDIR", &runtime)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        assert!(text(&out).contains("[redacted]"), "{}", text(&out));
        assert!(
            !text(&out).contains("query-secret") && !text(&out).contains("signed-secret"),
            "{}",
            text(&out)
        );
        for entry in walkdir::WalkDir::new(&runtime) {
            let entry = entry.unwrap();
            if entry.file_type().is_file() {
                let bytes = fs::read(entry.path()).unwrap();
                let content = String::from_utf8_lossy(&bytes);
                assert!(
                    !content.contains("query-secret") && !content.contains("signed-secret"),
                    "{}: {content}",
                    entry.path().display()
                );
            }
        }
        f.unchanged();
    }
}

#[test]
fn reset_startup_output_failure_removes_empty_diagnostics() {
    let f = Fixture::new();
    let runtime = f.temp.path().join("runtime");
    fs::create_dir(&runtime).unwrap();
    // Close the reader before launch so the discovery announcement deterministically fails.
    let (reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
    drop(reader);
    let out = env(&mut Command::new(BIN))
        .args(["git", "reset"])
        .arg(&f.repo)
        .env("TMPDIR", &runtime)
        .stderr(Stdio::from(std::os::fd::OwnedFd::from(writer)))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        out.stdout.is_empty(),
        "startup must stop before discovery or reset: {}",
        text(&out)
    );
    assert_eq!(fs::read_dir(runtime).unwrap().count(), 0);
    f.unchanged();
}
fn with_shim(cmd: &mut Command, bin: &Path) {
    cmd.env(
        "PATH",
        format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
    );
}
fn wait(path: &Path) {
    let until = Instant::now() + common::time(10);
    while !path.exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn preview_is_nonmutating_and_apply_verifies_files_and_registrations() {
    let f = Fixture::new();
    let before = git(&f.repo, &["for-each-ref"]);
    let r = f.result(&[], 0);
    assert_eq!(r["results"][0]["status"], "would remove");
    f.unchanged();
    assert_eq!(before, git(&f.repo, &["for-each-ref"]));
    assert!(!f.repo.join(".git/FETCH_HEAD").exists());
    let r = f.result(&["--apply"], 0);
    assert_eq!(r["results"][0]["status"], "removed");
    assert!(!f.worktree.exists());
    assert!(
        !git(&f.repo, &["worktree", "list", "--porcelain"]).contains(f.worktree.to_str().unwrap())
    );
    assert!(f.repo.join("file").exists());
    assert_eq!(before, git(&f.repo, &["for-each-ref"]));
}
#[test]
fn local_data_needs_a_separate_exact_discard_decision() {
    for kind in ["tracked", "untracked", "ignored", "masked"] {
        let f = Fixture::new();
        match kind {
            "tracked" => {
                fs::write(f.worktree.join("file"), "precious").unwrap();
            }
            "untracked" => {
                fs::write(f.worktree.join("notes"), "precious").unwrap();
            }
            "ignored" => {
                fs::write(f.repo.join(".git/info/exclude"), "notes\n").unwrap();
                fs::write(f.worktree.join("notes"), "precious").unwrap();
            }
            _ => {
                git(&f.worktree, &["update-index", "--assume-unchanged", "file"]);
                fs::write(f.worktree.join("file"), "precious").unwrap();
            }
        }
        let r = f.result(&["--apply"], 1);
        assert_eq!(r["results"][0]["status"], "blocked");
        assert!(r["results"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("--discard-local"));
        f.unchanged();
        let r = f.result(
            &["--apply", "--discard-local", f.worktree.to_str().unwrap()],
            0,
        );
        assert_eq!(r["results"][0]["status"], "removed");
        assert!(!f.worktree.exists());
    }
}

#[test]
fn remote_evidence_rejects_unpublished_and_deleted_remote_branches() {
    let f = Fixture::new();
    fs::write(f.worktree.join("file"), "local commit").unwrap();
    git(&f.worktree, &["commit", "-am", "local"]);
    let r = f.result(&["--apply"], 1);
    assert!(r["results"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("unpublished"));
    f.unchanged();
    git(&f.worktree, &["push", "origin", "feature"]);
    assert_eq!(f.result(&[], 0)["results"][0]["status"], "would remove");
    git(&f.remote, &["update-ref", "-d", "refs/heads/feature"]);
    assert!(!git(&f.repo, &["rev-parse", "refs/remotes/origin/feature"]).is_empty());
    assert!(f.result(&["--apply"], 1)["results"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("unpublished"));
    f.unchanged();
}
#[test]
fn detached_head_is_checked_against_current_publication() {
    let f = Fixture::new();
    git(&f.worktree, &["checkout", "--detach"]);
    fs::write(f.worktree.join("file"), "local").unwrap();
    git(&f.worktree, &["commit", "-am", "detached"]);
    assert!(f.result(&["--apply"], 1)["results"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("unpublished"));
    f.unchanged();
}
#[test]
fn locks_nested_repositories_and_unverifiable_ownership_remain_blockers() {
    for kind in [
        "locked",
        "nested",
        "index-lock",
        "operation",
        "ownership",
        "missing",
    ] {
        let f = Fixture::new();
        let own = PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
        match kind {
            "locked" => {
                git(&f.repo, &["worktree", "lock", f.worktree.to_str().unwrap()]);
            }
            "nested" => {
                let p = f.worktree.join("nested");
                fs::create_dir(&p).unwrap();
                git(&p, &["init"]);
            }
            "index-lock" => {
                fs::write(own.join("index.lock"), "locked").unwrap();
            }
            "operation" => {
                fs::write(own.join("MERGE_HEAD"), git(&f.repo, &["rev-parse", "HEAD"])).unwrap();
            }
            "missing" => {
                fs::remove_dir_all(&f.worktree).unwrap();
            }
            _ => {
                fs::write(own.join("gitdir"), "/unowned/.git\n").unwrap();
            }
        }
        let out = f.command(&["--apply"]).arg(&f.repo).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{kind}: {}", text(&out));
        let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(r["results"][0]["status"], "blocked", "{kind}: {r}");
        assert!(f.repo.join("file").exists());
        if kind != "missing" {
            assert!(f.worktree.exists());
        }
    }
}
#[test]
fn scope_overlap_primary_protection_and_partial_failure_are_precise() {
    let f = Fixture::new();
    let other = f.temp.path().join("unpublished");
    git(
        &f.repo,
        &[
            "worktree",
            "add",
            "-b",
            "unpublished",
            other.to_str().unwrap(),
        ],
    );
    fs::write(other.join("file"), "local").unwrap();
    git(&other, &["commit", "-am", "unpublished"]);
    let outside = tempfile::tempdir().unwrap();
    let outside_path = outside.path().join("outside");
    git(
        &f.repo,
        &[
            "worktree",
            "add",
            "-b",
            "outside",
            outside_path.to_str().unwrap(),
        ],
    );
    let out = f
        .command(&["--apply"])
        .arg(f.temp.path())
        .arg(f.temp.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["summary"]["removed"], 1);
    assert_eq!(r["summary"]["blocked"], 1);
    assert_eq!(r["results"].as_array().unwrap().len(), 2);
    assert!(outside_path.exists());
    assert!(other.exists());
    assert!(f.repo.exists());
}
#[test]
fn late_invalid_scope_and_discard_targets_prevent_all_removals() {
    let f = Fixture::new();
    let out = f
        .command(&["--apply"])
        .arg(&f.worktree)
        .arg(f.temp.path().join("missing"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    f.unchanged();
    f.result(&["--apply", "--discard-local", f.repo.to_str().unwrap()], 1);
    f.result(
        &["--apply", "--discard-ignored", f.repo.to_str().unwrap()],
        1,
    );
    f.unchanged();
}
#[test]
fn revalidation_blocks_remote_changes_before_removal() {
    let f = Fixture::new();
    fs::write(f.worktree.join("file"), "commit").unwrap();
    git(&f.worktree, &["commit", "-am", "published"]);
    git(&f.worktree, &["push", "origin", "feature"]);
    let counter = f.temp.path().join("count");
    let bin=f.shim(&format!("for arg in \"$@\"; do if [ \"$arg\" = fetch ]; then if [ -e '{}' ]; then '{}' --git-dir='{}' update-ref -d refs/heads/feature; else touch '{}'; fi; fi; done",counter.display(),git_program(),f.remote.display(),counter.display()));
    let mut cmd = f.command(&["--apply"]);
    cmd.arg(&f.worktree);
    with_shim(&mut cmd, &bin);
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    f.unchanged();
}
fn git_program() -> String {
    String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .into()
}
#[test]
fn removal_success_requires_filesystem_and_registration_verification() {
    for state in ["both", "path", "registration"] {
        let f = Fixture::new();
        let head = git(&f.worktree, &["rev-parse", "HEAD"]);
        let bin = f.shim(
            r#"case "$*" in
  *'worktree remove'*)
    echo attempted >> "$PROBE_ATTEMPTS"
    case "$PROBE_STATE" in
      path) "$REAL_GIT" "$@" || exit $?; mkdir "$PROBE_PATH";;
      registration) rm -rf "$PROBE_PATH";;
    esac
    exit 0;;
esac"#,
        );
        let attempts = f.temp.path().join("attempts");
        let mut cmd = f.command(&["--apply"]);
        cmd.arg(&f.worktree)
            .env("PROBE_STATE", state)
            .env("PROBE_PATH", &f.worktree)
            .env("PROBE_ATTEMPTS", &attempts)
            .env("REAL_GIT", git_program());
        with_shim(&mut cmd, &bin);
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{state}: {}", text(&out));
        let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(r["status"], "failed", "{state}: {r}");
        assert_eq!(r["results"][0]["status"], "failed");
        assert_eq!(r["summary"]["removed"], 0);
        assert_eq!(r["summary"]["blocked"], 0);
        assert_eq!(r["summary"]["failed"], 1);
        assert_eq!(r["summary"]["unverified"], 0);
        assert_eq!(r["summary"]["errors"], 1);
        assert_eq!(r["results"][0]["evidence"]["head"], head);
        assert!(r["results"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("did not verify"));
        assert_eq!(f.worktree.exists(), state != "registration");
        assert_eq!(
            git(&f.repo, &["worktree", "list", "--porcelain"])
                .contains(f.worktree.to_str().unwrap()),
            state != "path"
        );
        assert_eq!(fs::read_to_string(attempts).unwrap(), "attempted\n");
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
        assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), head);
    }
}
#[test]
fn deadline_and_cancellation_terminate_groups_without_retrying_cleanup() {
    for cancel in [false, true] {
        let f = Fixture::new();
        let started = f.temp.path().join("started");
        let escaped = f.temp.path().join("escaped");
        let release = f.temp.path().join("release-descendant");
        let count = f.temp.path().join("count");
        // Release the sentinel only after shutdown; a slow concurrent check must not
        // make it fire while the subprocess is legitimately still running.
        let bin=f.shim(&format!("for arg in \"$@\"; do if [ \"$arg\" = fetch ]; then echo attempt >> '{}'; (touch '{}'; while [ ! -e '{}' ]; do sleep 0.05; done; touch '{}') & sleep 30; fi; done",count.display(),started.display(),release.display(),escaped.display()));
        let timeout = common::secs(if cancel { 30 } else { 4 }).to_string();
        let mut cmd = f.command(&["--apply", "--timeout", timeout.as_str()]);
        cmd.arg(&f.worktree);
        with_shim(&mut cmd, &bin);
        let child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait(&started);
        let fetch_started = Instant::now();
        let mut concurrent = Command::new(BIN);
        env(&mut concurrent);
        let other = concurrent
            .args(["git", "reset", "--attempts", "1"])
            .arg(&f.repo)
            .output()
            .unwrap();
        assert_eq!(other.status.code(), Some(1));
        assert!(text(&other).contains("Repository is busy"));
        let execution = if cancel {
            Instant::now()
        } else {
            fetch_started
        };
        if cancel {
            unsafe {
                libc::kill(child.id() as i32, libc::SIGINT);
            }
        }
        let out = child.wait_with_output().unwrap();
        assert!(
            execution.elapsed() < common::time(8),
            "shutdown exceeded its bounded budget: {}",
            text(&out)
        );
        assert_eq!(
            out.status.code(),
            Some(if cancel { 130 } else { 1 }),
            "{}",
            text(&out)
        );
        assert_eq!(fs::read_to_string(count).unwrap(), "attempt\n");
        assert!(!escaped.exists(), "sentinel must wait for explicit release");
        fs::write(release, "release\n").unwrap();
        std::thread::sleep(common::time(3));
        assert!(!escaped.exists());
        f.unchanged();
    }
}
#[test]
fn generated_help_completions_and_doctor_share_the_public_contract() {
    for args in [
        vec!["--help"],
        vec!["git", "--help"],
        vec!["git", "reset", "--help"],
        vec!["git", "worktree", "--help"],
        vec!["git", "worktree", "clean", "--help"],
        vec!["git", "worktree", "inventory", "--help"],
        vec!["auth", "inspect", "--help"],
        vec!["history", "--help"],
        vec!["doctor", "--help"],
        vec!["completions", "--help"],
    ] {
        let out = Command::new(BIN).args(args).output().unwrap();
        assert!(out.status.success());
        assert!(text(&out).contains("Example"));
        assert!(text(&out).contains("--version"));
    }
    let out = Command::new(BIN)
        .args(["doctor", "--jobs", "4"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    for shell in ["bash", "elvish", "fish", "powershell", "zsh"] {
        let out = Command::new(BIN)
            .args(["completions", shell])
            .output()
            .unwrap();
        assert!(out.status.success(), "{shell}: {}", text(&out));
        if shell == "fish" {
            for leaf in ["clean", "inventory"] {
                let condition = format!("__fish_workctl_using_subcommand git; and __fish_seen_subcommand_from worktree; and __fish_seen_subcommand_from {leaf}");
                assert!(
                    text(&out)
                        .lines()
                        .any(|line| line.contains(&condition) && line.contains(" -l older-than ")),
                    "missing age completion for {leaf}"
                );
            }
        }
        for option in [
            "inventory",
            "inspect",
            "history",
            "older-than",
            "discard-all-local",
            "discard-operations",
            "remove-orphans",
            "reconcile",
            "retry",
            "workspace-config",
            "exclude",
            "storage",
            "managed",
            "unsuccessful",
        ] {
            assert!(text(&out).contains(option), "{shell} is missing {option}");
        }
    }
    let out = env(&mut Command::new(BIN))
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["schema_version"], 1);
    let out = Command::new(env!("CARGO_BIN_EXE_workstation-tools"))
        .args(["reset-to-origin", "--help"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
}
#[test]
fn atomic_install_migrates_owned_files_preserves_foreign_files_and_works_in_fresh_shells() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    for n in ["config-tools", "reset_to_origin"] {
        fs::copy(env!("CARGO_BIN_EXE_workstation-tools"), bin.join(n)).unwrap();
    }
    let install = || {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_workstation-tools"));
        cmd.args(["install-workctl", "--home"]).arg(home.path());
        unsafe {
            cmd.pre_exec(|| {
                libc::umask(0o002);
                Ok(())
            });
        }
        cmd.output().unwrap()
    };
    let out = install();
    assert!(out.status.success(), "{}", text(&out));
    let expected = fs::read(env!("CARGO_BIN_EXE_workstation-tools")).unwrap();
    for name in ["workctl", "workstation-tools"] {
        assert_eq!(fs::read(bin.join(name)).unwrap(), expected);
    }
    assert!(!bin.join("reset_to_origin").exists());
    assert!(!bin.join("config-tools").exists());
    let completion = home.path().join(".local/share/zsh/site-functions/_workctl");
    let generated = Command::new(BIN)
        .args(["completions", "zsh"])
        .output()
        .unwrap();
    assert!(generated.status.success());
    let body = generated
        .stdout
        .strip_prefix(b"#compdef workctl\n")
        .unwrap();
    let mut expected_completion = b"#compdef workctl\n# workctl managed completion\n".to_vec();
    expected_completion.extend_from_slice(body);
    assert_eq!(fs::read(&completion).unwrap(), expected_completion);
    let syntax = Command::new("zsh")
        .arg("-n")
        .arg(&completion)
        .output()
        .unwrap();
    assert!(syntax.status.success(), "{}", text(&syntax));
    for name in [
        ".local/share",
        ".local/share/zsh",
        ".local/share/zsh/site-functions",
    ] {
        assert_eq!(
            fs::metadata(home.path().join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o022,
            0,
            "{name} must not be group or world writable"
        );
    }
    for shell in ["sh", "zsh"] {
        let out = Command::new(shell)
            .args([
                "-c",
                "command workctl --version; command workctl git worktree clean --help",
            ])
            .env("HOME", home.path())
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
        assert!(text(&out).contains("workctl"));
    }
    symlink(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("zsh"),
        home.path().join(".zsh"),
    )
    .unwrap();
    let config =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("zsh/zshrc")).unwrap();
    let helpers = config
        .split_once("# Git helpers\n")
        .unwrap()
        .1
        .split_once("# Claude Code (auto-update)")
        .unwrap()
        .0;
    let shell_config = home.path().join("workctl-shell-config.zsh");
    fs::write(&shell_config, helpers).unwrap();
    let out = Command::new("zsh")
        .args(["-f", "-c", "reset_to_origin() { return 99; }; alias reset_to_origin='return 98'; source \"$1\" || exit 1; fpath=(\"$HOME/.local/share/zsh/site-functions\" $fpath); autoload -Uz compinit compaudit; compaudit || exit 1; compinit -D; rehash; [[ ${_comps[workctl]} == _workctl ]] && autoload +X _workctl && ! whence reset_to_origin && workctl doctor --json", "verification"])
        .arg(&shell_config)
        .env("HOME", home.path())
        .env("PATH", format!("{}:{}", bin.display(), "/usr/bin:/bin"))
        .output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let out = install();
    assert!(out.status.success(), "{}", text(&out));
    for name in ["config-tools", "reset_to_origin"] {
        let path = bin.join(name);
        let foreign = "#!/bin/sh\necho foreign\n";
        fs::write(&path, foreign).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let out = install();
        assert!(!out.status.success());
        assert!(text(&out).contains("cannot prove legacy ownership"));
        assert_eq!(fs::read_to_string(&path).unwrap(), foreign);
        fs::remove_file(path).unwrap();
    }
    fs::remove_file(bin.join("workctl")).unwrap();
    symlink("foreign", bin.join("workctl")).unwrap();
    assert!(!install().status.success());
    assert_eq!(
        fs::read_link(bin.join("workctl")).unwrap(),
        PathBuf::from("foreign")
    );
}
#[test]
fn interactive_shells_warn_only_when_the_scheduled_docker_cleanup_is_overdue() {
    let home = tempfile::tempdir().unwrap();
    let config =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("zsh/zshrc")).unwrap();
    let section = config
        .split_once("# Docker image cleanup (scheduled)\n")
        .unwrap()
        .1
        .split_once("# Tool initialization (lazy loading)")
        .unwrap()
        .0;
    let script = home.path().join("docker-cleanup-warning.zsh");
    fs::write(&script, section).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // The boot time comes from a scripted sysctl so fresh CI machines behave like long-running ones.
    let bin = home.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(
        bin.join("sysctl"),
        "#!/bin/sh\necho \"{ sec = $FAKE_BOOT, usec = 0 } Thu Jan  1 00:00:00 1970\"\n",
    )
    .unwrap();
    fs::set_permissions(bin.join("sysctl"), fs::Permissions::from_mode(0o755)).unwrap();
    let warns = |interactive: bool, booted: u64| {
        let mut shell = Command::new("zsh");
        shell.arg("-f");
        if interactive {
            shell.arg("-i");
        }
        let out = shell
            .args(["-c", "source \"$1\"", "verification"])
            .arg(&script)
            .env("HOME", home.path())
            .env("FAKE_BOOT", booted.to_string())
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        text(&out).contains("scheduled Docker image cleanup has not succeeded")
    };
    let long_ago = now - 7 * 86_400;
    let agents = home.path().join("Library/LaunchAgents");
    let stamp = home
        .path()
        .join(".local/state/workctl/docker-image-clean.succeeded");
    fs::create_dir_all(stamp.parent().unwrap()).unwrap();

    assert!(
        !warns(true, long_ago),
        "no agent installed, nothing to watch"
    );
    fs::create_dir_all(&agents).unwrap();
    fs::write(
        agents.join("io.github.alexandersumer.workctl.docker-image-clean.plist"),
        "",
    )
    .unwrap();
    assert!(warns(true, long_ago), "an agent that never succeeded");
    assert!(!warns(false, long_ago), "scripts stay quiet");
    assert!(
        !warns(true, now - 600),
        "a restart gets its first hourly turn"
    );

    fs::write(&stamp, (now - 3600).to_string()).unwrap();
    assert!(!warns(true, long_ago), "a recent success");
    fs::write(&stamp, (now - 4 * 3600).to_string()).unwrap();
    assert!(warns(true, long_ago), "three missed hours");
    fs::write(&stamp, "garbage").unwrap();
    assert!(
        warns(true, long_ago),
        "an unreadable heartbeat is not a success"
    );
}
#[cfg(target_os = "macos")]
#[test]
fn install_manages_the_docker_cleanup_launch_agent_and_never_loads_an_isolated_home() {
    let home = tempfile::tempdir().unwrap();
    let install = || {
        Command::new(env!("CARGO_BIN_EXE_workstation-tools"))
            .args(["install-workctl", "--home"])
            .arg(home.path())
            .output()
            .unwrap()
    };
    // The installed executable compares managed files with itself.
    let drift = || {
        let out = Command::new(home.path().join(".local/bin/workctl"))
            .args(["doctor", "--json", "--home"])
            .arg(home.path())
            .output()
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        value["checks"]["managed_installation"]["errors"].clone()
    };
    let out = install();
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("Installed launch agent"));
    assert!(
        !text(&out).contains("Loaded launch agent"),
        "{}",
        text(&out)
    );
    let agent = home
        .path()
        .join("Library/LaunchAgents/io.github.alexandersumer.workctl.docker-image-clean.plist");
    let plist = fs::read_to_string(&agent).unwrap();
    assert!(plist.contains("/.local/bin/workctl</string>\n    <string>docker</string>"));
    assert_eq!(
        fs::metadata(&agent).unwrap().permissions().mode() & 0o777,
        0o644
    );
    let lint = Command::new("/usr/bin/plutil")
        .arg("-lint")
        .arg(&agent)
        .output()
        .unwrap();
    assert!(lint.status.success(), "{}", text(&lint));
    assert_eq!(drift(), serde_json::json!([]));

    let out = install();
    assert!(out.status.success(), "{}", text(&out));
    assert!(!text(&out).contains("Installed launch agent"));

    fs::write(&agent, "edited").unwrap();
    assert!(drift()[0].as_str().unwrap().contains("launch agent"));
    assert!(install().status.success());
    assert_eq!(fs::read_to_string(&agent).unwrap(), plist);

    fs::remove_file(&agent).unwrap();
    fs::create_dir(&agent).unwrap();
    let out = install();
    assert!(!out.status.success());
    assert!(text(&out).contains("launch agent is not a regular file"));
    assert!(agent.is_dir());
    // Ownership is settled before any managed file changes.
    assert!(!text(&out).contains("Installed workctl"));
}
#[test]
fn reset_json_is_one_document_and_success_leaves_no_diagnostics() {
    let f = Fixture::new();
    let runtime = f.temp.path().join("runtime");
    fs::create_dir(&runtime).unwrap();
    let out = env(&mut Command::new(BIN))
        .args(["git", "reset", "--json", "--attempts", "1"])
        .arg(&f.repo)
        .env("TMPDIR", &runtime)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["schema_version"], 1);
    assert_eq!(r["summary"]["succeeded"], 1);
    assert!(r["diagnostics"].is_null());
    assert_eq!(fs::read_dir(runtime).unwrap().count(), 0);
}

fn orphan(f: &Fixture) -> PathBuf {
    let path = f
        .temp
        .path()
        .canonicalize()
        .unwrap()
        .join("orphan with spaces");
    git(
        &f.repo,
        &["worktree", "add", "--detach", path.to_str().unwrap()],
    );
    let registration = PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"]));
    fs::remove_dir_all(registration).unwrap();
    fs::write(path.join("precious"), "uncommitted work\n").unwrap();
    path
}

fn json_output(command: &mut Command, code: i32) -> serde_json::Value {
    let out = command.output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{}", text(&out));
    assert!(!out.stdout.contains(&0x1b));
    assert!(!out.stderr.contains(&0x1b));
    serde_json::from_slice(&out.stdout).expect("stdout is one JSON document")
}

#[test]
fn orphan_discovery_reset_continues_without_entering_or_modifying_orphans() {
    let f = Fixture::new();
    let path = orphan(&f);
    let marker = fs::read(path.join(".git")).unwrap();
    // A repository below the orphan must never become an independent reset target.
    let nested = path.join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-b", "main"]);
    for list in [true, false] {
        let mut command = Command::new(BIN);
        env(&mut command).args(["git", "reset", "--json", "--attempts", "1"]);
        if list {
            command.arg("--list");
        }
        let r = json_output(command.arg(f.temp.path()).arg(f.temp.path()), 0);
        assert_eq!(r["skipped"].as_array().unwrap().len(), 1);
        assert_eq!(r["skipped"][0]["path"], path.to_str().unwrap());
        assert_eq!(
            r["skipped"][0]["path_bytes"],
            serde_json::json!(path.as_os_str().as_encoded_bytes())
        );
        assert!(r["skipped"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("missing worktree registration"));
        assert_eq!(
            r["excluded"],
            serde_json::json!([f.worktree.canonicalize().unwrap().to_str().unwrap()])
        );
        if list {
            assert_eq!(
                r["checkouts"],
                serde_json::json!([f.repo.canonicalize().unwrap().to_str().unwrap()])
            );
            assert!(!f.repo.join(".git/FETCH_HEAD").exists());
        } else {
            assert_eq!(r["summary"]["succeeded"], 1);
            assert_eq!(r["results"].as_array().unwrap().len(), 1);
        }
        assert_eq!(fs::read(path.join(".git")).unwrap(), marker);
        assert_eq!(
            fs::read_to_string(path.join("precious")).unwrap(),
            "uncommitted work\n"
        );
        assert!(nested.join(".git").is_dir());
        f.unchanged();
    }
}

#[test]
fn orphan_discovery_cleanup_continues_and_preserves_orphan_data() {
    let f = Fixture::new();
    let path = orphan(&f);
    let marker = fs::read(path.join(".git")).unwrap();
    let nested = path.join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-b", "main"]);
    let head = git(&f.worktree, &["rev-parse", "HEAD"]);
    for apply in [false, true] {
        let mut command = Command::new(BIN);
        env(&mut command).args(["git", "worktree", "clean", "--json"]);
        if apply {
            command.arg("--apply");
        }
        let r = json_output(command.arg(f.temp.path()).arg(f.temp.path()), 0);
        assert_eq!(r["skipped"].as_array().unwrap().len(), 1);
        assert_eq!(r["skipped"][0]["path"], path.to_str().unwrap());
        assert_eq!(r["summary"]["skipped"], 1);
        assert_eq!(r["results"].as_array().unwrap().len(), 1);
        assert_eq!(
            r["results"][0]["status"],
            if apply { "removed" } else { "would remove" }
        );
        assert_eq!(fs::read(path.join(".git")).unwrap(), marker);
        assert_eq!(
            fs::read_to_string(path.join("precious")).unwrap(),
            "uncommitted work\n"
        );
        assert!(nested.join(".git").is_dir());
    }
    assert!(!f.worktree.exists());
    assert_eq!(
        git(
            &f.repo,
            &["rev-parse", &format!("refs/workctl/cleanup/{head}")]
        ),
        head
    );
}

#[test]
fn orphan_discovery_explicit_inputs_fail_before_any_mutation_even_with_overlap() {
    let f = Fixture::new();
    let path = orphan(&f);
    let subdir = path.join("subdir");
    fs::create_dir(&subdir).unwrap();
    let marker = fs::read_to_string(path.join(".git")).unwrap();
    let target = marker.strip_prefix("gitdir: ").unwrap().trim_end();
    let refs = git(&f.repo, &["for-each-ref"]);
    for operation in [
        vec!["git", "reset"],
        vec!["git", "worktree", "clean", "--apply"],
    ] {
        for explicit in [&path, &subdir] {
            for reverse in [false, true] {
                let mut command = Command::new(BIN);
                env(&mut command).args(&operation).arg("--json");
                let paths = if reverse {
                    [explicit.as_path(), f.temp.path()]
                } else {
                    [f.temp.path(), explicit.as_path()]
                };
                let r = json_output(command.args(paths), 1);
                assert!(
                    r["error"]
                        .as_str()
                        .unwrap()
                        .contains("missing Git metadata"),
                    "{r}"
                );
                assert!(r["error"].as_str().unwrap().contains(target), "{r}");
                assert!(!f.repo.join(".git/FETCH_HEAD").exists());
                assert_eq!(git(&f.repo, &["for-each-ref"]), refs);
                f.unchanged();
            }
        }
    }
}

#[test]
fn orphan_discovery_relative_gitfiles_non_utf8_paths_and_duplicates_are_stable() {
    use std::os::unix::ffi::OsStringExt;
    let f = Fixture::new();
    let original = orphan(&f);
    let marker = fs::read_to_string(original.join(".git")).unwrap();
    let target = Path::new(marker.strip_prefix("gitdir: ").unwrap().trim_end());
    let relative = Path::new("../main/.git/worktrees").join(target.file_name().unwrap());
    fs::write(
        original.join(".git"),
        format!("gitdir: {}\r\n", relative.display()),
    )
    .unwrap();
    let name = if cfg!(target_os = "linux") {
        b"orphan-\xff-\n".to_vec()
    } else {
        "orphan-\n-é".as_bytes().to_vec()
    };
    let path = f
        .temp
        .path()
        .canonicalize()
        .unwrap()
        .join(std::ffi::OsString::from_vec(name));
    fs::rename(&original, &path).unwrap();
    let other = orphan(&f);
    let before = fs::read(path.join(".git")).unwrap();
    let nested_scope = f.temp.path().canonicalize().unwrap().join("scope");
    fs::create_dir(&nested_scope).unwrap();
    // Overlapping containers must report each orphan once, in a stable path order.
    for operation in [
        vec!["git", "reset", "--list"],
        vec!["git", "worktree", "clean"],
    ] {
        let mut command = Command::new(BIN);
        env(&mut command).args(operation).arg("--json");
        let r = json_output(
            command
                .arg(&nested_scope)
                .arg(f.temp.path())
                .arg(f.temp.path()),
            0,
        );
        let skipped = r["skipped"].as_array().unwrap();
        let expected = [&other, &path];
        assert_eq!(skipped.len(), expected.len());
        for (row, path) in skipped.iter().zip(expected) {
            assert_eq!(
                row["path_bytes"],
                serde_json::json!(path.as_os_str().as_encoded_bytes())
            );
        }
        assert_eq!(fs::read(path.join(".git")).unwrap(), before);
        assert!(path.join("precious").exists());
    }
}

#[test]
fn orphan_discovery_empty_target_sets_report_skips_in_text_and_json() {
    let f = Fixture::new();
    let original = orphan(&f);
    let scope = f.temp.path().canonicalize().unwrap().join("scope");
    fs::create_dir(&scope).unwrap();
    let path = scope.join("orphan");
    fs::rename(original, &path).unwrap();
    let marker = fs::read_to_string(path.join(".git")).unwrap();
    let missing_registration = marker.strip_prefix("gitdir: ").unwrap().trim_end();
    // Also cover the common repository having no remaining registrations directory.
    git(
        &f.repo,
        &["worktree", "remove", f.worktree.to_str().unwrap()],
    );
    for operation in [
        vec!["git", "reset", "--list"],
        vec!["git", "reset"],
        vec!["git", "worktree", "clean"],
        vec!["git", "worktree", "clean", "--apply"],
    ] {
        for json in [false, true] {
            let mut command = Command::new(BIN);
            env(&mut command).args(&operation).arg(&scope);
            if json {
                command.arg("--json");
            }
            let out = command.output().unwrap();
            assert!(out.status.success(), "{}", text(&out));
            assert!(String::from_utf8_lossy(&out.stderr).contains("Skipped orphaned worktree"));
            assert!(String::from_utf8_lossy(&out.stderr).contains(path.to_str().unwrap()));
            assert!(
                String::from_utf8_lossy(&out.stderr).contains(missing_registration),
                "skip warning must identify the missing registration: {}",
                text(&out)
            );
            if json {
                let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(r["skipped"].as_array().unwrap().len(), 1);
                assert!(
                    r["skipped"][0]["reason"]
                        .as_str()
                        .unwrap()
                        .contains(missing_registration),
                    "JSON skip reason must identify the missing registration: {r}"
                );
                if r.get("results").is_some() {
                    assert!(r["results"].as_array().unwrap().is_empty());
                }
            }
            assert!(path.join("precious").exists());
            assert!(!f.repo.join(".git/FETCH_HEAD").exists());
        }
    }
}

#[test]
fn orphan_discovery_other_metadata_failures_are_not_silently_skipped() {
    for kind in [
        "malformed",
        "missing-common",
        "invalid-common",
        "arbitrary-target",
        "existing-corrupt-registration",
        "symlink-registration",
        "bad-common-config",
        "unreadable-marker",
        "symlink-marker",
        "dotdot-target",
    ] {
        let f = Fixture::new();
        let original = orphan(&f);
        let scope = f.temp.path().canonicalize().unwrap().join("scope");
        fs::create_dir(&scope).unwrap();
        let path = scope.join("broken");
        fs::rename(original, &path).unwrap();
        let marker = path.join(".git");
        let text = fs::read_to_string(&marker).unwrap();
        let target = PathBuf::from(text.strip_prefix("gitdir: ").unwrap().trim_end());
        match kind {
            "malformed" => fs::write(&marker, "invalid gitfile\n").unwrap(),
            "missing-common" => fs::write(
                &marker,
                format!(
                    "gitdir: {}/absent/worktrees/registration\n",
                    f.temp.path().display()
                ),
            )
            .unwrap(),
            "invalid-common" => {
                let common = f.temp.path().join("fake-common");
                fs::create_dir(&common).unwrap();
                fs::write(
                    &marker,
                    format!("gitdir: {}/worktrees/registration\n", common.display()),
                )
                .unwrap();
            }
            "arbitrary-target" => fs::write(&marker, "gitdir: ../absent\n").unwrap(),
            "existing-corrupt-registration" => fs::create_dir(&target).unwrap(),
            "symlink-registration" => symlink("absent", &target).unwrap(),
            "bad-common-config" => {
                fs::write(f.repo.join(".git/config"), "[invalid config\n").unwrap()
            }
            "unreadable-marker" => {
                fs::set_permissions(&marker, fs::Permissions::from_mode(0o000)).unwrap()
            }
            "symlink-marker" => {
                let saved = path.join("saved-gitfile");
                fs::rename(&marker, &saved).unwrap();
                symlink(saved, &marker).unwrap();
            }
            "dotdot-target" => fs::write(
                &marker,
                format!(
                    "gitdir: {}/absent/worktrees/..\n",
                    f.repo.join(".git").display()
                ),
            )
            .unwrap(),
            _ => unreachable!(),
        }
        for operation in [
            vec!["git", "reset", "--list"],
            vec!["git", "worktree", "clean", "--apply"],
        ] {
            let mut command = Command::new(BIN);
            env(&mut command).args(operation).arg("--json");
            let r = json_output(command.arg(&scope), 1);
            assert!(r["error"].is_string(), "{kind}: {r}");
            assert!(r.get("skipped").is_none(), "{kind}: {r}");
            assert!(path.join("precious").exists());
            assert!(f.worktree.exists());
            assert!(!f.repo.join(".git/FETCH_HEAD").exists());
        }
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
    }
}

#[test]
fn orphan_discovery_supports_native_gitfile_error_variants() {
    for gitfile_error in [false, true] {
        let f = Fixture::new();
        let path = orphan(&f);
        let marker = fs::read(path.join(".git")).unwrap();
        let head = git(&f.repo, &["rev-parse", "HEAD"]);
        let diagnostic = if gitfile_error {
            format!(
                "fatal: gitfile does not point to a valid repository: {}",
                path.join(".git").display()
            )
        } else {
            "fatal: not a git repository: (null)".to_owned()
        };
        let shim = f.shim(
            r#"if [ "$PWD" = "$PROBE_ORPHAN" ]; then
printf '%s\n' "$PROBE_DIAGNOSTIC" >&2
exit 128
fi"#,
        );
        for operation in [
            vec!["git", "reset", "--list"],
            vec!["git", "worktree", "clean", "--apply"],
        ] {
            let mut command = Command::new(BIN);
            env(&mut command).args(operation).arg("--json");
            command
                .env("PROBE_ORPHAN", &path)
                .env("PROBE_DIAGNOSTIC", &diagnostic)
                .env(
                    "PATH",
                    format!("{}:{}", shim.display(), std::env::var("PATH").unwrap()),
                );
            let result = json_output(command.arg(f.temp.path()), 0);
            assert_eq!(result["skipped"].as_array().unwrap().len(), 1);
            assert_eq!(result["skipped"][0]["path"], path.to_str().unwrap());
            if result["operation"] == "git.reset.inspect" {
                assert_eq!(
                    result["checkouts"],
                    serde_json::json!([f.repo.canonicalize().unwrap()])
                );
                f.unchanged();
            } else {
                assert_eq!(result["summary"]["removed"], 1);
                assert!(!f.worktree.exists());
            }
            assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), head);
            assert_eq!(fs::read(path.join(".git")).unwrap(), marker);
            assert_eq!(
                fs::read_to_string(path.join("precious")).unwrap(),
                "uncommitted work\n"
            );
        }
    }
}

#[test]
fn orphan_discovery_unrelated_git_failures_are_not_reclassified_as_skips() {
    let f = Fixture::new();
    let path = orphan(&f);
    let shim = f.shim(
        r#"if [ "$PWD" = "$PROBE_ORPHAN" ]; then
echo 'fatal: injected configuration failure' >&2
exit 128
fi"#,
    );
    for operation in [
        vec!["git", "reset", "--list"],
        vec!["git", "worktree", "clean", "--apply"],
    ] {
        let mut command = Command::new(BIN);
        env(&mut command).args(operation).arg("--json");
        command.env("PROBE_ORPHAN", &path).env(
            "PATH",
            format!("{}:{}", shim.display(), std::env::var("PATH").unwrap()),
        );
        let r = json_output(command.arg(f.temp.path()), 1);
        assert!(r["error"]
            .as_str()
            .unwrap()
            .contains("injected configuration failure"));
        assert!(r.get("skipped").is_none());
        f.unchanged();
        assert!(!f.repo.join(".git/FETCH_HEAD").exists());
    }
}

#[test]
fn orphan_discovery_cleanup_never_selects_skipped_paths_through_other_registrations() {
    let mut f = Fixture::new();
    let root = f.temp.path().canonicalize().unwrap();
    let path = root.join("orphan");
    let peer = root.join("orphan-linked-peer");
    git(
        &f.repo,
        &[
            "worktree",
            "move",
            f.worktree.to_str().unwrap(),
            peer.to_str().unwrap(),
        ],
    );
    f.worktree = peer;
    let primary_peer = root.join("orphan-primary-peer");
    git(
        &root,
        &[
            "clone",
            f.remote.to_str().unwrap(),
            primary_peer.to_str().unwrap(),
        ],
    );
    git(
        &f.repo,
        &["worktree", "add", "--detach", path.to_str().unwrap()],
    );
    let admin = PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"]));
    let alias = admin.with_file_name("renamed-registration");
    fs::rename(&admin, &alias).unwrap();
    let nested = path.join("registered-nested");
    git(
        &f.repo,
        &["worktree", "add", "--detach", nested.to_str().unwrap()],
    );
    fs::write(path.join("precious"), "preserve\n").unwrap();
    let marker = fs::read(path.join(".git")).unwrap();
    let mut reset = Command::new(BIN);
    env(&mut reset).args(["git", "reset", "--list", "--json"]);
    let listed = json_output(reset.arg(&primary_peer).arg(&root), 0);
    assert_eq!(listed["skipped"].as_array().unwrap().len(), 1);
    let mut expected = vec![f.repo.canonicalize().unwrap(), primary_peer.clone()];
    expected.sort();
    assert_eq!(listed["checkouts"], serde_json::json!(expected));
    assert!(!f.repo.join(".git/FETCH_HEAD").exists());
    assert!(!primary_peer.join(".git/FETCH_HEAD").exists());
    let mut cleanup = Command::new(BIN);
    env(&mut cleanup).args(["git", "worktree", "clean", "--json"]);
    let preview = json_output(cleanup.arg(&f.worktree).arg(&root), 0);
    assert_eq!(preview["summary"]["skipped"], 1);
    assert_eq!(
        preview["summary"]["would_remove"], 1,
        "a sibling sharing an orphan's name prefix must remain eligible: {preview}"
    );
    assert_eq!(preview["results"].as_array().unwrap().len(), 1);
    assert_eq!(
        preview["results"][0]["path_bytes"],
        serde_json::json!(f.worktree.as_os_str().as_encoded_bytes())
    );
    f.unchanged();
    // Even explicit discard approval cannot turn a discovery exclusion into a target.
    for option in ["--discard-local", "--discard-ignored", "--preserve-commits"] {
        let mut command = Command::new(BIN);
        env(&mut command)
            .args(["git", "worktree", "clean", "--apply", "--json", option])
            .arg(&path);
        let r = json_output(command.arg(f.temp.path()), 1);
        assert!(r["error"]
            .as_str()
            .unwrap()
            .contains("not a selected linked worktree"));
        f.unchanged();
    }
    let mut command = Command::new(BIN);
    env(&mut command).args(["git", "worktree", "clean", "--apply", "--json"]);
    let r = json_output(command.arg(f.temp.path()), 0);
    assert_eq!(r["summary"]["skipped"], 1);
    assert_eq!(r["summary"]["removed"], 1);
    assert_eq!(r["results"].as_array().unwrap().len(), 1);
    assert_eq!(
        r["results"][0]["path_bytes"],
        serde_json::json!(f.worktree.as_os_str().as_encoded_bytes())
    );
    assert_eq!(r["results"][0]["status"], "removed");
    assert!(!f.worktree.exists());
    assert!(primary_peer.join("file").is_file());
    assert_eq!(fs::read(path.join(".git")).unwrap(), marker);
    assert!(path.join("precious").is_file());
    assert!(alias.is_dir());
    assert!(nested.join(".git").is_file());
}

#[test]
fn orphan_discovery_explicit_nested_repositories_cannot_override_a_container_skip() {
    let f = Fixture::new();
    let path = orphan(&f);
    let nested = path.join("nested-primary");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-b", "main"]);
    let refs = git(&f.repo, &["for-each-ref"]);
    for operation in [
        vec!["git", "reset", "--list"],
        vec!["git", "reset"],
        vec!["git", "worktree", "clean", "--apply"],
    ] {
        for reverse in [true, false] {
            let mut command = Command::new(BIN);
            env(&mut command).args(&operation).arg("--json");
            let paths = if reverse {
                [nested.as_path(), f.temp.path()]
            } else {
                [f.temp.path(), nested.as_path()]
            };
            let r = json_output(command.args(paths), 1);
            assert!(
                r["error"]
                    .as_str()
                    .unwrap()
                    .contains("explicit target is inside skipped orphaned worktree"),
                "{r}"
            );
            assert_eq!(git(&f.repo, &["for-each-ref"]), refs);
            assert!(!f.repo.join(".git/FETCH_HEAD").exists());
            assert!(path.join("precious").is_file());
            f.unchanged();
        }
    }
}

fn terminal(mut command: Command, width: u16) -> (i32, Vec<u8>) {
    use std::io::Read;
    use std::os::fd::FromRawFd;
    let mut master = -1;
    let mut slave = -1;
    let mut size = libc::winsize {
        ws_row: 24,
        ws_col: width,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        },
        0
    );
    let mut master = unsafe { fs::File::from_raw_fd(master) };
    let slave = unsafe { fs::File::from_raw_fd(slave) };
    command
        .stdin(Stdio::null())
        .stdout(slave.try_clone().unwrap())
        .stderr(slave.try_clone().unwrap());
    let mut child = command.spawn().unwrap();
    drop(command);
    drop(slave);
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            match master.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => bytes.extend_from_slice(&buffer[..n]),
                Err(e) if e.raw_os_error() == Some(libc::EIO) => break,
                Err(e) => panic!("PTY read: {e}"),
            }
        }
        bytes
    });
    let code = child.wait().unwrap().code().unwrap();
    (code, reader.join().unwrap())
}
#[test]
fn terminal_and_redirected_rendering_preserve_paths_and_color_disabled_status_words() {
    let f = Fixture::new();
    for width in [28, 80] {
        let mut cmd = Command::new(BIN);
        env(&mut cmd);
        cmd.env("TERM", "xterm")
            .args(["git", "worktree", "clean"])
            .arg(&f.worktree);
        let (code, bytes) = terminal(cmd, width);
        assert_eq!(code, 0);
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains(f.worktree.to_str().unwrap()), "{text}");
        assert!(text.contains("would remove"), "{text}");
        assert!(
            !text.contains("\x1b[32m"),
            "NO_COLOR must suppress status color"
        );
        f.unchanged();
    }
    let mut cmd = Command::new(BIN);
    env(&mut cmd);
    cmd.env_remove("NO_COLOR")
        .env_remove("CLICOLOR")
        .env("TERM", "xterm")
        .args(["git", "worktree", "clean"])
        .arg(&f.worktree);
    let (code, bytes) = terminal(cmd, 80);
    assert_eq!(code, 0);
    assert!(bytes.windows(5).any(|b| b == b"\x1b[32m"));
    let out = env(&mut Command::new(BIN))
        .args(["git", "worktree", "clean"])
        .arg(&f.worktree)
        .env("COLUMNS", "28")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains(f.worktree.to_str().unwrap()));
    assert!(!out.stdout.contains(&0x1b));
    assert!(!out.stderr.contains(&0x1b));
}
#[test]
fn cleanup_closed_output_and_initialized_submodules_never_authorize_removal() {
    let f = Fixture::new();
    let mut child = f
        .command(&[])
        .arg(&f.worktree)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    f.unchanged();
    let oid = git(&f.repo, &["rev-parse", "HEAD"]);
    git(
        &f.worktree,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{oid},submodule"),
        ],
    );
    git(&f.worktree, &["commit", "-m", "submodule"]);
    git(&f.worktree, &["push", "origin", "feature"]);
    fs::create_dir(f.worktree.join("submodule")).unwrap();
    git(&f.worktree.join("submodule"), &["init"]);
    let r = f.result(
        &["--apply", "--discard-local", f.worktree.to_str().unwrap()],
        1,
    );
    assert!(r["results"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("unsupported nested repository"));
    assert!(f.worktree.join("submodule/.git").is_dir());
    assert_eq!(r["summary"]["removed"], 0);
    f.unchanged();
}
#[test]
fn json_preserves_filesystem_path_bytes_without_terminal_decoration() {
    use std::os::unix::ffi::OsStringExt;
    let f = Fixture::new();
    let path = f
        .temp
        .path()
        .join(std::ffi::OsString::from_vec(if cfg!(target_os = "linux") {
            b"linked-\xff".to_vec()
        } else {
            "linked-\n-é".as_bytes().to_vec()
        }));
    let out = env(Command::new("git").current_dir(&f.repo))
        .args(["worktree", "move"])
        .arg(&f.worktree)
        .arg(&path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let out = f.command(&[]).arg(&path).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let bytes = r["results"][0]["path_bytes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_u64().unwrap() as u8)
        .collect::<Vec<_>>();
    assert_eq!(
        bytes,
        path.canonicalize().unwrap().as_os_str().as_encoded_bytes()
    );
}

#[test]
fn failed_publication_redacts_url_credentials_in_human_and_json_diagnostics() {
    let f = Fixture::new();
    git(
        &f.repo,
        &[
            "remote",
            "set-url",
            "origin",
            "unsupported://private-user:workctl-secret@host/repo",
        ],
    );
    for args in [vec!["--apply"], vec!["--apply", "--json", "--verbose"]] {
        let out = f.command(&args).arg(&f.worktree).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        assert!(text(&out).contains("[redacted]@host"), "{}", text(&out));
        assert!(!text(&out).contains("workctl-secret"));
        assert!(!text(&out).contains("private-user"));
        f.unchanged();
    }
}

#[test]
fn cleanup_reports_post_removal_errors_from_verified_state() {
    let real_git = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let real_git = String::from_utf8(real_git.stdout).unwrap();
    for (mode, expected, removed) in [
        ("after", "removed", true),
        ("before", "failed", false),
        ("verify", "unverified", true),
    ] {
        for json in [true, false] {
            let f = Fixture::new();
            let bin = f.temp.path().join("bin");
            fs::create_dir(&bin).unwrap();
            let wrapper = bin.join("git");
            fs::write(&wrapper, r#"#!/bin/sh
case "$*" in
  *"worktree remove"*)
    echo attempted >> "$PROBE_ATTEMPTS"
    if [ "$PROBE_MODE" = before ]; then echo injected refusal >&2; exit 1; fi
    "$REAL_GIT" "$@" || exit $?
    touch "$PROBE_STAMP"
    if [ "$PROBE_MODE" = after ]; then echo injected reporting failure >&2; exit 1; fi
    exit 0;;
  *"worktree list"*)
    if [ "$PROBE_MODE" = verify ] && [ -f "$PROBE_STAMP" ]; then echo injected verification failure >&2; exit 1; fi;;
esac
exec "$REAL_GIT" "$@"
"#).unwrap();
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
            let attempts = f.temp.path().join("attempts");
            let canonical_path = f.worktree.canonicalize().unwrap();
            let mut command = Command::new(BIN);
            env(&mut command).args(["git", "worktree", "clean", "--apply"]);
            if json {
                command.arg("--json");
            }
            let out = command
                .arg(&f.worktree)
                .env(
                    "PATH",
                    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
                )
                .env("REAL_GIT", real_git.trim())
                .env("PROBE_MODE", mode)
                .env("PROBE_STAMP", f.temp.path().join("stamp"))
                .env("PROBE_ATTEMPTS", &attempts)
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(1), "{}", text(&out));
            if json {
                let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(r["results"][0]["status"], expected, "{mode}: {r}");
                assert_eq!(r["schema_version"], 2);
                assert_eq!(r["status"], "failed");
                assert_eq!(r["summary"]["blocked"], 0);
                assert_eq!(r["summary"]["errors"], 1);
                assert_eq!(r["summary"]["removed"], usize::from(expected == "removed"));
                assert_eq!(r["summary"]["failed"], usize::from(expected == "failed"));
                assert_eq!(
                    r["summary"]["unverified"],
                    usize::from(expected == "unverified")
                );
                assert!(r["results"][0]["evidence"]["head"].is_string());
                assert!(r["results"][0]["reason"].is_string());
                assert!(!out.stdout.contains(&0x1b));
            } else {
                let output = String::from_utf8(out.stdout).unwrap();
                assert!(
                    output.contains(&format!("{expected}: {}", canonical_path.display())),
                    "{output}"
                );
                assert!(output.contains("Completed with errors"));
                assert!(output.contains("0 blocked"));
            }
            assert_eq!(f.worktree.exists(), !removed);
            let registrations = git(&f.repo, &["worktree", "list", "--porcelain"]);
            assert_eq!(
                registrations.contains(f.worktree.to_str().unwrap()),
                !removed
            );
            assert_eq!(fs::read_to_string(attempts).unwrap(), "attempted\n");
            assert!(f.repo.exists());
        }
    }
}

#[test]
fn revalidation_preserves_local_data_created_during_final_publication() {
    let f = Fixture::new();
    let head = git(&f.worktree, &["rev-parse", "HEAD"]);
    let notes = f.worktree.join("late-notes");
    let fetches = f.temp.path().join("fetches");
    let attempted = f.temp.path().join("removal-attempted");
    let bin = f.shim(
        r#"for arg in "$@"; do
  if [ "$arg" = fetch ]; then
    if [ -f "$PROBE_FETCHES" ]; then printf 'precious\n' > "$PROBE_NOTES"; fi
    echo fetch >> "$PROBE_FETCHES"
  fi
  if [ "$arg" = remove ]; then touch "$PROBE_ATTEMPTED"; fi
done"#,
    );
    let mut cmd = f.command(&["--apply", "--discard-local"]);
    cmd.arg(&f.worktree)
        .arg(&f.worktree)
        .env("PROBE_FETCHES", &fetches)
        .env("PROBE_NOTES", &notes)
        .env("PROBE_ATTEMPTED", &attempted);
    with_shim(&mut cmd, &bin);
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["status"], "blocked");
    assert_eq!(r["results"][0]["status"], "blocked");
    assert_eq!(r["summary"]["blocked"], 1);
    assert_eq!(r["summary"]["removed"], 0);
    assert_eq!(r["summary"]["errors"], 0);
    assert!(r["results"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("changed"));
    assert_eq!(fs::read_to_string(fetches).unwrap(), "fetch\nfetch\n");
    assert!(
        !attempted.exists(),
        "changed data must block before removal"
    );
    assert_eq!(fs::read_to_string(notes).unwrap(), "precious\n");
    assert_eq!(git(&f.worktree, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    f.unchanged();
}

#[test]
fn cancellation_after_native_removal_reports_unverified_and_releases_lock() {
    use std::os::unix::process::CommandExt;
    let f = Fixture::new();
    let head = git(&f.worktree, &["rev-parse", "HEAD"]);
    let started = f.temp.path().join("removed");
    let release = f.temp.path().join("release");
    let escaped = f.temp.path().join("escaped");
    let attempts = f.temp.path().join("attempts");
    let bin = f.shim(r#"case "$*" in
  *'worktree remove'*)
    echo attempted >> "$PROBE_ATTEMPTS"
    "$REAL_GIT" "$@" || exit $?
    (touch "$PROBE_STARTED"; while [ ! -f "$PROBE_RELEASE" ]; do sleep 0.05; done; touch "$PROBE_ESCAPED") &
    sleep 30
    exit 0;;
esac"#);
    let timeout = common::secs(30).to_string();
    let mut cmd = f.command(&["--apply", "--timeout", timeout.as_str()]);
    cmd.arg(&f.worktree)
        .env("REAL_GIT", git_program())
        .env("PROBE_ATTEMPTS", &attempts)
        .env("PROBE_STARTED", &started)
        .env("PROBE_RELEASE", &release)
        .env("PROBE_ESCAPED", &escaped)
        .process_group(0);
    with_shim(&mut cmd, &bin);
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Reaching removal is setup, bounded by the existing command timeout.
    // Cancellation responsiveness gets its own budget below.
    let deadline = Instant::now() + common::time(30);
    while !started.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let reached_removal = started.exists();
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    let deadline = Instant::now() + common::time(10);
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let timed_out = child.try_wait().unwrap().is_none();
    if timed_out {
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        reached_removal,
        "fixture did not reach native removal: {}",
        text(&out)
    );
    assert!(
        !timed_out,
        "cleanup must stop promptly after native removal: {}",
        text(&out)
    );
    assert_eq!(out.status.code(), Some(130), "{}", text(&out));
    let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["status"], "interrupted");
    assert_eq!(r["results"][0]["status"], "unverified");
    assert_eq!(r["summary"]["removed"], 0);
    assert_eq!(r["summary"]["blocked"], 0);
    assert_eq!(r["summary"]["interrupted"], 0);
    assert_eq!(r["summary"]["unverified"], 1);
    assert_eq!(r["summary"]["errors"], 1);
    assert_eq!(r["results"][0]["evidence"]["head"], head);
    assert!(r["results"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("Interrupted"));
    assert!(!f.worktree.exists());
    assert!(
        !git(&f.repo, &["worktree", "list", "--porcelain"]).contains(f.worktree.to_str().unwrap())
    );
    assert_eq!(fs::read_to_string(attempts).unwrap(), "attempted\n");
    fs::write(release, "release\n").unwrap();
    std::thread::sleep(common::time(3));
    assert!(
        !escaped.exists(),
        "removal descendants must not survive cancellation"
    );
    let next = f.command(&[]).arg(&f.repo).output().unwrap();
    assert!(
        next.status.success(),
        "common-directory lock must be released: {}",
        text(&next)
    );
    assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), head);
}

#[test]
fn empty_cleanup_announces_discovery_without_execution_activity() {
    let root = tempfile::tempdir().unwrap();
    for apply in [false, true] {
        for json in [false, true] {
            let mut cmd = Command::new(BIN);
            env(&mut cmd).args(["git", "worktree", "clean"]);
            if apply {
                cmd.arg("--apply");
            }
            if json {
                cmd.arg("--json");
            }
            let out = cmd.arg(root.path()).output().unwrap();
            assert!(out.status.success(), "{}", text(&out));
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                "Discovering worktrees…\n",
                "{}",
                text(&out)
            );
            if json {
                let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(r["status"], if apply { "completed" } else { "planned" });
                assert_eq!(r["results"], serde_json::json!([]));
                for key in [
                    "removed",
                    "would_remove",
                    "blocked",
                    "failed",
                    "unverified",
                    "errors",
                    "interrupted",
                ] {
                    assert_eq!(r["summary"][key], 0);
                }
            } else {
                let output = String::from_utf8_lossy(&out.stdout);
                assert!(!output.contains("\n\n\n"), "{output}");
                assert!(output.contains(if apply { "Completed" } else { "Removal plan" }));
                assert!(output.contains(if apply { "0 removed" } else { "0 would remove" }));
            }
        }
    }
}

#[test]
fn doctor_startup_failure_still_emits_a_structured_result() {
    let root = tempfile::tempdir().unwrap();
    let deleted = root.path().join("deleted-cwd");
    fs::create_dir(&deleted).unwrap();
    let out = env(&mut Command::new("/bin/sh"))
        .args([
            "-c",
            r#"cd "$1" && rmdir "$1" && exec "$2" doctor --json"#,
            "probe",
        ])
        .arg(&deleted)
        .arg(BIN)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let r: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("failed doctor must emit one JSON result");
    assert_eq!(r["schema_version"], 1);
    assert_eq!(r["operation"], "doctor");
    assert_eq!(r["status"], "failed");
    assert!(r["error"].as_str().is_some_and(|e| !e.is_empty()));
    assert!(!out.stdout.contains(&0x1b));
}

#[test]
fn doctor_git_version_is_safe_in_human_output() {
    let f = Fixture::new();
    let bin = f.shim(r#"if [ "$1" = --version ]; then printf 'git version 2.54.0\033[31m\rforged\n'; exit 0; fi"#);
    let mut cmd = Command::new(BIN);
    env(&mut cmd).arg("doctor");
    with_shim(&mut cmd, &bin);
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert!(!out.stdout.contains(&0x1b));
    assert!(!out.stdout.contains(&b'\r'));
    assert!(String::from_utf8_lossy(&out.stdout).contains("\\u{1b}"));
}

#[test]
fn discovery_is_visible_before_git_finishes_and_counts_toward_elapsed() {
    for operation in [vec!["git", "reset"], vec!["git", "worktree", "clean"]] {
        let f = Fixture::new();
        let sentinel = f.temp.path().join("discovering");
        let stderr = f.temp.path().join("stderr");
        let bin = f.shim(&format!(
            "if [ ! -f '{}' ]; then touch '{}'; sleep 2; fi",
            sentinel.display(),
            sentinel.display()
        ));
        let mut cmd = Command::new(BIN);
        env(&mut cmd).arg("--json").args(&operation).arg(&f.repo);
        with_shim(&mut cmd, &bin);
        let child = cmd
            .stdout(Stdio::piped())
            .stderr(fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + common::time(10);
        while !sentinel.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let early = fs::read_to_string(&stderr).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", text(&out));
        assert!(
            early.contains("Discovering"),
            "discovery must be visible before its first Git probe completes: {early:?}"
        );
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            result["summary"]["elapsed_seconds"].as_f64().unwrap() >= 2.0,
            "elapsed must include discovery: {result}"
        );
    }
}

#[test]
fn cancellation_during_discovery_reports_interruption_without_starting_mutation() {
    for operation in [
        vec!["git", "reset"],
        vec!["git", "worktree", "clean", "--apply"],
    ] {
        let f = Fixture::new();
        let sentinel = f.temp.path().join("discovering");
        let bin = f.shim(&format!("touch '{}'; sleep 30", sentinel.display()));
        let mut cmd = Command::new(BIN);
        env(&mut cmd).arg("--json").args(&operation).arg(&f.repo);
        with_shim(&mut cmd, &bin);
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + common::time(10);
        while !sentinel.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let reached_probe = sentinel.exists();
        unsafe {
            libc::kill(child.id() as i32, libc::SIGINT);
        }
        let deadline = Instant::now() + common::time(10);
        while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let timed_out = child.try_wait().unwrap().is_none();
        if timed_out {
            child.kill().unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert!(reached_probe && !timed_out, "{}", text(&out));
        assert_eq!(out.status.code(), Some(130), "{}", text(&out));
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["status"], "interrupted");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("Discovering"), "{stderr}");
        assert!(
            !stderr.contains("Resetting checkouts")
                && !stderr.contains("Revalidating and removing"),
            "{stderr}"
        );
        f.unchanged();
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }
}

#[test]
fn published_empty_gitlinks_are_eligible_without_discarding_submodule_data() {
    for mapped in [false, true] {
        let f = Fixture::new();
        let oid = git(&f.repo, &["rev-parse", "HEAD"]);
        git(
            &f.worktree,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{oid},submodule"),
            ],
        );
        fs::create_dir(f.worktree.join("submodule")).unwrap();
        if mapped {
            fs::write(
                f.worktree.join(".gitmodules"),
                "[submodule \"submodule\"]\npath = submodule\nurl = ../module.git\n",
            )
            .unwrap();
            git(&f.worktree, &["add", ".gitmodules"]);
        }
        git(&f.worktree, &["commit", "-m", "empty gitlink"]);
        git(&f.worktree, &["push", "origin", "feature"]);
        let r = f.result(&[], 0);
        assert_eq!(r["summary"]["would_remove"], 1);
        f.unchanged();
        let r = f.result(&["--apply"], 0);
        assert_eq!(r["summary"]["removed"], 1);
        assert!(!f.worktree.exists());
    }
}

#[test]
fn ignored_only_approval_never_discards_other_local_data() {
    for kind in ["ignored", "tracked", "untracked", "masked"] {
        let f = Fixture::new();
        fs::write(f.repo.join(".git/info/exclude"), "cache\n").unwrap();
        fs::write(f.worktree.join("cache"), "ignored data").unwrap();
        match kind {
            "tracked" => {
                fs::write(f.worktree.join("file"), "precious tracked").unwrap();
            }
            "untracked" => {
                fs::write(f.worktree.join("evidence"), "precious untracked").unwrap();
            }
            "masked" => {
                git(&f.worktree, &["update-index", "--assume-unchanged", "file"]);
                fs::write(f.worktree.join("file"), "masked data").unwrap();
            }
            _ => {}
        }
        let blocked = f.result(&[], 1);
        assert!(
            blocked["results"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("cache"),
            "{blocked}"
        );
        let ignored = f.worktree.to_str().unwrap();
        let code = if kind == "ignored" { 0 } else { 1 };
        let preview = f.result(&["--discard-ignored", ignored], code);
        assert_eq!(
            preview["summary"]["would_remove"],
            usize::from(kind == "ignored")
        );
        f.unchanged();
        let applied = f.result(&["--apply", "--discard-ignored", ignored], code);
        if kind == "ignored" {
            assert_eq!(applied["summary"]["removed"], 1);
            assert!(!f.worktree.exists());
        } else {
            assert_eq!(applied["summary"]["blocked"], 1);
            assert_eq!(
                fs::read_to_string(f.worktree.join("cache")).unwrap(),
                "ignored data"
            );
            f.unchanged();
        }
    }
}

#[test]
fn populated_gitlinks_and_private_module_stores_remain_protected() {
    for kind in ["populated", "private objects", "symlink"] {
        let f = Fixture::new();
        let oid = git(&f.repo, &["rev-parse", "HEAD"]);
        git(
            &f.worktree,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{oid},submodule"),
            ],
        );
        git(&f.worktree, &["commit", "-m", "gitlink"]);
        git(&f.worktree, &["push", "origin", "feature"]);
        let owned = PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
        let protected = match kind {
            "populated" => {
                let dir = f.worktree.join("submodule");
                fs::create_dir(&dir).unwrap();
                dir.join("precious")
            }
            "private objects" => {
                fs::create_dir_all(owned.join("modules/module/objects")).unwrap();
                owned.join("modules/module/objects/precious")
            }
            _ => {
                let dir = f.temp.path().join("outside");
                fs::create_dir(&dir).unwrap();
                symlink(&dir, f.worktree.join("submodule")).unwrap();
                dir.join("precious")
            }
        };
        fs::write(&protected, "precious data").unwrap();
        for approval in ["--discard-local", "--discard-ignored"] {
            let r = f.result(&["--apply", approval, f.worktree.to_str().unwrap()], 1);
            assert_eq!(r["summary"]["blocked"], 1, "{kind}: {r}");
            assert!(
                r["results"][0]["reason"]
                    .as_str()
                    .unwrap()
                    .contains("submodule"),
                "{kind}: {r}"
            );
            assert_eq!(fs::read_to_string(&protected).unwrap(), "precious data");
            f.unchanged();
        }
    }
}

#[test]
fn ignored_only_removal_keeps_native_git_protection_for_last_moment_untracked_files() {
    let f = Fixture::new();
    fs::write(f.repo.join(".git/info/exclude"), "cache\n").unwrap();
    fs::write(f.worktree.join("cache"), "ignored data").unwrap();
    let evidence = f.worktree.join("last-moment-evidence");
    let bin = f.shim(&format!(
        "case \"$*\" in *'worktree remove'*) printf precious > '{}' ;; esac",
        evidence.display()
    ));
    let mut cmd = f.command(&["--apply", "--discard-ignored", f.worktree.to_str().unwrap()]);
    with_shim(&mut cmd, &bin);
    let out = cmd.arg(&f.worktree).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["summary"]["removed"], 0);
    assert_eq!(r["summary"]["failed"], 1);
    assert_eq!(fs::read_to_string(evidence).unwrap(), "precious");
    f.unchanged();
}

#[test]
fn shallow_publication_uses_fresh_evidence_and_preserves_source_boundaries() {
    for unpublished in [false, true] {
        let mut f = Fixture::new();
        for revision in 1..=3 {
            fs::write(
                f.repo.join("file"),
                format!("published revision {revision}\n"),
            )
            .unwrap();
            git(&f.repo, &["add", "file"]);
            git(&f.repo, &["commit", "-m", "published revision"]);
        }
        git(&f.repo, &["push", "origin", "main"]);
        let shallow = f.temp.path().join("shallow primary");
        git(
            f.temp.path(),
            &[
                "clone",
                "--depth",
                "2",
                &format!("file://{}", f.remote.display()),
                shallow.to_str().unwrap(),
            ],
        );
        let linked = f.temp.path().join("shallow linked");
        git(
            &shallow,
            &[
                "worktree",
                "add",
                "-b",
                "shallow-feature",
                linked.to_str().unwrap(),
                "HEAD~1",
            ],
        );
        f.repo = shallow;
        f.worktree = linked;
        assert_eq!(
            git(&f.repo, &["rev-parse", "--is-shallow-repository"]),
            "true"
        );
        if unpublished {
            fs::write(f.worktree.join("file"), "unpublished data\n").unwrap();
            git(&f.worktree, &["add", "file"]);
            git(&f.worktree, &["commit", "-m", "unpublished"]);
        }
        let boundaries = fs::read(f.repo.join(".git/shallow")).unwrap();
        let refs = git(&f.repo, &["for-each-ref"]);
        let head = git(&f.worktree, &["rev-parse", "HEAD"]);
        let code = if unpublished { 1 } else { 0 };
        let plan = f.result(&[], code);
        assert_eq!(plan["summary"]["would_remove"], usize::from(!unpublished));
        f.unchanged();
        let applied = f.result(&["--apply"], code);
        assert_eq!(applied["summary"]["removed"], usize::from(!unpublished));
        assert_eq!(fs::read(f.repo.join(".git/shallow")).unwrap(), boundaries);
        assert_eq!(git(&f.repo, &["for-each-ref"]), refs);
        assert!(!f.repo.join(".git/FETCH_HEAD").exists());
        if unpublished {
            assert_eq!(git(&f.worktree, &["rev-parse", "HEAD"]), head);
            f.unchanged();
        } else {
            assert!(!f.worktree.exists());
        }
    }
}

#[test]
fn publication_handles_case_colliding_remote_refs_without_source_migration() {
    let mut f = Fixture::new();
    let quoted = f.temp.path().join("remote \"quoted\".git");
    fs::rename(&f.remote, &quoted).unwrap();
    f.remote = quoted;
    git(
        &f.repo,
        &["remote", "set-url", "origin", f.remote.to_str().unwrap()],
    );
    let old = git(&f.repo, &["rev-parse", "HEAD"]);
    fs::write(f.repo.join("file"), "new published\n").unwrap();
    git(&f.repo, &["add", "file"]);
    git(&f.repo, &["commit", "-m", "new published"]);
    git(&f.repo, &["push", "origin", "main"]);
    let new = git(&f.repo, &["rev-parse", "HEAD"]);
    // Packed refs can advertise both names on a case-insensitive filesystem.
    fs::write(f.remote.join("packed-refs"), format!("# pack-refs with: peeled fully-peeled sorted\n{old} refs/heads/Feature\n{new} refs/heads/feature\n{new} refs/heads/quoted\"name\n")).unwrap();
    let advertised = git(&f.repo, &["ls-remote", "--heads", "origin"]);
    assert!(advertised.contains("refs/heads/Feature") && advertised.contains("refs/heads/feature"));
    let config = fs::read(f.repo.join(".git/config")).unwrap();
    let refs = git(&f.repo, &["for-each-ref"]);
    let plan = f.result(&[], 0);
    assert_eq!(plan["summary"]["would_remove"], 1);
    f.unchanged();
    let applied = f.result(&["--apply"], 0);
    assert_eq!(applied["summary"]["removed"], 1);
    assert_eq!(fs::read(f.repo.join(".git/config")).unwrap(), config);
    assert_eq!(git(&f.repo, &["for-each-ref"]), refs);
    assert!(!f.repo.join(".git/FETCH_HEAD").exists());
}

#[test]
fn publication_resolves_opposing_url_rewrites_once() {
    let f = Fixture::new();
    let alias = format!("file://{}/unavailable.git", f.temp.path().display());
    let actual = format!("file://{}", f.remote.display());
    git(&f.repo, &["config", "remote.origin.url", &alias]);
    git(
        &f.repo,
        &["config", &format!("url.{actual}.insteadOf"), &alias],
    );
    git(
        &f.repo,
        &["config", &format!("url.{alias}.insteadOf"), &actual],
    );
    assert_eq!(git(&f.repo, &["remote", "get-url", "origin"]), actual);
    let global = f.temp.path().join("global-config");
    git(
        f.temp.path(),
        &[
            "config",
            "--file",
            global.to_str().unwrap(),
            &format!("url.{alias}.insteadOf"),
            &actual,
        ],
    );
    let refs = git(&f.repo, &["for-each-ref"]);
    for apply in [false, true] {
        let mut cmd = f.command(if apply { &["--apply"] } else { &[] });
        cmd.arg(&f.worktree).env("GIT_CONFIG_GLOBAL", &global);
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{}", text(&out));
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            result["summary"][if apply { "removed" } else { "would_remove" }],
            1
        );
        if !apply {
            f.unchanged();
        }
    }
    assert_eq!(git(&f.repo, &["for-each-ref"]), refs);
}

#[test]
fn publication_fetches_commit_evidence_without_unneeded_file_contents() {
    let f = Fixture::new();
    git(&f.remote, &["config", "uploadpack.allowFilter", "true"]);
    git(
        &f.repo,
        &[
            "remote",
            "set-url",
            "origin",
            &format!("file://{}", f.remote.display()),
        ],
    );
    // This published content is absent from the source alternate object store.
    let publisher = f.temp.path().join("publisher");
    git(
        f.temp.path(),
        &[
            "clone",
            f.remote.to_str().unwrap(),
            publisher.to_str().unwrap(),
        ],
    );
    fs::write(
        publisher.join("remote-only-blob"),
        vec![b'x'; 4 * 1024 * 1024],
    )
    .unwrap();
    git(&publisher, &["add", "."]);
    git(&publisher, &["commit", "-m", "remote content"]);
    git(&publisher, &["push", "origin", "main"]);
    let remote_blob = git(&publisher, &["rev-parse", "HEAD:remote-only-blob"]);
    let remote_tree = git(&publisher, &["rev-parse", "HEAD^{tree}"]);
    let packs = f.temp.path().join("evidence-packs");
    let bin = f.shim(
        r#"
case " $* " in
  *" fetch "*)
    "$REAL_GIT" "$@" || exit $?
    for arg in "$@"; do
      case "$arg" in */workctl-publication-*)
        "$REAL_GIT" --git-dir "$arg" cat-file --batch-all-objects --batch-check >> "$PACK_RECORD"
      ;; esac
    done
    exit 0
  ;;
esac
"#,
    );
    let mut cmd = f.command(&[]);
    cmd.arg(&f.worktree)
        .env("REAL_GIT", git_program())
        .env("PACK_RECORD", &packs);
    with_shim(&mut cmd, &bin);
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let packed = fs::read_to_string(&packs).unwrap();
    assert!(
        packed
            .lines()
            .any(|line| line.split_whitespace().nth(1) == Some("commit")),
        "{packed}"
    );
    assert!(
        !packed.contains(&remote_blob),
        "remote-only blob transferred: {packed}"
    );
    assert!(
        !packed.contains(&remote_tree),
        "remote-only tree transferred: {packed}"
    );
    f.unchanged();
}

#[test]
fn shallow_publication_tries_the_current_default_branch_before_all_remote_history() {
    let mut f = Fixture::new();
    let shallow = f.temp.path().join("shallow");
    git(
        f.temp.path(),
        &[
            "clone",
            "--depth",
            "1",
            &format!("file://{}", f.remote.display()),
            shallow.to_str().unwrap(),
        ],
    );
    let linked = f.temp.path().join("shallow-linked");
    git(
        &shallow,
        &[
            "worktree",
            "add",
            "-b",
            "shallow-feature",
            linked.to_str().unwrap(),
        ],
    );
    f.repo = shallow;
    f.worktree = linked;
    let bin = f.shim(r#"
case " $* " in
  *" fetch "*)
    case " $* " in *" +refs/heads/main:refs/remotes/evidence/"*) ;; *) echo 'unnecessary whole-remote deepening' >&2; exit 91;; esac
  ;;
esac
"#);
    let boundaries = fs::read(f.repo.join(".git/shallow")).unwrap();
    let mut cmd = f.command(&["--apply"]);
    cmd.arg(&f.worktree);
    with_shim(&mut cmd, &bin);
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["summary"]["removed"], 1);
    assert_eq!(fs::read(f.repo.join(".git/shallow")).unwrap(), boundaries);
}

#[test]
fn publication_does_not_launch_unsupervised_automatic_maintenance() {
    let f = Fixture::new();
    let mut cmd = f.command(&["--verbose"]);
    cmd.arg(&f.worktree).env("GIT_TRACE", "1");
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        !text(&out).contains("maintenance run --auto"),
        "automatic maintenance escaped the supervised operation: {}",
        text(&out)
    );
    f.unchanged();
}

#[test]
fn publication_tolerates_an_unrelated_remote_branch_disappearing_during_fetch() {
    let f = Fixture::new();
    git(&f.remote, &["branch", "transient"]);
    let bin = f.shim(r#"
case " $* " in *" fetch "*) "$REAL_GIT" --git-dir "$PROBE_REMOTE" update-ref -d refs/heads/transient;; esac
"#);
    let mut cmd = f.command(&["--apply"]);
    cmd.arg(&f.worktree)
        .env("REAL_GIT", git_program())
        .env("PROBE_REMOTE", &f.remote);
    with_shim(&mut cmd, &bin);
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["summary"]["removed"], 1);
    assert!(!f.worktree.exists());
}

#[test]
fn publication_preserves_case_colliding_refs_with_the_older_git_fallback() {
    let f = Fixture::new();
    let head = git(&f.repo, &["rev-parse", "HEAD"]);
    fs::write(f.remote.join("packed-refs"), format!("# pack-refs with: peeled fully-peeled sorted\n{head} refs/heads/Feature\n{head} refs/heads/feature\n")).unwrap();
    let bin = f.shim("case \" $* \" in *' --version '*) echo 'git version 2.44.0'; exit 0;; esac");
    let config = fs::read(f.repo.join(".git/config")).unwrap();
    let refs = git(&f.repo, &["for-each-ref"]);
    for apply in [false, true] {
        let mut cmd = f.command(if apply { &["--apply"] } else { &[] });
        cmd.arg(&f.worktree);
        with_shim(&mut cmd, &bin);
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{}", text(&out));
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            result["summary"][if apply { "removed" } else { "would_remove" }],
            1
        );
    }
    assert_eq!(fs::read(f.repo.join(".git/config")).unwrap(), config);
    assert_eq!(git(&f.repo, &["for-each-ref"]), refs);
}

#[test]
fn unapproved_local_data_is_reported_before_scanning_protected_ignored_contents() {
    let f = Fixture::new();
    fs::write(f.worktree.join(".gitignore"), "generated/\n").unwrap();
    git(&f.worktree, &["add", ".gitignore"]);
    git(&f.worktree, &["commit", "-m", "ignore generated files"]);
    git(&f.worktree, &["push", "origin", "feature"]);
    let generated = f.worktree.join("generated");
    fs::create_dir(&generated).unwrap();
    fs::write(generated.join("precious-cache"), "preserve").unwrap();
    struct Restore(PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let _restore = Restore(generated.clone());
    fs::set_permissions(&generated, fs::Permissions::from_mode(0o000)).unwrap();
    let blocked = f.result(&[], 1);
    assert!(
        blocked["results"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("local data"),
        "{blocked}"
    );
    assert!(
        blocked["results"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("generated/"),
        "{blocked}"
    );
    let approved = f.result(
        &["--apply", "--discard-ignored", f.worktree.to_str().unwrap()],
        1,
    );
    assert!(
        approved["results"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("Permission denied"),
        "{approved}"
    );
    f.unchanged();
}

#[test]
fn cleanup_next_steps_are_scoped_executable_and_preserve_protected_data() {
    let mut f = Fixture::new();
    let unusual = f.temp.path().join("linked '; touch escaped; #\n\x1b");
    git(
        &f.repo,
        &[
            "worktree",
            "move",
            f.worktree.to_str().unwrap(),
            unusual.to_str().unwrap(),
        ],
    );
    f.worktree = unusual;
    fs::write(f.worktree.join(".gitignore"), "cache/\n").unwrap();
    git(&f.worktree, &["add", ".gitignore"]);
    git(&f.worktree, &["commit", "-m", "ignore cache"]);
    git(&f.worktree, &["push", "origin", "feature"]);
    fs::create_dir(f.worktree.join("cache")).unwrap();
    fs::write(
        f.worktree.join("cache/data"),
        "preserve unless explicitly approved",
    )
    .unwrap();
    let blocked = f.result(&[], 1);
    let step = &blocked["results"][0]["next_step"];
    assert_eq!(step["action"], "preview_ignored_removal");
    assert_eq!(step["destructive"], false);
    let command = step["command"].as_str().unwrap();
    assert!(!command.contains(['\n', '\x1b']));
    let mut shell = Command::new("zsh");
    env(&mut shell);
    shell
        .current_dir(f.temp.path())
        .args(["-f", "-c", command])
        .env(
            "PATH",
            format!(
                "{}:{}",
                Path::new(BIN).parent().unwrap().display(),
                std::env::var("PATH").unwrap()
            ),
        );
    let out = shell.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(!f.temp.path().join("escaped").exists());
    f.unchanged();
    assert!(f.worktree.join("cache/data").is_file());
    fs::write(f.worktree.join("untracked-evidence"), "keep").unwrap();
    let blocked = f.result(&[], 1);
    let step = &blocked["results"][0]["next_step"];
    assert_eq!(step["action"], "inspect_local_data");
    assert_eq!(step["destructive"], false);
    assert!(!step["command"]
        .as_str()
        .unwrap()
        .contains("--discard-local"));
    assert!(f.worktree.join("untracked-evidence").is_file());
}

#[test]
fn cleanup_human_guidance_distinguishes_preview_and_current_state_revalidation() {
    let f = Fixture::new();
    let out = f.command(&[]).arg(&f.worktree).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        result["results"][0]["next_step"]["action"],
        "apply_eligible_removal"
    );
    let mut cmd = Command::new(BIN);
    env(&mut cmd);
    let human = cmd
        .args(["git", "worktree", "clean"])
        .arg(&f.worktree)
        .output()
        .unwrap();
    assert_eq!(human.status.code(), Some(0));
    let human = text(&human);
    assert!(
        human.contains("Next: workctl git worktree clean --apply"),
        "{human}"
    );
    assert!(human.contains("Preview only; nothing removed."), "{human}");
    assert!(human.contains("Apply rechecks current state"), "{human}");
    assert!(
        human.contains("tracked changes and untracked files stay protected"),
        "{human}"
    );
    f.unchanged();
}

#[test]
fn cleanup_preview_explains_the_selected_history_and_file_policy() {
    for strict in [false, true] {
        for discard in [false, true] {
            let f = Fixture::new();
            if discard {
                fs::write(f.worktree.join("file"), "uncommitted work").unwrap();
                fs::write(f.worktree.join("notes"), "untracked work").unwrap();
            }
            let mut command = Command::new(BIN);
            env(&mut command).args(["git", "worktree", "clean"]);
            if strict {
                command.arg("--strict");
            }
            if discard {
                command.arg("--discard-local").arg(&f.worktree);
            }
            let out = command.arg(&f.worktree).output().unwrap();
            assert!(out.status.success(), "{}", text(&out));
            let human = text(&out);
            if strict {
                assert!(
                    human.contains("Remote publication verified: origin"),
                    "{human}"
                );
                assert!(
                    !human.contains("saves committed history locally"),
                    "{human}"
                );
                assert!(!human.contains("Recovery ref planned"), "{human}");
            } else {
                assert!(human.contains("Recovery ref planned"), "{human}");
            }
            if discard {
                assert!(
                    human.contains(
                        "Discard approved: tracked changes, untracked files, and ignored files"
                    ),
                    "{human}"
                );
                assert!(
                    human.contains("1 tracked changes, 1 untracked entries"),
                    "{human}"
                );
                assert!(
                    !human.contains("tracked changes and untracked files stay protected"),
                    "{human}"
                );
                assert_eq!(
                    fs::read_to_string(f.worktree.join("file")).unwrap(),
                    "uncommitted work"
                );
                assert_eq!(
                    fs::read_to_string(f.worktree.join("notes")).unwrap(),
                    "untracked work"
                );
            }
            f.unchanged();
            assert!(git(&f.repo, &["for-each-ref", "refs/workctl/cleanup/"]).is_empty());
        }
    }
}

#[test]
fn exact_commit_preservation_allows_offline_cleanup_without_losing_unpublished_history() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::with_object_format(format);
        fs::write(f.worktree.join("file"), "unpublished committed work").unwrap();
        git(&f.worktree, &["add", "file"]);
        git(&f.worktree, &["commit", "-m", "unpublished"]);
        let head = git(&f.worktree, &["rev-parse", "HEAD"]);
        assert_eq!(f.result(&[], 1)["summary"]["blocked"], 1);
        git(&f.repo, &["remote", "remove", "origin"]);
        let before = git(&f.repo, &["for-each-ref"]);
        let extra = ["--preserve-commits", f.worktree.to_str().unwrap()];
        let plan = f.result(&extra, 0);
        assert_eq!(plan["summary"]["would_remove"], 1);
        assert_eq!(git(&f.repo, &["for-each-ref"]), before);
        f.unchanged();
        let applied = f.result(
            &[
                "--apply",
                "--preserve-commits",
                f.worktree.to_str().unwrap(),
            ],
            0,
        );
        assert_eq!(applied["summary"]["removed"], 1);
        let recovery = applied["results"][0]["evidence"]["recovery_ref"]
            .as_str()
            .unwrap();
        assert_eq!(git(&f.repo, &["rev-parse", recovery]), head);
        assert_eq!(
            git(&f.repo, &["show", &format!("{recovery}:file")]),
            "unpublished committed work"
        );
        assert!(!f.worktree.exists());
        assert!(f.repo.join("file").is_file());
    }
}

#[test]
fn commit_preservation_never_authorizes_file_loss_or_wrong_scope() {
    let f = Fixture::new();
    fs::write(f.worktree.join("evidence"), "keep local files").unwrap();
    let before = git(&f.repo, &["for-each-ref"]);
    let blocked = f.result(
        &[
            "--apply",
            "--preserve-commits",
            f.worktree.to_str().unwrap(),
        ],
        1,
    );
    assert_eq!(blocked["summary"]["blocked"], 1);
    assert_eq!(
        fs::read_to_string(f.worktree.join("evidence")).unwrap(),
        "keep local files"
    );
    assert_eq!(git(&f.repo, &["for-each-ref"]), before);
    let out = f
        .command(&["--apply", "--preserve-commits", f.repo.to_str().unwrap()])
        .arg(&f.worktree)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("not a selected linked worktree"));
    assert_eq!(git(&f.repo, &["for-each-ref"]), before);
    f.unchanged();
}

#[test]
fn pragmatic_cleanup_removes_idle_worktrees_offline_and_preserves_active_work() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::with_object_format(format);
        fs::write(f.worktree.join(".gitignore"), "cache/\n").unwrap();
        git(&f.worktree, &["add", ".gitignore"]);
        git(&f.worktree, &["commit", "-m", "unpublished idle work"]);
        git(&f.worktree, &["checkout", "--detach"]);
        let head = git(&f.worktree, &["rev-parse", "HEAD"]);
        fs::create_dir(f.worktree.join("cache")).unwrap();
        fs::write(f.worktree.join("cache/data"), "ignored cache").unwrap();
        let active = f.temp.path().join("active");
        git(
            &f.repo,
            &["worktree", "add", "-b", "active", active.to_str().unwrap()],
        );
        fs::write(active.join("untracked-work"), "keep this work").unwrap();
        git(&f.repo, &["remote", "remove", "origin"]);
        let run = |apply: bool| {
            let mut c = Command::new(BIN);
            env(&mut c);
            c.args(["git", "worktree", "clean", "--json"]);
            if apply {
                c.arg("--apply");
            }
            c.arg(&f.worktree).arg(&active);
            let out = c.output().unwrap();
            assert_eq!(out.status.code(), Some(0), "{}", text(&out));
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
        };
        let refs = git(&f.repo, &["for-each-ref"]);
        let preview = run(false);
        assert_eq!(preview["summary"]["would_remove"], 1);
        assert_eq!(preview["summary"]["protected_worktrees"], 1);
        assert_eq!(git(&f.repo, &["for-each-ref"]), refs);
        assert!(f.worktree.join("cache/data").is_file());
        let applied = run(true);
        assert_eq!(applied["summary"]["removed"], 1);
        assert_eq!(applied["summary"]["protected_worktrees"], 1);
        assert!(!f.worktree.exists());
        git(&f.repo, &["branch", "-D", "feature"]);
        let removed = applied["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["status"] == "removed")
            .unwrap();
        let restored = env(&mut Command::new("zsh"))
            .args([
                "-f",
                "-c",
                removed["evidence"]["restore_command"].as_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(restored.status.success(), "{}", text(&restored));
        assert_eq!(git(&f.worktree, &["rev-parse", "HEAD"]), head);
        assert!(!f.worktree.join("cache/data").exists());
        assert_eq!(
            fs::read_to_string(active.join("untracked-work")).unwrap(),
            "keep this work"
        );
        assert_eq!(
            git(
                &f.repo,
                &["rev-parse", &format!("refs/workctl/cleanup/{head}")]
            ),
            head
        );
        assert_eq!(
            git(
                &f.repo,
                &["show", &format!("refs/workctl/cleanup/{head}:.gitignore")]
            ),
            "cache/"
        );
        assert!(f.repo.join("file").is_file());
    }
}

#[test]
fn pragmatic_cleanup_refuses_removal_when_history_cannot_be_saved() {
    let f = Fixture::new();
    let shim = f.shim(
        "case \" $* \" in *' update-ref '*) echo 'recovery write denied' >&2; exit 91;; esac",
    );
    let mut c = Command::new(BIN);
    env(&mut c);
    c.args(["git", "worktree", "clean", "--apply", "--json"])
        .arg(&f.worktree)
        .env(
            "PATH",
            format!("{}:{}", shim.display(), std::env::var("PATH").unwrap()),
        );
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("recovery write denied"),
        "{}",
        text(&out)
    );
    f.unchanged();
}

#[test]
fn pragmatic_cleanup_protects_tracked_masked_and_late_untracked_work() {
    for kind in ["tracked", "masked", "late untracked"] {
        let f = Fixture::new();
        if kind == "masked" {
            git(&f.worktree, &["update-index", "--skip-worktree", "file"]);
        }
        if kind != "late untracked" {
            fs::write(f.worktree.join("file"), "active tracked work").unwrap();
        }
        let mut c = Command::new(BIN);
        env(&mut c);
        c.args(["git", "worktree", "clean", "--apply", "--json"])
            .arg(&f.worktree);
        if kind == "late untracked" {
            let evidence = f.worktree.join("last-moment-work");
            let shim = f.shim(&format!(
                "case \"$*\" in *'worktree remove'*) printf precious > '{}' ;; esac",
                evidence.display()
            ));
            with_shim(&mut c, &shim);
        }
        let out = c.output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(if kind == "late untracked" { 1 } else { 0 }),
            "{}",
            text(&out)
        );
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["summary"]["removed"], 0);
        if kind != "late untracked" {
            assert_eq!(result["summary"]["protected_worktrees"], 1);
        }
        if kind == "late untracked" {
            assert_eq!(
                fs::read_to_string(f.worktree.join("last-moment-work")).unwrap(),
                "precious"
            );
        } else {
            assert_eq!(
                fs::read_to_string(f.worktree.join("file")).unwrap(),
                "active tracked work"
            );
        }
        f.unchanged();
    }
}

#[test]
fn operation_approval_alone_keeps_native_git_protection_for_last_moment_files() {
    for late_file in [false, true] {
        let f = Fixture::new();
        git(&f.worktree, &["checkout", "-b", "other"]);
        git(&f.worktree, &["commit", "--allow-empty", "-m", "other"]);
        git(&f.worktree, &["checkout", "feature"]);
        git(&f.worktree, &["merge", "--no-ff", "--no-commit", "other"]);
        let mut c = Command::new(BIN);
        env(&mut c);
        c.args([
            "git",
            "worktree",
            "clean",
            "--apply",
            "--json",
            "--discard-operations",
        ])
        .arg(&f.worktree);
        let evidence = f.worktree.join("last-moment-work");
        if late_file {
            let shim = f.shim(&format!(
                "case \"$*\" in *'worktree remove'*) printf precious > '{}' ;; esac",
                evidence.display()
            ));
            with_shim(&mut c, &shim);
        }
        let out = c.output().unwrap();
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        if late_file {
            assert_eq!(out.status.code(), Some(1), "{}", text(&out));
            assert_eq!(result["summary"]["removed"], 0, "{}", text(&out));
            assert_eq!(fs::read_to_string(&evidence).unwrap(), "precious");
            f.unchanged();
        } else {
            assert_eq!(out.status.code(), Some(0), "{}", text(&out));
            assert_eq!(result["summary"]["removed"], 1, "{}", text(&out));
            assert!(!f.worktree.exists());
        }
    }
}

#[test]
fn pragmatic_cleanup_does_not_overwrite_conflicting_or_symbolic_recovery_refs() {
    for symbolic in [false, true] {
        let f = Fixture::new();
        let old = git(&f.repo, &["rev-parse", "HEAD"]);
        fs::write(f.worktree.join("file"), "committed history").unwrap();
        git(&f.worktree, &["add", "file"]);
        git(&f.worktree, &["commit", "-m", "local history"]);
        let head = git(&f.worktree, &["rev-parse", "HEAD"]);
        let recovery = format!("refs/workctl/cleanup/{head}");
        if symbolic {
            git(&f.repo, &["symbolic-ref", &recovery, "refs/heads/feature"]);
        } else {
            git(&f.repo, &["update-ref", &recovery, &old]);
        }
        let before = git(
            &f.repo,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname) %(symref)",
            ],
        );
        let out = env(&mut Command::new(BIN))
            .args(["git", "worktree", "clean", "--apply", "--json"])
            .arg(&f.worktree)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        assert!(text(&out).contains("recovery ref"), "{}", text(&out));
        assert_eq!(
            git(
                &f.repo,
                &[
                    "for-each-ref",
                    "--format=%(refname) %(objectname) %(symref)"
                ]
            ),
            before
        );
        f.unchanged();
    }
}

#[test]
fn pragmatic_cleanup_revalidates_commits_made_while_saving_recovery() {
    let f = Fixture::new();
    let head = git(&f.worktree, &["rev-parse", "HEAD"]);
    let shim = f.shim("case \" $* \" in *' update-ref '*) \"$REAL_GIT\" -C \"$PROBE_WORKTREE\" -c user.name=Probe -c user.email=probe@example.test commit --allow-empty -m concurrent-work >/dev/null || exit $?;; esac");
    let real = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let mut c = Command::new(BIN);
    env(&mut c);
    c.args(["git", "worktree", "clean", "--apply", "--json"])
        .arg(&f.worktree)
        .env("REAL_GIT", String::from_utf8(real.stdout).unwrap().trim())
        .env("PROBE_WORKTREE", &f.worktree);
    with_shim(&mut c, &shim);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("registration changed during inspection"),
        "{}",
        text(&out)
    );
    assert_ne!(git(&f.worktree, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(
            &f.repo,
            &["rev-parse", &format!("refs/workctl/cleanup/{head}")]
        ),
        head
    );
    f.unchanged();
}

#[test]
fn pragmatic_recovery_deadlines_and_cancellation_preserve_work_and_release_locks() {
    for cancel in [false, true] {
        let f = Fixture::new();
        let started = f.temp.path().join("recovery-started");
        let count = f.temp.path().join("attempts");
        let shim = f.shim("case \" $* \" in *' update-ref '*) echo attempt >> \"$PROBE_COUNT\"; touch \"$PROBE_STARTED\"; sleep 30;; esac");
        let timeout = common::secs(if cancel { 30 } else { 8 }).to_string();
        let mut c = Command::new(BIN);
        env(&mut c);
        c.args([
            "git",
            "worktree",
            "clean",
            "--apply",
            "--json",
            "--timeout",
            timeout.as_str(),
        ])
        .arg(&f.worktree)
        .env("PROBE_STARTED", &started)
        .env("PROBE_COUNT", &count)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        with_shim(&mut c, &shim);
        let launched = Instant::now();
        let mut child = c.spawn().unwrap();
        // Allow real preflight under concurrent suite load, then exercise the
        // hung recovery command. The public deadline and its reason stay asserted.
        let startup_deadline = launched + common::time(10);
        while !started.exists() {
            if child.try_wait().unwrap().is_some() {
                panic!(
                    "cleanup exited before the recovery probe: {}",
                    text(&child.wait_with_output().unwrap())
                );
            }
            if Instant::now() >= startup_deadline {
                unsafe {
                    libc::kill(child.id() as i32, libc::SIGINT);
                }
                panic!(
                    "recovery probe did not start: {}",
                    text(&child.wait_with_output().unwrap())
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if cancel {
            unsafe {
                libc::kill(child.id() as i32, libc::SIGINT);
            }
        }
        let out = child.wait_with_output().unwrap();
        assert!(
            launched.elapsed() < common::time(15),
            "cleanup did not honor its bounded deadline"
        );
        assert!(
            text(&out).contains(if cancel {
                "Interrupted"
            } else {
                "Deadline exceeded"
            }),
            "{}",
            text(&out)
        );
        assert_eq!(
            out.status.code(),
            Some(if cancel { 130 } else { 1 }),
            "{}",
            text(&out)
        );
        assert_eq!(fs::read_to_string(count).unwrap(), "attempt\n");
        assert!(git(&f.repo, &["for-each-ref", "refs/workctl/cleanup/"]).is_empty());
        f.unchanged();
        let retry = env(&mut Command::new(BIN))
            .args(["git", "worktree", "clean", "--json"])
            .arg(&f.worktree)
            .output()
            .unwrap();
        assert!(retry.status.success(), "{}", text(&retry));
        f.unchanged();
    }
}

#[test]
fn local_recovery_cleanup_scans_dependency_trees_twice_and_preserves_history() {
    for (strict, existing) in [(false, false), (true, false), (false, true), (true, true)] {
        let f = Fixture::new();
        fs::write(f.repo.join(".git/info/exclude"), "node_modules/\n").unwrap();
        for n in 0..256 {
            let dependency = f.worktree.join(format!("node_modules/package-{n}/lib"));
            fs::create_dir_all(&dependency).unwrap();
            fs::write(dependency.join("index.js"), "generated dependency").unwrap();
        }
        git(&f.worktree, &["checkout", "--detach"]);
        fs::write(f.worktree.join("file"), "unpublished recoverable work").unwrap();
        git(&f.worktree, &["add", "file"]);
        git(&f.worktree, &["commit", "-m", "unpublished work"]);
        git(&f.repo, &["remote", "remove", "origin"]);
        let head = git(&f.worktree, &["rev-parse", "HEAD"]);
        let recovery = format!("refs/workctl/cleanup/{head}");
        if existing {
            git(&f.repo, &["update-ref", &recovery, &head]);
        }
        let count = f.temp.path().join("scan-count");
        let statuses = f.temp.path().join("status-count");
        let updates = f.temp.path().join("update-count");
        let shim = f.shim(
            r#"
    case " $* " in
      *' ls-files --stage -z '*) printf 'scan\n' >> "$PROBE_COUNT";;
      *' status --porcelain=v1 '*) printf 'status\n' >> "$PROBE_STATUSES";;
      *' update-ref '*) printf 'update\n' >> "$PROBE_UPDATES";;
    esac
    "#,
        );
        let mut command = Command::new(BIN);
        env(&mut command);
        command
            .args(["git", "worktree", "clean", "--apply", "--json"])
            .arg(&f.worktree)
            .env("PROBE_COUNT", &count)
            .env("PROBE_STATUSES", &statuses)
            .env("PROBE_UPDATES", &updates);
        if strict {
            command.args([
                "--strict",
                "--preserve-commits",
                f.worktree.to_str().unwrap(),
                "--discard-ignored",
                f.worktree.to_str().unwrap(),
            ]);
        }
        with_shim(&mut command, &shim);
        let out = command.output().unwrap();
        assert!(out.status.success(), "{}", text(&out));
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["summary"]["removed"], 1);
        assert!(!f.worktree.exists());
        assert_eq!(
            updates.exists(),
            !existing,
            "strict={strict}, existing={existing}"
        );
        if !existing {
            assert_eq!(fs::read_to_string(updates).unwrap().lines().count(), 1);
        }
        assert_eq!(fs::read_to_string(count).unwrap().lines().count(), 2);
        assert_eq!(fs::read_to_string(statuses).unwrap().lines().count(), 4);
        assert_eq!(
            git(
                &f.repo,
                &["rev-parse", &format!("refs/workctl/cleanup/{head}")]
            ),
            head
        );
        assert_eq!(
            git(&f.repo, &["worktree", "list", "--porcelain"])
                .lines()
                .filter(|line| line.starts_with("worktree "))
                .count(),
            1
        );
        assert!(git(&f.repo, &["status", "--porcelain"]).is_empty());
        let restored = f.temp.path().join("restored");
        git(
            &f.repo,
            &[
                "worktree",
                "add",
                "--detach",
                restored.to_str().unwrap(),
                &recovery,
            ],
        );
        assert_eq!(
            fs::read_to_string(restored.join("file")).unwrap(),
            "unpublished recoverable work"
        );
    }
}

#[test]
fn local_recovery_cleanup_preserves_changes_created_while_saving_history() {
    assert_changes_preserved_during_recovery(false, false);
}

#[test]
fn local_recovery_cleanup_preserves_changes_created_while_saving_history_strict() {
    assert_changes_preserved_during_recovery(true, false);
}

#[test]
fn local_recovery_cleanup_preserves_changes_created_while_saving_history_existing_pin() {
    assert_changes_preserved_during_recovery(false, true);
}

#[test]
fn local_recovery_cleanup_preserves_changes_created_while_saving_history_strict_existing_pin() {
    assert_changes_preserved_during_recovery(true, true);
}

fn assert_changes_preserved_during_recovery(strict: bool, existing: bool) {
    for kind in [
        "nested",
        "bare",
        "tracked",
        "untracked",
        "masked",
        "operation",
        "modules",
        "registration",
    ] {
        let f = Fixture::new();
        fs::write(f.repo.join(".git/info/exclude"), "ignored/\n").unwrap();
        fs::create_dir(f.worktree.join("ignored")).unwrap();
        let head = git(&f.worktree, &["rev-parse", "HEAD"]);
        let recovery = format!("refs/workctl/cleanup/{head}");
        if existing {
            git(&f.repo, &["update-ref", &recovery, &head]);
        }
        let injected = f.temp.path().join("injected");
        let shim = f.shim(r#"
trigger=0
case " $* " in
  *' update-ref '*) [ "$PROBE_EXISTING" = false ] && trigger=1;;
  *" rev-parse --verify $PROBE_RECOVERY "*) [ "$PROBE_EXISTING" = true ] && trigger=1;;
esac
if [ "$trigger" = 1 ] && [ ! -f "$PROBE_INJECTED" ]; then
  touch "$PROBE_INJECTED"
  case "$PROBE_KIND" in
    nested) mkdir -p "$PROBE_WORKTREE/ignored/nested/.git"; printf precious > "$PROBE_WORKTREE/ignored/nested/.git/config";;
    bare) mkdir -p "$PROBE_WORKTREE/ignored/bare/objects"; printf precious > "$PROBE_WORKTREE/ignored/bare/HEAD";;
    tracked) printf precious > "$PROBE_WORKTREE/file";;
    untracked) printf precious > "$PROBE_WORKTREE/new-work";;
    masked) "$REAL_GIT" -C "$PROBE_WORKTREE" update-index --assume-unchanged file || exit $?; printf precious > "$PROBE_WORKTREE/file";;
    operation) touch "$PROBE_GIT_DIR/index.lock";;
    modules) mkdir -p "$PROBE_GIT_DIR/modules/local/objects"; printf precious > "$PROBE_GIT_DIR/modules/local/HEAD";;
    registration) "$REAL_GIT" -C "$PROBE_WORKTREE" worktree lock "$PROBE_WORKTREE" || exit $?;;
  esac
fi
"#);
        let real = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        let mut command = Command::new(BIN);
        env(&mut command);
        command
            .args(["git", "worktree", "clean", "--apply", "--json"])
            .arg(&f.worktree)
            .env("PROBE_KIND", kind)
            .env("PROBE_EXISTING", existing.to_string())
            .env("PROBE_RECOVERY", &recovery)
            .env("PROBE_INJECTED", &injected)
            .env("PROBE_WORKTREE", &f.worktree)
            .env(
                "PROBE_GIT_DIR",
                git(&f.worktree, &["rev-parse", "--absolute-git-dir"]),
            )
            .env("REAL_GIT", String::from_utf8(real.stdout).unwrap().trim());
        if strict {
            command.args([
                "--strict",
                "--preserve-commits",
                f.worktree.to_str().unwrap(),
                "--discard-ignored",
                f.worktree.to_str().unwrap(),
            ]);
        }
        with_shim(&mut command, &shim);
        let out = command.output().unwrap();
        assert!(
            injected.exists(),
            "mutation was not reached: {kind}, strict={strict}, existing={existing}: {}",
            text(&out)
        );
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let protected = !strict && matches!(kind, "tracked" | "untracked" | "masked");
        assert_eq!(
            out.status.code(),
            Some(if protected { 0 } else { 1 }),
            "{kind}, strict={strict}, existing={existing}: {}",
            text(&out)
        );
        assert_eq!(
            result["summary"][if protected {
                "protected_worktrees"
            } else {
                "blocked"
            }],
            1
        );
        assert_eq!(result["results"][0]["evidence"]["recovery_saved"], true);
        assert_eq!(
            result["summary"]["removed"],
            0,
            "{kind}, strict={strict}, existing={existing}: {}",
            text(&out)
        );
        assert!(
            text(&out).contains("recovery ref retained"),
            "{kind}, strict={strict}, existing={existing}: {}",
            text(&out)
        );
        f.unchanged();
        assert_eq!(
            git(
                &f.repo,
                &["rev-parse", &format!("refs/workctl/cleanup/{head}")]
            ),
            head
        );
        let preserved = match kind {
            "nested" => "ignored/nested/.git/config",
            "bare" => "ignored/bare/HEAD",
            "untracked" => "new-work",
            "modules" => {
                let own = git(&f.worktree, &["rev-parse", "--absolute-git-dir"]);
                assert_eq!(
                    fs::read_to_string(Path::new(&own).join("modules/local/HEAD")).unwrap(),
                    "precious"
                );
                continue;
            }
            "registration" => {
                assert!(git(&f.repo, &["worktree", "list", "--porcelain"]).contains("locked"));
                continue;
            }
            "operation" => {
                let own = git(&f.worktree, &["rev-parse", "--absolute-git-dir"]);
                assert!(Path::new(&own).join("index.lock").exists());
                continue;
            }
            _ => "file",
        };
        assert_eq!(
            fs::read_to_string(f.worktree.join(preserved)).unwrap(),
            "precious",
            "{kind}"
        );
    }
}

#[test]
fn cleanup_revalidates_state_after_the_final_filesystem_scan() {
    for kind in ["commit", "masked", "operation"] {
        let f = Fixture::new();
        git(&f.worktree, &["checkout", "--detach"]);
        let head = git(&f.worktree, &["rev-parse", "HEAD"]);
        let shim = f.shim(r#"
case " $* " in *' ls-files --stage -z '*)
  n=0; [ ! -f "$PROBE_COUNT" ] || n=$(cat "$PROBE_COUNT")
  n=$((n+1)); printf '%s' "$n" > "$PROBE_COUNT"
  if [ "$n" = 2 ]; then
    case "$PROBE_KIND" in
      commit) "$REAL_GIT" -C "$PROBE_WORKTREE" -c user.name=Probe -c user.email=probe@example.test commit --allow-empty -m late-committed-work >/dev/null || exit $?;;
      masked) "$REAL_GIT" -C "$PROBE_WORKTREE" update-index --assume-unchanged file || exit $?; printf precious > "$PROBE_WORKTREE/file";;
      operation) touch "$PROBE_GIT_DIR/index.lock";;
    esac
  fi;;
esac
"#);
        let real = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        let mut c = Command::new(BIN);
        env(&mut c);
        c.args(["git", "worktree", "clean", "--apply", "--json"])
            .arg(&f.worktree)
            .env("REAL_GIT", String::from_utf8(real.stdout).unwrap().trim())
            .env("PROBE_WORKTREE", &f.worktree)
            .env(
                "PROBE_GIT_DIR",
                git(&f.worktree, &["rev-parse", "--absolute-git-dir"]),
            )
            .env("PROBE_KIND", kind)
            .env("PROBE_COUNT", f.temp.path().join("scan-count"));
        with_shim(&mut c, &shim);
        let out = c.output().unwrap();
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["summary"]["removed"], 0, "{kind}: {}", text(&out));
        f.unchanged();
        assert_eq!(
            git(
                &f.repo,
                &["rev-parse", &format!("refs/workctl/cleanup/{head}")]
            ),
            head
        );
        if kind == "commit" {
            assert_ne!(git(&f.worktree, &["rev-parse", "HEAD"]), head);
            assert_eq!(out.status.code(), Some(1));
        } else if kind == "masked" {
            assert_eq!(
                fs::read_to_string(f.worktree.join("file")).unwrap(),
                "precious"
            );
            assert_eq!(result["summary"]["protected_worktrees"], 1);
        } else {
            assert_eq!(out.status.code(), Some(1));
        }
        assert_eq!(result["results"][0]["evidence"]["recovery_saved"], true);
    }
}

#[test]
fn git_services_run_without_leaking_the_coordination_lock() {
    for kind in [
        "reference-transaction",
        "fsmonitor",
        "removal-fsmonitor",
        "removal-filter",
    ] {
        let f = Fixture::new();
        let next = f.temp.path().join("next");
        git(
            &f.repo,
            &["worktree", "add", "--detach", next.to_str().unwrap()],
        );
        let hook = f
            .repo
            .join(".git/hooks")
            .join(if kind == "reference-transaction" {
                kind
            } else {
                "fsmonitor"
            });
        if kind == "removal-filter" {
            fs::write(f.worktree.join(".gitattributes"), "file filter=probe\n").unwrap();
            git(&f.worktree, &["add", ".gitattributes"]);
            git(&f.worktree, &["commit", "-m", "configure identity filter"]);
            git(
                &f.repo,
                &["config", "filter.probe.clean", hook.to_str().unwrap()],
            );
            git(&f.repo, &["config", "filter.probe.required", "true"]);
        } else if kind != "reference-transaction" {
            git(
                &f.repo,
                &["config", "core.fsmonitor", hook.to_str().unwrap()],
            );
            git(&f.repo, &["config", "core.fsmonitorHookVersion", "2"]);
        }
        if kind == "removal-filter" {
            // Cached index entries must not invoke the filter through timestamp races.
            let index =
                PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"])).join("index");
            fs::File::open(index)
                .unwrap()
                .set_times(
                    fs::FileTimes::new()
                        .set_modified(std::time::SystemTime::now() + Duration::from_secs(3600)),
                )
                .unwrap();
        }
        let release = f.temp.path().join("release-hook");
        let done = f.temp.path().join("hook-done");
        let ready = f.temp.path().join("hook-ready");
        let removing = f.temp.path().join("removing");
        let invoked = f.temp.path().join("hook-invoked");
        let shim = f.shim(
            r#"
case " $* " in *' worktree remove '*)
  touch "$PROBE_REMOVING"
  if [ "$PROBE_HOOK_KIND" = removal-filter ]; then
    touch -t 200001010000 "$PROBE_FILE" || exit $?
  fi;;
esac
"#,
        );
        struct HookCleanup {
            release: PathBuf,
            done: PathBuf,
        }
        impl Drop for HookCleanup {
            fn drop(&mut self) {
                let _ = fs::write(&self.release, "release");
                for _ in 0..200 * common::pace() {
                    if self.done.exists() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        let _cleanup = HookCleanup {
            release: release.clone(),
            done: done.clone(),
        };
        fs::write(
            &hook,
            r#"#!/usr/bin/env python3
import os, sys, time
kind = os.environ['PROBE_HOOK_KIND']
updates = sys.stdin.read() if kind == 'reference-transaction' else ''
trigger = kind == 'fsmonitor' or (kind in ('removal-fsmonitor', 'removal-filter') and os.path.exists(os.environ['PROBE_REMOVING'])) or (kind == 'reference-transaction' and sys.argv[1] == 'committed' and 'refs/workctl/cleanup/' in updates)
if kind != 'reference-transaction':
    with open(os.environ['PROBE_INVOKED'], 'w') as f: f.write('invoked')
    sys.stdout.buffer.write(sys.stdin.buffer.read() if kind == 'removal-filter' else b'token\0/\0')
    sys.stdout.buffer.flush()
if trigger and not os.path.exists(os.environ['PROBE_READY']):
    pid = os.fork()
    if pid == 0:
        os.setsid()
        devnull = os.open('/dev/null', os.O_RDWR)
        for fd in (0, 1, 2): os.dup2(devnull, fd)
        with open(os.environ['PROBE_READY'], 'w') as f: f.write('ready')
        while not os.path.exists(os.environ['PROBE_RELEASE']): time.sleep(0.01)
        os.closerange(3, 65536)
        with open(os.environ['PROBE_DONE'], 'w') as f: f.write('done')
        os._exit(0)
    deadline = time.monotonic() + 5 * int(os.environ.get('WORKCTL_TEST_PACE', '1'))
    while not os.path.exists(os.environ['PROBE_READY']):
        if time.monotonic() > deadline: sys.exit(1)
        time.sleep(0.01)
"#,
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        let mut command = Command::new(BIN);
        env(&mut command);
        with_shim(&mut command, &shim);
        let out = command
            .args(["git", "worktree", "clean", "--apply", "--json"])
            .arg(&f.worktree)
            .env("PROBE_FILE", f.worktree.join("file"))
            .env("PROBE_REMOVING", &removing)
            .env("PROBE_INVOKED", &invoked)
            .env("PROBE_HOOK_KIND", kind)
            .env("PROBE_READY", &ready)
            .env("PROBE_RELEASE", &release)
            .env("PROBE_DONE", &done)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
        if kind.contains("fsmonitor") {
            assert!(!ready.exists(), "filesystem monitors must be bypassed");
            assert!(!invoked.exists(), "filesystem monitors must be bypassed");
        } else {
            assert!(
                ready.exists(),
                "{kind}: hook readiness was not signaled: {}",
                text(&out)
            );
            if kind != "reference-transaction" {
                assert!(invoked.exists());
            }
        }
        assert!(removing.exists());
        assert!(!f.worktree.exists());
        fs::remove_file(&removing).unwrap();
        let retry = env(&mut Command::new(BIN))
            .args(["git", "worktree", "clean", "--json"])
            .arg(&next)
            .env("PROBE_FILE", f.worktree.join("file"))
            .env("PROBE_REMOVING", &removing)
            .env("PROBE_INVOKED", &invoked)
            .env("PROBE_HOOK_KIND", kind)
            .env("PROBE_READY", &ready)
            .env("PROBE_RELEASE", &release)
            .env("PROBE_DONE", &done)
            .output()
            .unwrap();
        assert!(retry.status.success(), "{}", text(&retry));
        assert!(next.join("file").is_file());
    }
}

#[test]
fn recovery_reference_hook_veto_prevents_deletion() {
    let f = Fixture::new();
    let hook = f.repo.join(".git/hooks/reference-transaction");
    fs::write(&hook, "#!/bin/sh\nif [ \"$1\" = prepared ]; then echo 'repository policy denied recovery ref' >&2; exit 1; fi\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let out = env(&mut Command::new(BIN))
        .args(["git", "worktree", "clean", "--apply", "--json"])
        .arg(&f.worktree)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("repository policy denied recovery ref"),
        "{}",
        text(&out)
    );
    assert!(git(&f.repo, &["for-each-ref", "refs/workctl/cleanup/"]).is_empty());
    f.unchanged();
}

#[test]
fn destructive_cleanup_keeps_the_lock_after_its_supervisor_is_killed() {
    for orphan_deadline in [false, true] {
        let f = Fixture::new();
        let started = f.temp.path().join("removal-started");
        let group = f.temp.path().join("removal-group");
        let shim = f.shim("case \" $* \" in *' worktree remove '*) ps -o pgid= -p \"$$\" | tr -d ' ' > \"$PROBE_GROUP\"; touch \"$PROBE_STARTED\"; sleep 30;; esac");
        struct GroupCleanup(PathBuf);
        impl Drop for GroupCleanup {
            fn drop(&mut self) {
                if let Ok(text) = fs::read_to_string(&self.0) {
                    if let Ok(pid) = text.trim().parse::<i32>() {
                        unsafe {
                            libc::kill(-pid, libc::SIGKILL);
                        }
                    }
                }
            }
        }
        let cleanup = GroupCleanup(group.clone());
        let mut cmd = Command::new(BIN);
        env(&mut cmd);
        cmd.args(["git", "worktree", "clean", "--apply", "--json"])
            .arg(&f.worktree)
            .args(["--timeout", common::secs(8).to_string().as_str()])
            .env("PROBE_GROUP", &group)
            .env("PROBE_STARTED", &started)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        with_shim(&mut cmd, &shim);
        let child = cmd.spawn().unwrap();
        wait(&started);
        unsafe {
            libc::kill(child.id() as i32, libc::SIGKILL);
        }
        let out = child.wait_with_output().unwrap();
        assert!(!out.status.success());
        let probe = || {
            env(&mut Command::new(BIN))
                .args(["git", "worktree", "clean", "--json"])
                .arg(&f.worktree)
                .output()
                .unwrap()
        };
        let busy = probe();
        assert_eq!(busy.status.code(), Some(1), "{}", text(&busy));
        assert!(
            text(&busy).contains("Repository is busy"),
            "{}",
            text(&busy)
        );
        if orphan_deadline {
            let deadline = std::time::Instant::now() + common::time(10);
            while !probe().status.success() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "orphaned removal did not honor its deadline"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        drop(cleanup);
        std::thread::sleep(Duration::from_millis(100));
        let retry = probe();
        assert!(retry.status.success(), "{}", text(&retry));
        f.unchanged();
    }
}

#[test]
fn parallel_cleanup_shares_repository_lock_bounds_removals_and_preserves_local_work() {
    for shutdown in ["complete", "cancel", "kill"] {
        let f = Fixture::new();
        let mut trees = vec![f.worktree.clone()];
        for n in 0..3 {
            let tree = f.temp.path().join(format!("linked-{n}"));
            git(
                &f.repo,
                &["worktree", "add", "--detach", tree.to_str().unwrap()],
            );
            trees.push(tree);
        }
        let dirty = f.temp.path().join("active-work");
        git(
            &f.repo,
            &["worktree", "add", "--detach", dirty.to_str().unwrap()],
        );
        fs::write(dirty.join("precious"), "keep active work").unwrap();
        let head = git(&f.repo, &["rev-parse", "HEAD"]);
        let state = f.temp.path().join("state");
        fs::create_dir(&state).unwrap();
        let release = state.join("release");
        struct Release(PathBuf);
        impl Drop for Release {
            fn drop(&mut self) {
                let _ = fs::write(&self.0, "release");
            }
        }
        let _release = Release(release.clone());
        let gate = f.temp.path().join("gate.py");
        fs::write(&gate, r#"import fcntl, json, os, pathlib, subprocess, sys, time
root = pathlib.Path(os.environ['PROBE_STATE'])
counter = root / 'counter'
def update(delta):
    with counter.open('a+') as file:
        fcntl.flock(file, fcntl.LOCK_EX)
        file.seek(0)
        data = json.loads(file.read() or '{"active":0,"maximum":0}')
        data['active'] += delta
        data['maximum'] = max(data['maximum'], data['active'])
        file.seek(0); file.truncate(); json.dump(data, file); file.flush()
        return data['maximum']
maximum = update(1)
(root / ('ready-' + str(os.getpid()))).write_text(json.dumps({'group': os.getpgrp(), 'owner': os.getppid()}))
try:
    if maximum > 2: sys.exit(73)
    until = time.monotonic() + 12 * int(os.environ.get('WORKCTL_TEST_PACE', '1'))
    while not (root / 'release').exists():
        if time.monotonic() > until: sys.exit(74)
        time.sleep(0.01)
    sys.exit(subprocess.run([os.environ['REAL_GIT']] + sys.argv[1:]).returncode)
finally:
    update(-1)
"#).unwrap();
        let shim = f.shim(
            "case \" $* \" in *' worktree remove '*) exec python3 \"$PROBE_GATE\" \"$@\";; esac",
        );
        let real = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        let mut command = Command::new(BIN);
        env(&mut command);
        with_shim(&mut command, &shim);
        let child = command
            .args([
                "git",
                "worktree",
                "clean",
                "--apply",
                "--json",
                "--jobs",
                "2",
                "--timeout",
                common::secs(15).to_string().as_str(),
            ])
            .arg(&f.repo)
            .env("PROBE_GATE", &gate)
            .env("PROBE_STATE", &state)
            .env("REAL_GIT", String::from_utf8(real.stdout).unwrap().trim())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let ready = || {
            fs::read_dir(&state)
                .unwrap()
                .filter_map(|e| {
                    let e = e.unwrap();
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("ready-")
                        .then_some(e.path())
                })
                .collect::<Vec<_>>()
        };
        let until = Instant::now() + common::time(10);
        while ready().len() < 2 {
            assert!(Instant::now() < until, "parallel removal did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let probe = || {
            env(&mut Command::new(BIN))
                .args(["git", "worktree", "clean", "--json"])
                .arg(&f.repo)
                .output()
                .unwrap()
        };
        let busy = probe();
        assert_eq!(busy.status.code(), Some(1), "{}", text(&busy));
        assert!(text(&busy).contains("Repository is busy"));
        for tree in &trees {
            assert!(tree.join("file").exists());
        }
        let markers = ready();
        assert_eq!(markers.len(), 2);
        if shutdown == "complete" {
            fs::write(&release, "release").unwrap();
        } else {
            unsafe {
                libc::kill(
                    child.id() as i32,
                    if shutdown == "cancel" {
                        libc::SIGINT
                    } else {
                        libc::SIGKILL
                    },
                );
            }
        }
        let out = child.wait_with_output().unwrap();
        if shutdown == "kill" {
            for (index, marker) in markers.iter().enumerate() {
                let process: serde_json::Value =
                    serde_json::from_slice(&fs::read(marker).unwrap()).unwrap();
                let group = process["group"].as_i64().unwrap() as i32;
                let owner = process["owner"].as_i64().unwrap() as i32;
                unsafe {
                    libc::kill(-group, libc::SIGKILL);
                }
                let until = Instant::now() + common::time(5);
                while unsafe { libc::kill(owner, 0) } == 0 {
                    assert!(Instant::now() < until, "orphaned owner stayed alive");
                    std::thread::sleep(Duration::from_millis(10));
                }
                if index == 0 {
                    assert!(text(&probe()).contains("Repository is busy"));
                }
            }
        } else {
            assert_eq!(
                out.status.code(),
                Some(if shutdown == "complete" { 0 } else { 130 }),
                "{}",
                text(&out)
            );
            let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(result["summary"]["workers"], 2);
            assert_eq!(
                result["summary"]["removed"],
                if shutdown == "complete" { 4 } else { 0 }
            );
            let paths = result["results"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["path"].as_str().unwrap())
                .collect::<Vec<_>>();
            assert!(paths.windows(2).all(|pair| pair[0] < pair[1]));
        }
        assert!(probe().status.success(), "lock was not released");
        assert_eq!(
            fs::read_to_string(dirty.join("precious")).unwrap(),
            "keep active work"
        );
        assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), head);
        assert!(git(&f.repo, &["status", "--porcelain"]).is_empty());
        if shutdown == "complete" {
            for tree in &trees {
                assert!(!tree.exists());
            }
            assert_eq!(
                git(
                    &f.repo,
                    &["rev-parse", &format!("refs/workctl/cleanup/{head}")]
                ),
                head
            );
            let counter: serde_json::Value =
                serde_json::from_slice(&fs::read(state.join("counter")).unwrap()).unwrap();
            assert_eq!(counter["maximum"], 2);
        } else {
            for tree in &trees {
                assert!(tree.join("file").exists());
            }
        }
    }
}

#[test]
fn inspection_revalidates_only_owned_registration_races_and_preserves_new_data() {
    for mode in ["owned", "unknown", "idle", "repeated", "commondir"] {
        let f = Fixture::new();
        let pace = common::pace();
        let fast = f.temp.path().join("zz-fast-worktree");
        git(
            &f.repo,
            &["worktree", "add", "--detach", fast.to_str().unwrap()],
        );
        let state = f.temp.path().join("probe");
        fs::create_dir(&state).unwrap();
        struct Release(PathBuf);
        impl Drop for Release {
            fn drop(&mut self) {
                let _ = fs::write(&self.0, "release");
            }
        }
        let release = state.join("release");
        let _guard = Release(release.clone());
        let gate = f.temp.path().join("gate.py");
        fs::write(&gate, r#"import os, pathlib, subprocess, sys, time
root = pathlib.Path(os.environ['PROBE_STATE'])
args = sys.argv[1:]; mode = os.environ['PROBE_MODE']
def wait(name):
    deadline = time.monotonic() + 45 * int(os.environ['WORKCTL_TEST_PACE'])
    while not (root / name).exists():
        if time.monotonic() > deadline: sys.exit(74)
        time.sleep(.01)
is_fast = pathlib.Path.cwd().resolve() == pathlib.Path(os.environ['PROBE_FAST']).resolve()
if 'remove' in args and pathlib.Path(args[-1]).resolve() == pathlib.Path(os.environ['PROBE_SLOW']).resolve():
    (root / 'slow-started').touch(); wait('release')
if is_fast and '--show-toplevel' in args:
    count = root / 'top-count'
    n = int(count.read_text()) + 1 if count.exists() else 1
    count.write_text(str(n))
    if mode != 'idle': wait('slow-started')
    if mode != 'idle' or n >= 2: (root / 'inspect').touch()
if 'worktree' in args and 'list' in args and (root / 'inspect').exists():
    if mode == 'repeated' or not (root / 'injected').exists():
        (root / 'injected').touch()
        message = 'fatal: Invalid path \'missing-registration\': No such file or directory'
        if mode == 'unknown': message = 'fatal: Permission denied'
        if mode == 'commondir': message = 'fatal: failed to read .git/worktrees/sibling/commondir: No such file or directory'
        print(message, file=sys.stderr); sys.exit(128)
sys.exit(subprocess.run([os.environ['REAL_GIT']] + args).returncode)
"#).unwrap();
        let shim = f.shim(r#"
case " $* " in
  *' worktree remove '*)
    for probe_target do :; done
    if [ "$probe_target" = "$PROBE_SLOW" ]; then exec python3 "$PROBE_GATE" "$@"; fi ;;
  *' --show-toplevel '*)
    if [ "$PWD" = "$PROBE_FAST" ] && { [ "$PROBE_MODE" = idle ] || [ ! -e "$PROBE_STATE/inspect" ]; }; then
      exec python3 "$PROBE_GATE" "$@"
    fi ;;
  *' worktree list '*)
    if [ -e "$PROBE_STATE/inspect" ]; then exec python3 "$PROBE_GATE" "$@"; fi ;;
esac
"#);
        let real = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        let mut cmd = Command::new(BIN);
        env(&mut cmd);
        with_shim(&mut cmd, &shim);
        let child = cmd
            .args([
                "git",
                "worktree",
                "clean",
                "--apply",
                "--json",
                "--jobs",
                "2",
                "--timeout",
                (60 * pace).to_string().as_str(),
            ])
            .arg(if mode == "idle" { &fast } else { &f.repo })
            .env(common::PACE, pace.to_string())
            .env("PROBE_STATE", &state)
            .env("PROBE_GATE", &gate)
            .env("PROBE_FAST", fast.canonicalize().unwrap())
            .env("PROBE_SLOW", f.worktree.canonicalize().unwrap())
            .env("PROBE_MODE", mode)
            .env("REAL_GIT", String::from_utf8_lossy(&real.stdout).trim())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let injected = state.join("injected");
        // Both workers may run many Git probes before reaching this rendezvous.
        let until = Instant::now() + Duration::from_secs(30 * pace);
        while !injected.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !injected.exists() {
            // Preserve the start assertion and reap the failed fixture,
            // including its diagnostics, after releasing any owned native gate.
            fs::write(&release, "release").unwrap();
            let out = child.wait_with_output().unwrap();
            panic!(
                "registration fault did not start in time ({mode}): {}",
                text(&out)
            );
        }
        if mode == "owned" || mode == "commondir" {
            fs::write(fast.join("file"), "precious\n").unwrap();
        }
        fs::write(&release, "release").unwrap();
        let out = child.wait_with_output().unwrap();
        let result: serde_json::Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
        let entry = result["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["path"].as_str() == fast.canonicalize().unwrap().to_str())
            .unwrap();
        let recovered = mode == "owned" || mode == "commondir";
        assert_eq!(
            out.status.success(),
            recovered,
            "mode={mode}: {}",
            text(&out)
        );
        assert!(
            fast.exists(),
            "failed or newly dirty ownership must preserve worktree"
        );
        if recovered {
            assert_eq!(entry["status"], "protected", "{}", text(&out));
            assert_eq!(fs::read_to_string(fast.join("file")).unwrap(), "precious\n");
        } else {
            assert_eq!(entry["status"], "blocked", "{}", text(&out));
        }
        let expected = if recovered || mode == "repeated" {
            1
        } else {
            0
        };
        assert_eq!(
            entry["timing"]["registration_revalidations"],
            expected,
            "mode={mode}: {}",
            text(&out)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).contains("Revalidating registration"),
            expected == 1
        );
        assert_eq!(f.worktree.exists(), mode == "idle");
    }
}

#[test]
fn post_removal_verification_waits_for_concurrent_native_removals() {
    let f = Fixture::new();
    let fast = f.temp.path().join("fast-worktree");
    git(
        &f.repo,
        &["worktree", "add", "--detach", fast.to_str().unwrap()],
    );
    let state = f.temp.path().join("coordination");
    fs::create_dir(&state).unwrap();
    let release = state.join("release");
    struct Release(PathBuf);
    impl Drop for Release {
        fn drop(&mut self) {
            let _ = fs::write(&self.0, "release");
        }
    }
    let _release = Release(release.clone());
    let gate = f.temp.path().join("registration-gate.py");
    fs::write(
        &gate,
        r#"import fcntl, json, os, pathlib, subprocess, sys, time
root = pathlib.Path(os.environ['PROBE_STATE'])
args = sys.argv[1:]
def counter(delta):
    with (root / 'counter').open('a+') as file:
        fcntl.flock(file, fcntl.LOCK_EX)
        file.seek(0); data = json.loads(file.read() or '{"active":0,"maximum":0}')
        data['active'] += delta
        data['maximum'] = max(data['maximum'], data['active'])
        file.seek(0); file.truncate(); json.dump(data, file); file.flush()
        return data
if 'remove' not in args:
    if (root / 'fast-finished').exists() and counter(0)['active']:
        (root / 'verification-overlapped-removal').touch()
    sys.exit(subprocess.run([os.environ['REAL_GIT']] + args).returncode)
counter(1)
(root / ('ready-' + str(os.getpid()))).touch()
try:
    deadline = time.monotonic() + 10 * int(os.environ.get('WORKCTL_TEST_PACE', '1'))
    slow = pathlib.Path(args[-1]).resolve() == pathlib.Path(os.environ['PROBE_SLOW']).resolve()
    if slow: (root / 'slow-started').touch()
    while len(list(root.glob('ready-*'))) < 2 or (slow and not (root / 'release').exists()):
        if time.monotonic() > deadline: sys.exit(74)
        time.sleep(0.01)
    result = subprocess.run([os.environ['REAL_GIT']] + args)
    if not slow: (root / 'fast-finished').touch()
    sys.exit(result.returncode)
finally:
    counter(-1)
"#,
    )
    .unwrap();
    let shim = f.shim("case \" $* \" in *' worktree remove '*|*' worktree list '*) exec python3 \"$PROBE_GATE\" \"$@\";; esac");
    let real = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let mut cmd = Command::new(BIN);
    env(&mut cmd);
    with_shim(&mut cmd, &shim);
    let child = cmd
        .args([
            "git",
            "worktree",
            "clean",
            "--apply",
            "--json",
            "--jobs",
            "2",
            "--timeout",
            common::secs(15).to_string().as_str(),
        ])
        .arg(&f.repo)
        .env("PROBE_STATE", &state)
        .env("PROBE_GATE", &gate)
        .env("PROBE_SLOW", &f.worktree)
        .env("REAL_GIT", String::from_utf8_lossy(&real.stdout).trim())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait(&state.join("slow-started"));
    wait(&state.join("fast-finished"));
    assert!(
        f.worktree.exists(),
        "slow native removal must still be gated"
    );
    let overlap = state.join("verification-overlapped-removal");
    let until = Instant::now() + common::time(1);
    while !overlap.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    fs::write(&release, "release").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        !overlap.exists(),
        "verification raced an active native removal"
    );
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["summary"]["removed"], 2);
    assert!(!f.worktree.exists() && !fast.exists());
    let count: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("counter")).unwrap()).unwrap();
    assert_eq!(count["maximum"], 2, "native removals must still overlap");
}

#[test]
fn native_removal_recovers_from_an_overlapping_sibling_registration_loss() {
    for dirty in [false, true] {
        let f = Fixture::new();
        let sibling = f.worktree.canonicalize().unwrap();
        let sibling_gitdir = git(&sibling, &["rev-parse", "--absolute-git-dir"]);
        let target = f.temp.path().join("target-worktree");
        git(
            &f.repo,
            &["worktree", "add", "--detach", target.to_str().unwrap()],
        );
        let target = target.canonicalize().unwrap();
        let shim = f.shim(
            r#"
wait_for() {
    attempts=0
    while [ ! -e "$1" ]; do
        [ "$attempts" -lt "$((1000 * PACE))" ] || exit 74
        attempts=$((attempts + 1))
        sleep 0.01
    done
}
case " $* " in
    *' worktree remove '*)
        for path do :; done
        if [ "$path" = "$SIBLING" ]; then
            touch "$PROBE/sibling-started"
            wait_for "$PROBE/target-failed"
        elif [ "$path" = "$TARGET" ] && [ ! -e "$PROBE/target-failed" ]; then
            wait_for "$PROBE/sibling-started"
            if [ "$DIRTY" = yes ]; then printf 'keep this\n' > "$TARGET/file"; fi
            touch "$PROBE/target-failed"
            printf "fatal: Invalid path '%s': No such file or directory\n" "$SIBLING_GITDIR" >&2
            exit 128
        fi ;;
esac
"#,
        );
        let mut command = Command::new(BIN);
        env(&mut command);
        with_shim(&mut command, &shim);
        let out = command
            .args([
                "git", "worktree", "clean", "--apply", "--json", "--jobs", "2",
            ])
            .arg(&f.repo)
            .env("PROBE", f.temp.path())
            .env("SIBLING", &sibling)
            .env("SIBLING_GITDIR", sibling_gitdir.trim())
            .env("TARGET", &target)
            .env("DIRTY", if dirty { "yes" } else { "no" })
            .output()
            .unwrap();
        assert!(
            f.temp.path().join("target-failed").is_file() && !sibling.exists(),
            "{}",
            text(&out)
        );
        if dirty {
            assert!(!out.status.success(), "{}", text(&out));
            assert_eq!(
                fs::read_to_string(target.join("file")).unwrap(),
                "keep this\n"
            );
        } else {
            assert!(out.status.success(), "{}", text(&out));
            assert!(!target.exists());
        }
    }
}

#[test]
fn parallel_cleanup_serializes_recovery_of_shared_heads() {
    let f = Fixture::new();
    for n in 0..7 {
        let tree = f.temp.path().join(format!("linked-{n}"));
        git(
            &f.repo,
            &["worktree", "add", "--detach", tree.to_str().unwrap()],
        );
    }
    let updates = f.temp.path().join("updates");
    let shim = f.shim("case \" $* \" in *' update-ref '*) printf 'update\\n' >> \"$PROBE_UPDATES\"; sleep 0.3;; esac");
    let mut command = Command::new(BIN);
    env(&mut command);
    with_shim(&mut command, &shim);
    let out = command
        .args([
            "git", "worktree", "clean", "--apply", "--json", "--jobs", "8",
        ])
        .arg(&f.repo)
        .env("PROBE_UPDATES", &updates)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["summary"]["removed"], 8);
    assert_eq!(fs::read_to_string(updates).unwrap(), "update\n");
    assert_eq!(
        git(&f.repo, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        1
    );
    let head = git(&f.repo, &["rev-parse", "HEAD"]);
    assert_eq!(
        git(
            &f.repo,
            &["rev-parse", &format!("refs/workctl/cleanup/{head}")]
        ),
        head
    );
    for entry in result["results"].as_array().unwrap() {
        assert_eq!(entry["timing"]["inspection_count"], 2);
        let total = entry["timing"]["elapsed_seconds"].as_f64().unwrap();
        for key in ["inspection_seconds", "recovery_seconds", "removal_seconds"] {
            let phase = entry["timing"][key].as_f64().unwrap();
            assert!(phase > 0.0 && phase < total);
        }
    }
}

#[test]
fn cleanup_internal_worker_requires_supervisor_descriptors() {
    let out = env(&mut Command::new(BIN))
        .args([
            "--internal-cleanup-worker",
            "worktree",
            "remove",
            "--",
            "/unused",
        ])
        .env_remove("WORKCTL_CLEANUP_LOCK")
        .env_remove("WORKCTL_CLEANUP_TERMINAL")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn cleanup_preserves_nested_data_created_during_final_git_probes() {
    let f = Fixture::new();
    fs::write(f.repo.join(".git/info/exclude"), "ignored/\n").unwrap();
    fs::create_dir(f.worktree.join("ignored")).unwrap();
    let shim = f.shim(
        r#"
case " $* " in *' ls-files -v -z '*)
  n=0; [ ! -f "$PROBE_COUNT" ] || n=$(cat "$PROBE_COUNT")
  n=$((n+1)); printf '%s' "$n" > "$PROBE_COUNT"
  if [ "$n" = 4 ]; then
    mkdir -p "$PROBE_WORKTREE/ignored/new/.git"
    printf precious > "$PROBE_WORKTREE/ignored/new/.git/config"
  fi;;
esac
"#,
    );
    let mut command = Command::new(BIN);
    env(&mut command);
    command
        .args(["git", "worktree", "clean", "--apply", "--json"])
        .arg(&f.worktree)
        .env("PROBE_COUNT", f.temp.path().join("count"))
        .env("PROBE_WORKTREE", &f.worktree);
    with_shim(&mut command, &shim);
    let out = command.output().unwrap();
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["summary"]["removed"], 0, "{}", text(&out));
    assert_eq!(
        fs::read_to_string(f.worktree.join("ignored/new/.git/config")).unwrap(),
        "precious"
    );
    f.unchanged();
}

#[test]
fn bulk_age_selection_excludes_young_and_excluded_dirty_worktrees() {
    let f = Fixture::new();
    fs::write(f.worktree.join("file"), "old tracked edit").unwrap();
    fs::write(f.worktree.join("loose"), "old untracked").unwrap();
    git(&f.worktree, &["config", "core.excludesFile", "/dev/null"]);
    fs::write(f.worktree.join(".gitignore"), "ignored\n").unwrap();
    fs::write(f.worktree.join("ignored"), "old ignored").unwrap();
    std::thread::sleep(Duration::from_secs(31));
    let young = f.temp.path().join("young");
    git(
        &f.repo,
        &["worktree", "add", "--detach", young.to_str().unwrap()],
    );
    fs::write(young.join("file"), "young edit").unwrap();
    let run = |apply: bool, exclude: bool| {
        let mut c = Command::new(BIN);
        env(&mut c).args([
            "git",
            "worktree",
            "clean",
            "--json",
            "--older-than",
            "30s",
            "--discard-all-local",
        ]);
        if apply {
            c.arg("--apply");
        }
        if exclude {
            c.arg("--exclude").arg(&f.worktree);
        }
        let out = c.arg(f.temp.path()).arg(&f.repo).output().unwrap();
        assert!(out.status.success(), "{}", text(&out));
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let preview = run(false, false);
    assert_eq!(preview["results"].as_array().unwrap().len(), 1);
    assert_eq!(preview["results"][0]["status"], "would remove");
    assert_eq!(
        preview["results"][0]["age"]["source"],
        "filesystem_creation_time"
    );
    assert!(f.worktree.exists());
    assert!(run(true, true)["results"].as_array().unwrap().is_empty());
    // Replaying the suggested command must keep the age predicate if this
    // pathname becomes a newly created, otherwise valid worktree directory.
    let saved = f.temp.path().join("selected-original");
    fs::rename(&f.worktree, &saved).unwrap();
    fs::create_dir(&f.worktree).unwrap();
    fs::copy(saved.join(".git"), f.worktree.join(".git")).unwrap();
    fs::copy(saved.join("file"), f.worktree.join("file")).unwrap();
    fs::write(f.worktree.join("precious"), "young replacement").unwrap();
    let next_bin = f.temp.path().join("next-bin");
    fs::create_dir(&next_bin).unwrap();
    symlink(BIN, next_bin.join("workctl")).unwrap();
    let replay = env(&mut Command::new("bash"))
        .args([
            "-c",
            preview["results"][0]["next_step"]["command"]
                .as_str()
                .unwrap(),
        ])
        .env(
            "PATH",
            format!("{}:{}", next_bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("WORKCTL_STATE_DIR", f.temp.path().join("history"))
        .output()
        .unwrap();
    assert_eq!(replay.status.code(), Some(1), "{}", text(&replay));
    assert_eq!(
        fs::read_to_string(f.worktree.join("precious")).unwrap(),
        "young replacement"
    );
    let replacement = f.temp.path().join("young-replacement");
    fs::rename(&f.worktree, &replacement).unwrap();
    fs::remove_file(replacement.join(".git")).unwrap();
    fs::rename(saved, &f.worktree).unwrap();
    let applied = run(true, false);
    assert_eq!(applied["results"][0]["status"], "removed");
    assert!(!f.worktree.exists());
    assert_eq!(
        fs::read_to_string(young.join("file")).unwrap(),
        "young edit"
    );
    assert!(f.repo.join("file").exists());
    let recovery = applied["results"][0]["evidence"]["recovery_ref"]
        .as_str()
        .unwrap();
    assert_eq!(
        git(&f.repo, &["show", &format!("{recovery}:file")]),
        "published"
    );
    let history = env(&mut Command::new(BIN))
        .args(["history", applied["run_id"].as_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(history.status.success(), "{}", text(&history));
    let history: serde_json::Value = serde_json::from_slice(&history.stdout).unwrap();
    assert_eq!(history["targets"][0]["age"], applied["results"][0]["age"]);
    assert_eq!(
        history["options"]["cutoff_unix_seconds"],
        applied["cutoff_unix_seconds"]
    );
}

#[test]
fn inventory_is_incomplete_when_an_orphan_cannot_be_measured() {
    let f = Fixture::new();
    let path = orphan(&f);
    let sealed = path.join("sealed");
    fs::create_dir(&sealed).unwrap();
    fs::write(sealed.join("inside"), "unreadable").unwrap();
    fs::set_permissions(&sealed, fs::Permissions::from_mode(0o000)).unwrap();
    let out = env(&mut Command::new(BIN))
        .args(["git", "worktree", "inventory", "--json", "--storage"])
        .arg(f.temp.path())
        .output()
        .unwrap();
    fs::set_permissions(&sealed, fs::Permissions::from_mode(0o755)).unwrap();
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        result["orphans"][0]["storage"]["complete"],
        false,
        "{}",
        text(&out)
    );
    assert_eq!(result["status"], "incomplete", "{}", text(&out));
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
}

#[test]
fn workspace_scope_inventory_uses_same_selection_and_reports_storage() {
    let f = Fixture::new();
    let config = f.temp.path().join("workspace.json");
    fs::write(&config, serde_json::to_vec(&serde_json::json!({"schema_version":1,"scopes":{"test":{"roots":[f.repo,f.temp.path()],"exclusions":[]}}})).unwrap()).unwrap();
    let out = env(&mut Command::new(BIN))
        .args([
            "git",
            "worktree",
            "inventory",
            "--json",
            "--workspace-config",
        ])
        .arg(&config)
        .args(["--scope", "test", "--storage"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["results"].as_array().unwrap().len(), 1);
    assert!(result["results"][0]["storage"]["allocated_bytes"].is_u64());
    assert_eq!(result["results"][0]["storage"]["complete"], true);
    assert_eq!(result["primary_inventory"][0]["state"]["branch"], "main");
    assert!(result["primary_inventory"][0]["state"]["common_bytes"].is_array());
    let invalid = env(&mut Command::new(BIN))
        .args([
            "git",
            "worktree",
            "clean",
            "--scope",
            "test",
            "--workspace-config",
        ])
        .arg(&config)
        .arg(&f.repo)
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2));
}

#[test]
fn abandoned_merge_requires_separate_authorization_and_preserves_merge_heads() {
    let f = Fixture::new();
    git(&f.worktree, &["checkout", "-b", "other"]);
    fs::write(f.worktree.join("file"), "other\n").unwrap();
    git(&f.worktree, &["commit", "-am", "other"]);
    let other = git(&f.worktree, &["rev-parse", "HEAD"]);
    git(&f.worktree, &["checkout", "feature"]);
    fs::write(f.worktree.join("file"), "feature\n").unwrap();
    git(&f.worktree, &["commit", "-am", "feature"]);
    assert!(!env(Command::new("git").current_dir(&f.worktree))
        .args(["merge", "other"])
        .output()
        .unwrap()
        .status
        .success());
    let run = |discard_operations: bool| {
        let mut c = Command::new(BIN);
        env(&mut c).args([
            "git",
            "worktree",
            "clean",
            "--json",
            "--apply",
            "--discard-all-local",
        ]);
        if discard_operations {
            c.arg("--discard-operations");
        }
        c.arg(&f.worktree).output().unwrap()
    };
    let refused = run(false);
    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused));
    assert!(f.worktree.exists());
    let preview = env(&mut Command::new(BIN))
        .args([
            "git",
            "worktree",
            "clean",
            "--json",
            "--discard-all-local",
            "--discard-operations",
        ])
        .arg(&f.worktree)
        .output()
        .unwrap();
    assert!(preview.status.success(), "{}", text(&preview));
    let preview: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    let command = preview["results"][0]["next_step"]["command"]
        .as_str()
        .unwrap();
    let bin = f.temp.path().join("next-bin");
    fs::create_dir(&bin).unwrap();
    symlink(BIN, bin.join("workctl")).unwrap();
    let removed = env(&mut Command::new("bash"))
        .args(["-c", command])
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("WORKCTL_STATE_DIR", f.temp.path().join("history"))
        .output()
        .unwrap();
    assert!(removed.status.success(), "{}", text(&removed));
    assert!(!f.worktree.exists());
    let refs = git(
        &f.repo,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/workctl/cleanup/",
        ],
    );
    assert!(refs.lines().any(|oid| oid == other));
}

#[test]
fn orphan_removal_shares_the_lock_held_for_its_repository() {
    // The container holds a registered worktree and an orphan of the same
    // repository, so the invocation already holds that repository's lock.
    let f = Fixture::new();
    let path = orphan(&f);
    let mut cmd = Command::new(BIN);
    env(&mut cmd)
        .args([
            "git",
            "worktree",
            "clean",
            "--json",
            "--apply",
            "--remove-orphans",
            "--discard-all-local",
        ])
        .arg(f.temp.path())
        .env("WORKCTL_STATE_DIR", f.temp.path().join("history"));
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert!(!path.exists(), "{}", text(&out));
    assert!(!f.worktree.exists(), "{}", text(&out));
    assert!(f.repo.join("file").is_file());
}

#[test]
fn verified_orphan_removal_is_explicit_and_blocks_nested_repository_data() {
    for nested in [false, true] {
        let f = Fixture::new();
        fs::write(
            f.worktree.join("Cargo.lock"),
            "ordinary dependency lockfile",
        )
        .unwrap();
        fs::create_dir(f.worktree.join("modules")).unwrap();
        fs::write(f.worktree.join("modules/data"), "ordinary project data").unwrap();
        let metadata = PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
        fs::remove_dir_all(metadata).unwrap();
        if nested {
            fs::create_dir(f.worktree.join("nested")).unwrap();
            git(&f.worktree.join("nested"), &["init"]);
        }
        let mut cmd = Command::new(BIN);
        env(&mut cmd)
            .args([
                "git",
                "worktree",
                "clean",
                "--json",
                "--apply",
                "--remove-orphans",
                "--discard-all-local",
            ])
            .arg(&f.worktree)
            .env("WORKCTL_STATE_DIR", f.temp.path().join("history"));
        let out = cmd.output().unwrap();
        if nested {
            assert!(!out.status.success(), "{}", text(&out));
            assert!(f.worktree.join("nested/.git").is_dir());
        } else {
            assert!(out.status.success(), "{}", text(&out));
            assert!(!f.worktree.exists());
            let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(
                value["results"][0]["commit_recovery"],
                "unavailable_missing_registration"
            );
        }
    }
}

#[test]
fn bulk_discard_never_bypasses_process_locks_or_nested_repositories() {
    for marker in ["index.lock", "nested/.git"] {
        let f = Fixture::new();
        if marker == "index.lock" {
            let own = PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
            fs::write(own.join(marker), "lock").unwrap();
        } else {
            fs::create_dir_all(f.worktree.join(marker)).unwrap();
        }
        let out = env(&mut Command::new(BIN))
            .args([
                "git",
                "worktree",
                "clean",
                "--apply",
                "--discard-all-local",
                "--discard-operations",
                "--json",
            ])
            .arg(&f.worktree)
            .env("WORKCTL_STATE_DIR", f.temp.path().join("history"))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        f.unchanged();
    }
}

#[test]
fn cleanup_history_reconciliation_requires_new_apply_and_rejects_reused_paths() {
    let f = Fixture::new();
    let state = f.temp.path().join("history");
    let own = PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
    fs::write(own.join("index.lock"), "busy").unwrap();
    let out = env(&mut Command::new(BIN))
        .args(["git", "worktree", "clean", "--apply", "--json"])
        .arg(&f.worktree)
        .env("WORKCTL_STATE_DIR", &state)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = result["run_id"].as_str().unwrap();
    let inspect = env(&mut Command::new(BIN))
        .args(["history", id, "--unsuccessful", "--json"])
        .env("WORKCTL_STATE_DIR", &state)
        .output()
        .unwrap();
    assert!(inspect.status.success(), "{}", text(&inspect));
    let history: serde_json::Value = serde_json::from_slice(&inspect.stdout).unwrap();
    assert_eq!(history["targets"].as_array().unwrap().len(), 1);
    assert_eq!(history["targets"][0]["outcome"]["kind"], "git_operation");
    fs::remove_file(own.join("index.lock")).unwrap();
    let preview = env(&mut Command::new(BIN))
        .args(["git", "worktree", "clean", "--reconcile", id, "--json"])
        .env("WORKCTL_STATE_DIR", &state)
        .output()
        .unwrap();
    assert!(preview.status.success(), "{}", text(&preview));
    f.unchanged();
    let original = f.temp.path().join("saved-original");
    fs::rename(&f.worktree, &original).unwrap();
    fs::create_dir(&f.worktree).unwrap();
    // A valid replacement marker and explicit discard defeat the ordinary
    // discovery/local-data guards: only the saved directory identity protects it.
    fs::copy(original.join(".git"), f.worktree.join(".git")).unwrap();
    fs::copy(original.join("file"), f.worktree.join("file")).unwrap();
    fs::write(f.worktree.join("precious"), "replacement").unwrap();
    let refused = env(&mut Command::new(BIN))
        .args([
            "git",
            "worktree",
            "clean",
            "--reconcile",
            id,
            "--apply",
            "--discard-all-local",
            "--json",
        ])
        .env("WORKCTL_STATE_DIR", &state)
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused));
    assert_eq!(
        fs::read_to_string(f.worktree.join("precious")).unwrap(),
        "replacement"
    );
}

#[test]
fn doctor_managed_and_profile_checks_are_diagnostic_only() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(home.join(".local/bin")).unwrap();
    fs::write(home.join(".local/bin/workctl"), "foreign").unwrap();
    let out = env(&mut Command::new(BIN))
        .args(["doctor", "--json", "--profile", "code", "--home"])
        .arg(&home)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        value["checks"]["auth_requirements"]["providers_invoked"],
        false
    );
    assert_eq!(value["checks"]["managed_installation"]["checked"], true);
    assert_eq!(
        fs::read_to_string(home.join(".local/bin/workctl")).unwrap(),
        "foreign"
    );
    assert!(!home.join(".local/bin/workstation-tools").exists());
}

#[test]
fn bulk_exclusions_are_applied_before_discard_authority() {
    for descendant in [false, true] {
        let f = Fixture::new();
        fs::write(f.worktree.join("file"), "excluded tracked work").unwrap();
        let out = env(&mut Command::new(BIN))
            .args([
                "git",
                "worktree",
                "clean",
                "--json",
                "--apply",
                "--discard-all-local",
                "--exclude",
            ])
            .arg(if descendant {
                f.worktree.join("file")
            } else {
                f.worktree.clone()
            })
            .arg(&f.repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["results"], serde_json::json!([]));
        assert_eq!(
            fs::read_to_string(f.worktree.join("file")).unwrap(),
            "excluded tracked work"
        );
    }
}

#[test]
fn unsafe_history_storage_blocks_mutation_and_malformed_runs_remain_visible() {
    let f = Fixture::new();
    let state = f.temp.path().join("private-history");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let alias = f.temp.path().join("history-symlink");
    symlink(&state, &alias).unwrap();
    let out = env(&mut Command::new(BIN))
        .args(["git", "worktree", "clean", "--apply", "--json"])
        .arg(&f.worktree)
        .env("WORKCTL_STATE_DIR", &alias)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    f.unchanged();
    let bad = state.join("run-truncated");
    fs::create_dir(&bad).unwrap();
    fs::set_permissions(&bad, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(bad.join("summary.json"), b"{\"schema_version\":").unwrap();
    fs::set_permissions(bad.join("summary.json"), fs::Permissions::from_mode(0o600)).unwrap();
    let out = env(&mut Command::new(BIN))
        .args(["history", "--json"])
        .env("WORKCTL_STATE_DIR", &state)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["runs"][0]["status"], "incomplete_record");
    let pending = state.join("run-pending");
    fs::create_dir(&pending).unwrap();
    fs::set_permissions(&pending, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(pending.join("summary.json"),serde_json::to_vec(&serde_json::json!({"schema_version":1,"run_id":"run-pending","operation":"git.worktree.clean","status":"in_progress","targets":[{"status":"removed"}]})).unwrap()).unwrap();
    fs::set_permissions(
        pending.join("summary.json"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let unfinished = env(&mut Command::new(BIN))
        .args(["history", "--unsuccessful", "--json"])
        .env("WORKCTL_STATE_DIR", &state)
        .output()
        .unwrap();
    assert!(unfinished.status.success());
    let unfinished: serde_json::Value = serde_json::from_slice(&unfinished.stdout).unwrap();
    assert!(unfinished["runs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["run_id"] == "run-pending" && r["status"] == "in_progress"));

    let out = env(&mut Command::new(BIN))
        .args(["history", "run-truncated", "--json"])
        .env("WORKCTL_STATE_DIR", &state)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn concurrent_cleanup_runs_publish_private_distinct_complete_records() {
    let a = Fixture::new();
    let b = Fixture::new();
    let state = a.temp.path().join("shared-history");
    let spawn = |f: &Fixture| {
        env(&mut Command::new(BIN))
            .args(["git", "worktree", "clean", "--apply", "--json"])
            .arg(&f.worktree)
            .env("WORKCTL_STATE_DIR", &state)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = spawn(&a);
    let second = spawn(&b);
    let first = first.wait_with_output().unwrap();
    let second = second.wait_with_output().unwrap();
    for out in [&first, &second] {
        assert!(out.status.success(), "{}", text(out));
    }
    let av: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    let bv: serde_json::Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_ne!(av["run_id"], bv["run_id"]);
    for id in [
        av["run_id"].as_str().unwrap(),
        bv["run_id"].as_str().unwrap(),
    ] {
        let dir = state.join(id);
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let record = dir.join("summary.json");
        assert_eq!(
            fs::metadata(&record).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let record: serde_json::Value = serde_json::from_slice(&fs::read(record).unwrap()).unwrap();
        assert_eq!(record["status"], "completed");
        assert_eq!(record["targets"][0]["status"], "removed");
    }
}

#[test]
fn orphan_symlink_selection_never_authorizes_removing_the_destination() {
    let f = Fixture::new();
    let own = PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
    fs::remove_dir_all(own).unwrap();
    let alias = f.temp.path().join("orphan-alias");
    symlink(&f.worktree, &alias).unwrap();
    let out = env(&mut Command::new(BIN))
        .args([
            "git",
            "worktree",
            "clean",
            "--apply",
            "--json",
            "--remove-orphans",
            "--discard-all-local",
        ])
        .arg(&alias)
        .env("WORKCTL_STATE_DIR", f.temp.path().join("history"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(f.worktree.join("file").is_file());
}

#[test]
fn abandoned_rebase_preserves_original_history_before_discarding_metadata() {
    let f = Fixture::new();
    git(&f.worktree, &["checkout", "-b", "other"]);
    fs::write(f.worktree.join("file"), "other\n").unwrap();
    git(&f.worktree, &["commit", "-am", "other"]);
    let onto = git(&f.worktree, &["rev-parse", "HEAD"]);
    git(&f.worktree, &["checkout", "feature"]);
    fs::write(f.worktree.join("file"), "feature\n").unwrap();
    git(&f.worktree, &["commit", "-am", "feature"]);
    let original = git(&f.worktree, &["rev-parse", "HEAD"]);
    let rebase = env(Command::new("git").current_dir(&f.worktree))
        .args(["rebase", "other"])
        .output()
        .unwrap();
    assert!(!rebase.status.success());
    let out = env(&mut Command::new(BIN))
        .args([
            "git",
            "worktree",
            "clean",
            "--json",
            "--apply",
            "--discard-all-local",
            "--discard-operations",
        ])
        .arg(&f.worktree)
        .env("WORKCTL_STATE_DIR", f.temp.path().join("history"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert!(!f.worktree.exists());
    for oid in [original, onto] {
        assert_eq!(
            git(
                &f.repo,
                &["rev-parse", &format!("refs/workctl/cleanup/{oid}")]
            ),
            oid
        );
    }
}

#[test]
fn orphan_removal_refuses_actual_common_repository_process_locks() {
    let f = Fixture::new();
    let own = PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
    fs::remove_dir_all(own).unwrap();
    fs::write(f.repo.join(".git/index.lock"), "actual Git process lock").unwrap();
    let out = env(&mut Command::new(BIN))
        .args([
            "git",
            "worktree",
            "clean",
            "--apply",
            "--json",
            "--remove-orphans",
            "--discard-all-local",
        ])
        .arg(&f.worktree)
        .env("WORKCTL_STATE_DIR", f.temp.path().join("history"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(f.worktree.join("file").is_file());
    assert!(f.repo.join(".git/index.lock").exists());
    assert!(text(&out).contains("index.lock"));
}

#[test]
fn history_publication_failure_after_removal_is_incomplete_and_reconciles_without_redeletion() {
    let f = Fixture::new();
    let state = f.temp.path().join("history");
    let hook = f.repo.join(".git/hooks/reference-transaction");
    fs::write(&hook,"#!/bin/sh\nfor directory in \"$WORKCTL_STATE_DIR\"/run-*; do chmod 500 \"$directory\"; done\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let head = git(&f.worktree, &["rev-parse", "HEAD"]);
    let out = env(&mut Command::new(BIN))
        .args(["git", "worktree", "clean", "--apply", "--json"])
        .arg(&f.worktree)
        .env("WORKCTL_STATE_DIR", &state)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(!f.worktree.exists());
    assert!(text(&out).contains("history write failed"));
    assert_eq!(
        git(
            &f.repo,
            &["rev-parse", &format!("refs/workctl/cleanup/{head}")]
        ),
        head
    );
    let run = fs::read_dir(&state)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(run.join("summary.json")).unwrap()).unwrap();
    assert_eq!(record["status"], "in_progress");
    assert_eq!(record["targets"][0]["status"], "pending");
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).unwrap();
    let out = env(&mut Command::new(BIN))
        .args([
            "git",
            "worktree",
            "clean",
            "--reconcile",
            record["run_id"].as_str().unwrap(),
            "--json",
        ])
        .env("WORKCTL_STATE_DIR", &state)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["results"], serde_json::json!([]));
    assert!(f.repo.join("file").is_file());
}

#[cfg(target_os = "macos")]
#[test]
fn age_selection_never_applies_an_old_timestamp_to_a_young_replacement() {
    for orphan in [false, true] {
        let f = Fixture::new();
        if orphan {
            let own = PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
            fs::remove_dir_all(own).unwrap();
        }
        let library = f.temp.path().join("selection-race.dylib");
        let compiled = Command::new("cc")
            .args(["-dynamiclib", "-o"])
            .arg(&library)
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/worktree_selection_race.c"),
            )
            .output()
            .unwrap();
        assert!(compiled.status.success(), "{}", text(&compiled));
        let real = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        assert!(real.status.success());
        let real = String::from_utf8(real.stdout).unwrap();
        let shim = f.shim(
            r#"
case " $* " in *' worktree list --porcelain -z '*)
  "$WORKCTL_RACE_REAL_GIT" "$@"
  result=$?
  : > "$WORKCTL_RACE_ARMED"
  exit "$result";;
esac
"#,
        );
        std::thread::sleep(Duration::from_millis(1200));
        let armed = f.temp.path().join("armed");
        let done = f.temp.path().join("done");
        let saved = f.temp.path().join("saved");
        let mut cmd = Command::new(BIN);
        env(&mut cmd)
            .args([
                "git",
                "worktree",
                "clean",
                "--json",
                "--older-than",
                "1s",
                "--discard-all-local",
                "--apply",
            ])
            .arg(if orphan { f.temp.path() } else { &f.repo })
            .env("DYLD_INSERT_LIBRARIES", &library)
            .env("WORKCTL_RACE_REAL_GIT", real.trim())
            .env("WORKCTL_RACE_TARGET", f.worktree.canonicalize().unwrap())
            .env("WORKCTL_RACE_ARMED", &armed)
            .env("WORKCTL_RACE_DONE", &done)
            .env("WORKCTL_RACE_SAVED", &saved)
            .env("WORKCTL_STATE_DIR", f.temp.path().join("history"));
        if orphan {
            cmd.arg("--remove-orphans");
        }
        with_shim(&mut cmd, &shim);
        let out = cmd.output().unwrap();
        assert!(
            done.exists(),
            "filesystem race did not execute: {}",
            text(&out)
        );
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        assert_eq!(
            fs::read_to_string(f.worktree.join("precious")).unwrap(),
            "young replacement\n"
        );
        assert!(saved.join("file").exists());
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["results"][0]["status"], "blocked");
        assert!(result["results"][0]["reason"]
            .as_str()
            .unwrap()
            .contains(if orphan {
                "ownership changed"
            } else {
                "identity changed"
            }));
        let created = fs::metadata(&f.worktree)
            .unwrap()
            .created()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        assert!(created > result["cutoff_unix_seconds"].as_f64().unwrap());
        assert!(git(&f.repo, &["for-each-ref", "refs/workctl/cleanup/"]).is_empty());
    }
}

#[test]
fn abandoned_rebase_preserves_autostash_and_rewritten_commits_in_recovery_history() {
    let f = Fixture::new();
    git(&f.worktree, &["checkout", "-b", "other"]);
    fs::write(f.worktree.join("file"), "other\n").unwrap();
    git(&f.worktree, &["commit", "-am", "other"]);
    git(&f.worktree, &["checkout", "feature"]);
    fs::write(f.worktree.join("file"), "feature\n").unwrap();
    git(&f.worktree, &["commit", "-am", "feature"]);
    let feature = git(&f.worktree, &["rev-parse", "HEAD"]);
    git(
        &f.worktree,
        &["commit", "--allow-empty", "-m", "intermediate rebase edit"],
    );
    let rewritten = git(&f.worktree, &["rev-parse", "HEAD"]);
    git(&f.worktree, &["reset", "--hard", &feature]);
    fs::write(f.worktree.join("file"), "stashed local work\n").unwrap();
    let rebase = env(Command::new("git").current_dir(&f.worktree))
        .args(["rebase", "--autostash", "other"])
        .output()
        .unwrap();
    assert!(!rebase.status.success());
    let own = PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
    fs::write(
        own.join("rebase-merge/rewritten-list"),
        format!("{feature} {rewritten}\n"),
    )
    .unwrap();
    let stash = fs::read_to_string(own.join("rebase-merge/autostash"))
        .unwrap()
        .trim()
        .to_owned();
    let out = env(&mut Command::new(BIN))
        .args([
            "git",
            "worktree",
            "clean",
            "--json",
            "--apply",
            "--discard-all-local",
            "--discard-operations",
        ])
        .arg(&f.worktree)
        .env("WORKCTL_STATE_DIR", f.temp.path().join("history"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert!(!f.worktree.exists());
    let reference = format!("refs/workctl/cleanup/{stash}");
    assert_eq!(git(&f.repo, &["rev-parse", "--verify", &reference]), stash);
    assert_eq!(
        git(&f.repo, &["show", &format!("{reference}:file")]),
        "stashed local work"
    );
    assert_eq!(
        git(
            &f.repo,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/workctl/cleanup/{rewritten}")
            ]
        ),
        rewritten
    );
}

#[test]
fn empty_rebase_commit_metadata_blocks_both_discard_options() {
    let f = Fixture::new();
    git(&f.worktree, &["checkout", "-b", "other"]);
    fs::write(f.worktree.join("file"), "other\n").unwrap();
    git(&f.worktree, &["commit", "-am", "other"]);
    git(&f.worktree, &["checkout", "feature"]);
    fs::write(f.worktree.join("file"), "feature\n").unwrap();
    git(&f.worktree, &["commit", "-am", "feature"]);
    assert!(!env(Command::new("git").current_dir(&f.worktree))
        .args(["rebase", "other"])
        .output()
        .unwrap()
        .status
        .success());
    let own = PathBuf::from(git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
    fs::write(own.join("rebase-merge/orig-head"), "").unwrap();
    let out = env(&mut Command::new(BIN))
        .args([
            "git",
            "worktree",
            "clean",
            "--apply",
            "--json",
            "--discard-all-local",
            "--discard-operations",
        ])
        .arg(&f.worktree)
        .env("WORKCTL_STATE_DIR", f.temp.path().join("history"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("empty operation commit metadata"));
    f.unchanged();
    assert!(git(&f.repo, &["for-each-ref", "refs/workctl/cleanup/"]).is_empty());
}

#[test]
fn cleanup_next_step_keeps_exclusions_when_the_selected_path_becomes_an_alias() {
    let f = Fixture::new();
    let keep = f.temp.path().join("keep");
    git(
        &f.repo,
        &["worktree", "add", "--detach", keep.to_str().unwrap()],
    );
    fs::write(keep.join("file"), "excluded work").unwrap();
    let preview = env(&mut Command::new(BIN))
        .args([
            "git",
            "worktree",
            "clean",
            "--json",
            "--discard-all-local",
            "--exclude",
        ])
        .arg(&keep)
        .arg(&f.repo)
        .output()
        .unwrap();
    assert!(preview.status.success(), "{}", text(&preview));
    let preview: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(preview["results"].as_array().unwrap().len(), 1);
    fs::rename(&f.worktree, f.temp.path().join("saved-selected")).unwrap();
    symlink(&keep, &f.worktree).unwrap();
    let bin = f.temp.path().join("next-bin");
    fs::create_dir(&bin).unwrap();
    symlink(BIN, bin.join("workctl")).unwrap();
    let out = env(&mut Command::new("bash"))
        .args([
            "-c",
            preview["results"][0]["next_step"]["command"]
                .as_str()
                .unwrap(),
        ])
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("WORKCTL_STATE_DIR", f.temp.path().join("history"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert_eq!(
        fs::read_to_string(keep.join("file")).unwrap(),
        "excluded work"
    );
}
