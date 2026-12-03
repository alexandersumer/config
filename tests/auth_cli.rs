//! Real workctl CLI, OS process groups, pipes, locks, argv and files. The external
//! provider CLIs are simulated; real account/cache proof lives in auth_live.rs.
mod common;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
const BIN: &str = env!("CARGO_BIN_EXE_workctl");
const SECRET: &str = "AUTH_SECRET_MUST_NEVER_APPEAR";

fn provider_source() -> &'static str {
    static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SOURCE.get_or_init(|| {
        // macOS /usr/bin/python3 is a developer-tool launcher. Resolve it once
        // before any auth deadline starts, rather than launching it per probe.
        let output = Command::new("/usr/bin/python3")
            .args(["-c", "import sys; print(sys.executable)"])
            .output()
            .expect("resolve provider simulator interpreter");
        assert!(
            output.status.success(),
            "Python 3 is required for auth CLI fixtures"
        );
        let python = String::from_utf8(output.stdout).unwrap();
        let python = python.trim();
        assert!(
            std::path::Path::new(python).is_absolute() && !python.chars().any(char::is_whitespace),
            "simulator needs an absolute interpreter path without whitespace"
        );
        let (_, body) = include_str!("fixtures/auth_provider.py")
            .split_once('\n')
            .unwrap();
        format!("#!{python}\n{body}")
    })
}

// Bound independent fixture groups, not concurrency inside the system under
// test. Each group may now launch several providers (and two workctl processes).
// Unbounded test-harness parallelism would measure host scheduling delays against
// short credential lifetimes instead of the intended auth contracts.
static FIXTURE_SLOTS: (std::sync::Mutex<usize>, std::sync::Condvar) =
    (std::sync::Mutex::new(0), std::sync::Condvar::new());
thread_local! {
    static OWNS_FIXTURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
// Fixture groups belong to one test thread, including their slot accounting.
struct FixtureSlot(std::marker::PhantomData<std::rc::Rc<()>>);
impl FixtureSlot {
    fn acquire() -> Self {
        OWNS_FIXTURE.with(|owned| {
            assert!(
                !owned.get(),
                "drop the completed fixture before acquiring another fixture group"
            )
        });
        let (mutex, ready) = &FIXTURE_SLOTS;
        let mut active = mutex.lock().unwrap();
        while *active >= 4 {
            active = ready.wait(active).unwrap();
        }
        *active += 1;
        OWNS_FIXTURE.with(|owned| owned.set(true));
        Self(std::marker::PhantomData)
    }
}
impl Drop for FixtureSlot {
    fn drop(&mut self) {
        OWNS_FIXTURE.with(|owned| owned.set(false));
        let (mutex, ready) = &FIXTURE_SLOTS;
        *mutex.lock().unwrap() -= 1;
        ready.notify_one();
    }
}
struct Fixture {
    root: tempfile::TempDir,
    _slot: FixtureSlot,
}
impl Fixture {
    fn new(state: Value) -> Self {
        let slot = FixtureSlot::acquire();
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("bin")).unwrap();
        let script = root.path().join("provider.py");
        fs::write(&script, provider_source()).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        for name in ["bb", "twg", "atlas", "klist", "kinit"] {
            symlink(&script, root.path().join("bin").join(name)).unwrap();
        }
        let f = Self { root, _slot: slot };
        // Prepare cold executable launches before testing provider deadlines.
        let startup = f.command(&["--help"]).output().unwrap();
        assert!(startup.status.success(), "{}", text(&startup));
        f.state(json!({}));
        let startup = Command::new(f.root.path().join("bin/bb"))
            .args(["auth", "status"])
            .env("AUTH_FIXTURE", f.root.path())
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert!(startup.status.success(), "{}", text(&startup));
        for name in [
            "calls.jsonl",
            "started-bb-auth-status",
            "finished-bb-auth-status",
        ] {
            fs::remove_file(f.root.path().join(name)).unwrap();
        }
        f.state(state);
        f
    }
    fn state(&self, state: Value) {
        for provider in ["bb", "twg", "atlas", "klist", "kinit"] {
            let _ = fs::remove_file(self.root.path().join(format!("{provider}-state.json")));
        }
        fs::write(self.root.path().join("state.json"), state.to_string()).unwrap();
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(BIN);
        c.args(args)
            .env("AUTH_FIXTURE", self.root.path())
            .env(common::PACE, common::pace().to_string())
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.path().join("bin").display()),
            )
            .env("TMPDIR", self.root.path())
            .env("HOME", self.root.path())
            .env("TERM", "dumb")
            .env("NO_COLOR", "1")
            .env("COLUMNS", "80")
            .env_remove("MICROS_URL")
            .env_remove("MICROS_PERIMETER")
            .env_remove("MICROS_TOKEN")
            .env_remove("MICROS_AUTH_HEADER")
            .env_remove("SLAUTH_ENV")
            .stdin(Stdio::null());
        c
    }
    fn calls(&self) -> Vec<Value> {
        fs::read_to_string(self.root.path().join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect()
    }
    fn run(&self, extra: &[&str], expected: i32) -> Value {
        let mut c = self.command(&["auth", "preflight", "--json"]);
        let out = c.args(extra).output().unwrap();
        assert_eq!(out.status.code(), Some(expected), "{}", text(&out));
        assert!(!text(&out).contains(SECRET), "{}", text(&out));
        assert!(!out.stdout.contains(&0x1b));
        serde_json::from_slice(&out.stdout).expect("one JSON result")
    }
    fn profile(&self, targets: Value) -> String {
        let path = self.root.path().join("auth.json");
        fs::write(
            &path,
            json!({"schema_version":1,"profiles":{"work":targets}}).to_string(),
        )
        .unwrap();
        path.to_str().unwrap().to_owned()
    }
}
fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}
fn wait_file(path: &std::path::Path) {
    let end = Instant::now() + common::time(10);
    while !path.exists() {
        assert!(Instant::now() < end, "fixture did not start: {path:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn alive(pid: i32) -> bool {
    // Zombies are inert; ps is a portable observation across Linux/macOS.
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    out.status.success()
        && !String::from_utf8_lossy(&out.stdout).trim().is_empty()
        && !String::from_utf8_lossy(&out.stdout).trim().starts_with('Z')
}
#[test]
fn default_warm_work_checks_all_nine_credentials_without_renewal() {
    let f = Fixture::new(json!({}));
    for _ in 0..2 {
        let r = f.run(&[], 0);
        assert_eq!(r["status"], "completed");
        let targets = r["targets"].as_array().unwrap();
        assert_eq!(targets.len(), 9);
        assert!(targets.iter().all(|target| target["status"] == "valid"));
        assert_eq!(r["targets"][1]["remaining_seconds"], Value::Null);
        assert!(r["targets"][1]["note"]
            .as_str()
            .unwrap()
            .contains("No unattended"));
        assert_eq!(r["targets"][2]["status"], "valid");
        assert_eq!(r["duration_guaranteed"], false);
    }
    let calls = f.calls();
    assert_eq!(calls.len(), 18);
    assert_eq!(calls.iter().filter(|c| c[1][0] == "doctor").count(), 2);
    assert!(calls.iter().all(|c| c[1][1] == "status"
        || c[1][0] == "workspace"
        || c[1][0] == "doctor"
        || c[1].as_array().unwrap().contains(&json!("--cached"))));
}
#[test]
fn all_missing_renewable_credentials_are_refreshed_once_and_normal_cache_is_rechecked() {
    let f = Fixture::new(json!({"bb_valid":false,"twg_valid":false,"atlas_valid":false}));
    let r = f.run(&[], 0);
    assert!(r["targets"]
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v["status"] == "refreshed"
            || (v["target"] == "twg-bitbucket" && v["status"] == "valid")));
    let calls = f.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c[0] == "bb" && c[1][1] == "login")
            .count(),
        1
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c[0] == "twg" && c[1][1] == "refresh")
            .count(),
        1
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c[0] == "atlas" && c[1].as_array().unwrap().contains(&json!("--force")))
            .count(),
        6
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c[0] == "atlas" && c[1].as_array().unwrap().contains(&json!("--cached")))
            .count(),
        13
    );
    let before = calls.len();
    f.run(&[], 0);
    assert_eq!(f.calls().len() - before, 9);
}
#[test]
fn default_exec_renews_only_short_lived_bitbucket_and_uses_one_api_proof() {
    let f = Fixture::new(json!({"bb_minutes": 1, "bb_silent": true}));
    let out = f
        .command(&[
            "auth",
            "exec",
            "--",
            "/bin/sh",
            "-c",
            "printf ready; exit 37",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(37), "{}", text(&out));
    assert_eq!(out.stdout, b"ready");
    let calls = f.calls();
    let bb: Vec<_> = calls.iter().filter(|c| c[0] == "bb").collect();
    assert_eq!(
        bb,
        [
            &json!(["bb", ["auth", "status"]]),
            &json!(["bb", ["auth", "token"]]),
            &json!(["bb", ["auth", "status"]]),
            &json!(["bb", ["workspace", "list", "--json"]]),
        ]
    );
    assert_eq!(calls.len(), 11);
    assert!(calls.iter().all(|c| c[1][1] != "login"
        && c[1][1] != "refresh"
        && !c[1].as_array().unwrap().contains(&json!("--force"))));
    assert!(!text(&out).contains(SECRET));
}

#[test]
fn twg_rechecks_oauth_after_refresh_and_reuses_that_doctor_for_manual_token() {
    let f = Fixture::new(json!({"twg_valid": false, "twg_bb_valid": false}));
    let r = f.run(
        &["--profile", "code", "--non-interactive", "--reuse-valid"],
        1,
    );
    assert_eq!(r["targets"][0]["status"], "valid");
    assert_eq!(r["targets"][1]["status"], "refreshed");
    assert_eq!(r["targets"][2]["provider_status"], "invalid-or-expired");
    let calls = f.calls();
    let twg: Vec<_> = calls.iter().filter(|c| c[0] == "twg").collect();
    assert_eq!(twg.len(), 3);
    assert_eq!(twg[0][1][0], "doctor");
    assert_eq!(twg[1][1][1], "refresh");
    assert_eq!(twg[2][1][0], "doctor");
}

#[test]
fn bitbucket_post_refresh_api_failure_does_not_open_browser_or_launch_child() {
    for (failure, reason) in [
        ("outage", "API proof failed"),
        ("forbidden", "API proof failed"),
        ("malformed", "documented JSON array"),
    ] {
        let f = Fixture::new(
            json!({"bb_minutes": 1, "bb_silent": true, "bb_api_after_silent": failure}),
        );
        let out = f
            .command(&[
                "auth",
                "exec",
                "--reuse-valid",
                "--profile",
                "bitbucket",
                "--",
                "/bin/echo",
                "child ran",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        assert!(out.stdout.is_empty());
        assert!(text(&out).contains(reason), "{}", text(&out));
        assert!(!text(&out).contains(SECRET));
        let calls = f.calls();
        assert_eq!(calls.len(), 4);
        assert!(calls.iter().all(|c| c[1][1] != "login"));
    }
}
#[test]
fn short_lived_active_account_is_preserved_during_login() {
    let f = Fixture::new(json!({"bb_minutes":1}));
    f.run(&["--profile", "code"], 0);
    let calls = f.calls();
    let login = calls
        .iter()
        .find(|c| c[0] == "bb" && c[1][1] == "login")
        .unwrap();
    assert_eq!(login[1], json!(["auth", "login", "--account", "office"]));
}
#[test]
fn check_only_never_makes_any_refresh_or_login_call() {
    let f = Fixture::new(json!({"bb_valid":false,"twg_valid":false,"atlas_valid":false}));
    let r = f.run(&["--check"], 1);
    assert_eq!(r["status"], "blocked");
    assert_eq!(f.calls().len(), 8);
}
#[test]
fn noninteractive_blocks_mfa_instead_of_launching_a_browser() {
    let f = Fixture::new(json!({"atlas_valid":false}));
    f.run(&["--profile", "logs", "--non-interactive"], 1);
    assert_eq!(f.calls().len(), 1);
}
#[test]
fn refresh_success_without_cached_auth_is_not_readiness_and_does_not_loop() {
    let f = Fixture::new(json!({"atlas_valid":false,"refresh_stale":true}));
    let r = f.run(&["--profile", "logs"], 1);
    assert!(r["targets"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("after one refresh"));
    assert_eq!(f.calls().len(), 3);
}
#[test]
fn provider_ttl_cannot_silently_claim_several_hours() {
    let f = Fixture::new(json!({"ttl":3600}));
    let r = f.run(&["--profile", "logs", "--min-valid-for", "7200"], 1);
    assert_eq!(r["targets"][0]["status"], "blocked");
    assert!(r["targets"][0]["remaining_seconds"].as_u64().unwrap() <= 3600);
    assert_eq!(f.calls().len(), 3);
}
#[test]
fn malformed_permission_and_outage_errors_do_not_trigger_auth_refresh() {
    for mode in ["malformed", "permission", "outage"] {
        let f = Fixture::new(json!({"mode":mode}));
        let r = f.run(&[], 1);
        assert_eq!(f.calls().len(), 8);
        assert!(r["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["status"] == "failed"));
    }
}
#[test]
fn jwt_audience_expiry_and_not_before_are_verified() {
    for state in [json!({"aud":"another-service"}), json!({"nbf":u64::MAX})] {
        let f = Fixture::new(state);
        f.run(&["--profile", "logs"], 1);
        assert_eq!(f.calls().len(), 1);
    }
    let f = Fixture::new(json!({"ttl":-60}));
    f.run(&["--profile", "logs"], 0);
    assert_eq!(f.calls().len(), 3);
}
#[test]
fn configuration_is_validated_before_any_provider_calls() {
    for targets in [
        json!([]),
        json!([{"provider":"arbitrary","command":"echo secret"}]),
        json!([{"provider":"twg","secret":SECRET}]),
        json!([{"provider":"twg"},{"provider":"twg"}]),
        json!([{"provider":"slauth","audience":"--evil"}]),
        json!([{"provider":"slauth","audience":"valid","environment":"production"}]),
    ] {
        let f = Fixture::new(json!({}));
        let path = f.profile(targets);
        f.run(&["--config", &path], 1);
        assert!(f.calls().is_empty());
    }
}
#[test]
fn custom_descriptor_preserves_exact_environment_groups_and_mfa() {
    let f = Fixture::new(json!({"aud":"test-service"}));
    let path=f.profile(json!([{"provider":"slauth","audience":"test-service","environment":"staging","groups":["team-z","team-a"],"mfa":false}]));
    f.run(&["--config", &path], 0);
    assert_eq!(
        f.calls()[0][1],
        json!([
            "slauth",
            "token",
            "--aud",
            "test-service",
            "--env",
            "staging",
            "--output",
            "jwt",
            "--groups",
            "team-a,team-z",
            "--cached"
        ])
    );
}
#[test]
fn byte_safe_exec_preserves_argv_environment_stdin_and_exit_status() {
    let f = Fixture::new(json!({}));
    let out = f
        .command(&[
            "auth",
            "exec",
            "--profile",
            "code",
            "--",
            "/bin/sh",
            "-c",
            "printf '%s' \"$1\"; test \"$AUTH_FIXTURE\"; exit 37",
            "runner",
            "spaces; $(do-not-run) --json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(37));
    assert_eq!(out.stdout, b"spaces; $(do-not-run) --json");
    assert!(String::from_utf8_lossy(&out.stderr).contains("Authentication preflight"));
    assert!(!text(&out).contains(SECRET));
    use std::io::Write;
    let mut c = f.command(&["auth", "exec", "--profile", "code", "--", "/bin/cat"]);
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"input preserved\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.stdout, b"input preserved\n");
}
#[test]
fn blocked_auth_and_invalid_usage_never_execute_the_child() {
    let f = Fixture::new(json!({"bb_valid":false}));
    let marker = f.root.path().join("child");
    let out = f
        .command(&[
            "auth",
            "exec",
            "--profile",
            "code",
            "--check",
            "--",
            "/usr/bin/touch",
            marker.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(!marker.exists());
    for args in [
        vec!["auth", "exec"],
        vec!["auth", "preflight", "--timeout", "0"],
        vec!["auth", "preflight", "--check", "--force"],
        vec!["auth", "preflight", "--reuse-valid", "--force"],
        vec![
            "auth",
            "exec",
            "--json",
            "--",
            "/usr/bin/touch",
            marker.to_str().unwrap(),
        ],
    ] {
        let out = f.command(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(!marker.exists());
    }
}
#[test]
fn oversized_provider_output_is_bounded_and_secret_free() {
    let f = Fixture::new(json!({"mode":"flood"}));
    let r = f.run(&["--profile", "logs"], 1);
    assert!(r["targets"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("safety limit"));
    assert_eq!(f.calls().len(), 1);
}
#[test]
fn deadline_and_cancellation_clean_provider_descendants_and_release_lock() {
    // A closed terminal or Ctrl-\ must clean up exactly like Ctrl-C.
    for signal in [
        None,
        Some(libc::SIGINT),
        Some(libc::SIGHUP),
        Some(libc::SIGQUIT),
    ] {
        let f = Fixture::new(json!({"mode":"hang"}));
        let mut child = f
            .command(&[
                "auth",
                "preflight",
                "--profile",
                "logs",
                "--json",
                "--timeout",
                &common::secs(10).to_string(),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let started = f.root.path().join("started");
        let startup_deadline = Instant::now() + common::time(10);
        while !started.exists() {
            let stopped = child.try_wait().unwrap().is_some();
            if stopped || Instant::now() >= startup_deadline {
                if !stopped {
                    unsafe {
                        libc::kill(child.id() as i32, libc::SIGTERM);
                    }
                }
                let output = child.wait_with_output().unwrap();
                panic!("Provider fixture did not start: {}", text(&output));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(signal) = signal {
            unsafe {
                libc::kill(child.id() as i32, signal);
            }
        }
        let began = Instant::now();
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            assert!(began.elapsed() < common::time(12));
            std::thread::sleep(Duration::from_millis(10));
        }
        let out = child.wait_with_output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(if signal.is_some() { 130 } else { 1 }),
            "{}",
            text(&out)
        );
        let pid = fs::read_to_string(f.root.path().join("descendant"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(!alive(pid));
        f.state(json!({}));
        f.run(&["--profile", "logs"], 0);
    }
}
#[test]
fn successful_leader_exit_still_cleans_descendants() {
    let f = Fixture::new(json!({"mode":"leader_exit"}));
    f.run(&["--profile", "logs"], 0);
    let pid = fs::read_to_string(f.root.path().join("descendant"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(!alive(pid));
}
#[test]
fn coordination_serializes_refreshes_and_rechecks_after_waiting() {
    let f = Fixture::new(json!({"atlas_valid":false,"prompt":true}));
    let first = f
        .command(&[
            "auth",
            "preflight",
            "--reuse-valid",
            "--profile",
            "logs",
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_file(&f.root.path().join("started"));
    let mut second = f
        .command(&[
            "auth",
            "preflight",
            "--reuse-valid",
            "--profile",
            "logs",
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(second.try_wait().unwrap().is_none());
    assert_eq!(f.calls().len(), 2);
    fs::write(f.root.path().join("release"), "").unwrap();
    assert!(first.wait_with_output().unwrap().status.success());
    assert!(second.wait_with_output().unwrap().status.success());
    assert_eq!(
        f.calls()
            .iter()
            .filter(|c| c[1].as_array().unwrap().contains(&json!("--force")))
            .count(),
        1
    );
}
#[test]
fn activation_prompt_is_visible_before_provider_completes_and_no_secret_leaks() {
    use std::io::{BufRead, BufReader};
    let f = Fixture::new(json!({"atlas_valid":false,"prompt":true}));
    let mut child = f
        .command(&["auth", "preflight", "--profile", "logs", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut all = String::new();
        for line in BufReader::new(stderr).lines() {
            let line = line.unwrap();
            if line.contains("ABCD1234") {
                tx.send(()).unwrap();
            }
            all.push_str(&line);
        }
        all
    });
    // Measure forwarding after the provider emits its prompt, not cold CLI startup.
    wait_file(&f.root.path().join("started"));
    let visible = rx.recv_timeout(common::time(3));
    fs::write(f.root.path().join("release"), "").unwrap();
    let out = child.wait_with_output().unwrap();
    let stderr = reader.join().unwrap();
    assert!(visible.is_ok(), "prompt was not live");
    assert!(out.status.success());
    assert!(!stderr.contains(SECRET));
    assert!(!String::from_utf8_lossy(&out.stdout).contains(SECRET));
}
#[test]
fn unsafe_symlink_fifo_or_public_coordination_file_is_refused_without_mutation() {
    let f = Fixture::new(json!({}));
    let lock = f.root.path().join(".local/state/workctl/auth.lock");
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    fs::set_permissions(lock.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    let victim = f.root.path().join("victim");
    fs::write(&victim, "preserve").unwrap();
    symlink(&victim, &lock).unwrap();
    f.run(&[], 1);
    assert_eq!(fs::read_to_string(&victim).unwrap(), "preserve");
    assert!(f.calls().is_empty());
    fs::remove_file(&lock).unwrap();
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(lock.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    f.run(&[], 1);
    assert!(f.calls().is_empty());
    fs::remove_file(&lock).unwrap();
    fs::write(&lock, "").unwrap();
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
    f.run(&[], 1);
    assert!(f.calls().is_empty());
}
#[test]
fn missing_provider_is_a_structured_failure_and_other_targets_continue() {
    let f = Fixture::new(json!({}));
    fs::remove_file(f.root.path().join("bin/bb")).unwrap();
    let r = f.run(&[], 1);
    assert_eq!(r["targets"][0]["status"], "failed");
    assert_eq!(r["targets"][1]["status"], "valid");
    assert_eq!(r["targets"][2]["status"], "valid");
}

#[test]
fn credentials_are_rechecked_for_age_at_command_handoff() {
    let f = Fixture::new(json!({"bb_seconds":8,"hold_keys":["twg-doctor"]}));
    let child = f.start(&["--profile", "code", "--check", "--min-valid-for", "0"]);
    f.started("twg-doctor");
    f.finished("bb-workspace-list");
    // Let an already verified credential expire while another provider waits.
    std::thread::sleep(common::time(9));
    f.release("twg-doctor");
    let r = child.finish(1);
    assert_eq!(r["targets"][0]["status"], "blocked", "{r}");
    assert_eq!(r["targets"][0]["remaining_seconds"], 0);
    assert!(r["targets"][0]["reason"].as_str().unwrap().contains("aged"));
}

#[test]
fn bitbucket_expiry_during_api_verification_blocks_preflight_and_exec() {
    for exec in [false, true] {
        let f = Fixture::new(json!({"bb_seconds":8,"bb_api_delay":9}));
        let profile = f.profile(json!([{"provider":"bitbucket"}]));
        let marker = f.root.path().join("child-started");
        let mut command = f.command(&["auth", if exec { "exec" } else { "preflight" }]);
        command.args(["--check", "--config", &profile, "--min-valid-for", "0"]);
        if exec {
            command.args(["--", "/usr/bin/touch"]).arg(&marker);
        } else {
            command.arg("--json");
        }
        let out = command.output().unwrap();
        assert!(
            !marker.exists(),
            "expired credentials must not launch the child"
        );
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        assert_eq!(f.calls().len(), 2, "check-only must not renew or retry");
        assert_eq!(f.calls()[1][1], json!(["workspace", "list", "--json"]));
        if !exec {
            let result: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(result["status"], "blocked");
            assert_eq!(result["targets"][0]["status"], "blocked");
        }
    }
}
#[test]
fn special_or_oversized_profile_files_fail_promptly_without_provider_calls() {
    let f = Fixture::new(json!({}));
    let path = f.root.path().join("profile");
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let start = Instant::now();
    f.run(&["--config", path.to_str().unwrap()], 1);
    assert!(start.elapsed() < common::time(2));
    assert!(f.calls().is_empty());
    fs::remove_file(&path).unwrap();
    fs::write(&path, vec![b'x'; 65537]).unwrap();
    f.run(&["--config", path.to_str().unwrap()], 1);
    assert!(f.calls().is_empty());
}

#[test]
fn exec_preserves_non_utf8_arguments_and_signal_status() {
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::process::ExitStatusExt;
    let f = Fixture::new(json!({}));
    let out = f
        .command(&[
            "auth",
            "exec",
            "--profile",
            "code",
            "--",
            "/usr/bin/printf",
            "%s",
        ])
        .arg(std::ffi::OsString::from_vec(b"arg-\xff".to_vec()))
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"arg-\xff");
    let out = f
        .command(&[
            "auth",
            "exec",
            "--profile",
            "code",
            "--",
            "/bin/sh",
            "-c",
            "kill -TERM $$",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.signal(), Some(libc::SIGTERM));
}
#[test]
fn coordination_wait_has_a_deadline_and_does_not_invoke_providers() {
    let f = Fixture::new(json!({"mode":"hang"}));
    let mut first = f
        .command(&[
            "auth",
            "preflight",
            "--profile",
            "logs",
            "--timeout",
            &common::secs(10).to_string(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_file(&f.root.path().join("started"));
    let r = f.run(
        &[
            "--profile",
            "logs",
            "--timeout",
            &common::secs(1).to_string(),
        ],
        1,
    );
    assert!(r["error"]
        .as_str()
        .unwrap()
        .contains("coordination deadline"));
    assert_eq!(f.calls().len(), 1);
    unsafe {
        libc::kill(first.id() as i32, libc::SIGTERM);
    }
    let status = first.wait().unwrap();
    assert_eq!(status.code(), Some(130));
    let pid = fs::read_to_string(f.root.path().join("descendant"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(!alive(pid));
}

#[test]
fn inconclusive_refresh_checks_the_cache_once_without_reissuing() {
    let f = Fixture::new(json!({"atlas_valid":false,"refresh_hang":true}));
    let r = f.run(
        &[
            "--profile",
            "logs",
            "--login-timeout",
            &common::secs(3).to_string(),
        ],
        0,
    );
    assert_eq!(r["targets"][0]["status"], "refreshed");
    assert_eq!(f.calls().len(), 3);
    assert_eq!(
        f.calls()
            .iter()
            .filter(|c| c[1].as_array().unwrap().contains(&json!("--force")))
            .count(),
        1
    );
}

#[test]
fn closed_exec_report_prevents_launch_and_closed_auth_prompt_does_not_panic() {
    let f = Fixture::new(json!({}));
    let marker = f.root.path().join("child");
    let mut child = f
        .command(&[
            "auth",
            "exec",
            "--profile",
            "code",
            "--",
            "/usr/bin/touch",
            marker.to_str().unwrap(),
        ])
        .stderr(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    drop(child.stderr.take());
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert!(!marker.exists());
    f.state(json!({"atlas_valid":false}));
    let mut child = f
        .command(&["auth", "preflight", "--profile", "logs", "--json"])
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stderr.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["targets"][0]["status"], "failed");
    assert!(!text(&out).contains(SECRET));
}

#[test]
fn revoked_bitbucket_credentials_require_refresh_despite_unexpired_cache() {
    let f = Fixture::new(json!({"bb_revoked":true}));
    let r = f.run(&["--profile", "code"], 0);
    assert_eq!(r["targets"][0]["status"], "refreshed");
    assert_eq!(
        f.calls()
            .iter()
            .filter(|c| c[0] == "bb" && c[1][1] == "login")
            .count(),
        1
    );
    assert!(f
        .calls()
        .iter()
        .any(|c| c[0] == "bb" && c[1] == json!(["auth", "login", "--account", "office"])));
    f.state(json!({"bb_revoked":true}));
    f.run(&["--profile", "code", "--check"], 1);
}
#[test]
fn bitbucket_api_outage_and_inactive_named_account_do_not_launch_login() {
    let f = Fixture::new(json!({"bb_api_outage":true}));
    f.run(&["--profile", "code"], 1);
    assert!(!f
        .calls()
        .iter()
        .any(|c| c[1][1] == "login" || c[1][1] == "token"));
    drop(f);
    let f = Fixture::new(json!({"bb_inactive":true,"bb_other_active":true}));
    let path = f.profile(json!([{"provider":"bitbucket","account":"office"}]));
    f.run(&["--config", &path], 1);
    assert_eq!(f.calls().len(), 1);
}

#[test]
fn valid_login_cannot_repair_a_group_policy_denial() {
    let f = Fixture::new(json!({"atlas_valid":false,"refresh_denied":true}));
    let r = f.run(&["--profile", "logs"], 1);
    assert_eq!(r["targets"][0]["status"], "failed");
    assert!(r["targets"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("service or group policy"));
    assert_eq!(
        f.calls()
            .iter()
            .filter(|c| c[1].as_array().unwrap().contains(&json!("--force")))
            .count(),
        1
    );
    assert_eq!(f.calls().len(), 3);
}

#[test]
fn failed_issuance_exit_still_checks_the_independent_cache_once() {
    let f = Fixture::new(json!({"atlas_valid":false,"refresh_cache_then_fail":true}));
    let r = f.run(&["--profile", "logs"], 0);
    assert_eq!(r["targets"][0]["status"], "refreshed");
    assert_eq!(f.calls().len(), 3);
}
#[test]
fn issuance_outage_is_not_mislabeled_as_missing_human_mfa() {
    let f = Fixture::new(json!({"atlas_valid":false,"refresh_outage":true}));
    let r = f.run(&["--profile", "logs"], 1);
    assert_eq!(r["targets"][0]["status"], "failed");
    assert!(r["targets"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("issuance failed"));
    assert_eq!(f.calls().len(), 3);
}

#[test]
fn forced_preflight_renews_every_renewable_provider_once_on_every_invocation() {
    let f = Fixture::new(json!({}));
    for _ in 0..2 {
        let out = f
            .command(&["auth", "preflight", "--force", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{}", text(&out));
        assert!(!text(&out).contains(SECRET));
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(result["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["target"] == "micros" && t["status"] == "refreshed"));
        assert!(result["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["status"] == "refreshed"
                || (v["target"] == "twg-bitbucket" && v["status"] == "valid")));
    }
    assert_eq!(
        f.calls()
            .iter()
            .filter(|c| c[1] == json!(["micros", "login"]))
            .count(),
        2
    );
    for provider in ["bb", "twg", "atlas"] {
        let calls = f.calls();
        let renewals: Vec<_> = calls
            .iter()
            .filter(|c| {
                c[0] == provider
                    && (c[1][1] == "login"
                        || c[1][1] == "refresh"
                        || c[1].as_array().unwrap().contains(&json!("--force")))
            })
            .collect();
        assert_eq!(
            renewals.len(),
            if provider == "atlas" { 14 } else { 2 },
            "{provider} must renew exactly once per invocation"
        );
    }
    assert!(f
        .calls()
        .iter()
        .filter(|c| c[0] == "bb" && c[1][1] == "login")
        .all(|c| c[1] == json!(["auth", "login", "--account", "office"])));
}
#[test]
fn forced_preflight_does_not_hide_failed_renewal_behind_valid_cache() {
    let f = Fixture::new(json!({"refresh_fails":true}));
    let out = f
        .command(&["auth", "preflight", "--force", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(!text(&out).contains(SECRET));
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(result["targets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["target"] != "twg-bitbucket")
        .all(|v| v["status"] != "refreshed" && v["status"] != "valid"));
    assert_eq!(
        f.calls()
            .iter()
            .filter(|c| c[0] == "atlas" && c[1].as_array().unwrap().contains(&json!("--force")))
            .count(),
        6
    );
}
#[test]
fn forced_noninteractive_does_not_claim_existing_credentials_were_renewed() {
    let f = Fixture::new(json!({}));
    let out = f
        .command(&[
            "auth",
            "preflight",
            "--force",
            "--non-interactive",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["targets"][0]["status"], "failed");
    assert_eq!(result["targets"][1]["status"], "refreshed");
    assert_eq!(result["targets"][2]["status"], "blocked");
    assert!(!f.calls().iter().any(|c| c[1][1] == "login"
        || c[1].as_array().unwrap().contains(&json!("--force")) && c[0] == "atlas"));
}

#[test]
fn forced_twg_requires_confirmed_renewal_not_a_skipped_refresh() {
    for status in ["not_due", "skipped", "fresh", "unknown"] {
        let f = Fixture::new(json!({"twg_refresh_status":status}));
        let out = f
            .command(&[
                "auth",
                "preflight",
                "--force",
                "--profile",
                "code",
                "--json",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{status}");
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["targets"][1]["status"], "blocked", "{status}");
        assert_eq!(
            f.calls()
                .iter()
                .filter(|c| c[0] == "twg" && c[1][1] == "refresh")
                .count(),
            1
        );
    }
}

#[test]
fn human_report_identifies_mode_account_readiness_and_unknown_expiry() {
    let f = Fixture::new(json!({}));
    let out = f
        .command(&["auth", "preflight", "--profile", "code", "--check"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("profile code · check only"), "{stderr}");
    assert!(stderr.contains("[1/3] Checking Bitbucket"), "{stderr}");
    assert!(stderr.contains("[2/3] Checking TWG"), "{stderr}");
    for expected in [
        "Authentication preflight: ready",
        "Bitbucket  valid",
        "Account: office",
        "expiry unknown",
        "3/3 credentials ready",
        "Elapsed ",
    ] {
        assert!(stdout.contains(expected), "missing {expected}: {stdout}");
    }
    let lifetime =
        regex::Regex::new(r"(?m)^  Bitbucket +valid +[0-9]+[hms](?: [0-9]+[hms])* remaining$")
            .unwrap();
    assert!(
        lifetime.is_match(&stdout),
        "missing readable lifetime: {stdout}"
    );
    assert!(stdout.contains("TWG OAuth API access verified"));
    assert!(stdout.contains("TWG Bitbucket API access verified"));
    assert!(stdout.contains("never automatically rotated"));
    assert!(!stdout.contains("bitbucket:active"));
    assert!(!text(&out).contains(SECRET));
    assert!(!text(&out).contains('\u{1b}'));
}

#[test]
fn human_blocked_report_labels_recovery_and_does_not_imply_unknown_expiry() {
    let f = Fixture::new(json!({"atlas_valid":false}));
    let out = f
        .command(&["auth", "preflight", "--profile", "logs", "--check"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    for expected in [
        "Authentication preflight: blocked",
        "access not ready",
        "Reason: ",
        "Action: ",
        "0/1 credentials ready",
        "SLAuth",
        "Scope: prod · splunk.paas-inf.net · groups: atlassian-all · MFA",
    ] {
        assert!(stdout.contains(expected), "missing {expected}: {stdout}");
    }
    assert!(!stdout.contains("expiry unknown"));
    assert!(!text(&out).contains(SECRET));
}

#[test]
fn json_check_has_no_human_progress_and_invalid_profile_has_clear_error() {
    let f = Fixture::new(json!({}));
    let out = f
        .command(&[
            "auth",
            "preflight",
            "--profile",
            "code",
            "--check",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(out.stderr.is_empty(), "{}", text(&out));
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["status"], "completed");
    let out = f
        .command(&["auth", "preflight", "--profile", "unknown"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Authentication preflight: failed"));
    assert!(stdout.contains("Error: Unknown built-in auth profile"));
}

#[test]
fn work_covers_recent_service_dependencies_with_exact_descriptors() {
    let f = Fixture::new(json!({}));
    let r = f.run(&["--check"], 0);
    let labels: Vec<_> = r["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["target"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        vec![
            "bitbucket:active",
            "twg",
            "slauth:prod:splunk.paas-inf.net:atlassian-all:mfa=true",
            "slauth:prod:risk-mitigation-service::mfa=true",
            "slauth:prod:pollinator::mfa=true",
            "slauth:prod:mlp-config::mfa=false",
            "slauth:prod:phobos::mfa=false",
            "twg-bitbucket",
            "micros",
        ]
    );
    let note = r["targets"][1]["note"].as_str().unwrap();
    assert!(note.contains("TWG Bitbucket") && note.contains("separately"));
    let calls = f.calls();
    let atlas: Vec<_> = calls.iter().filter(|c| c[0] == "atlas").collect();
    assert_eq!(atlas.len(), 6);
    for call in atlas {
        let args = call[1].as_array().unwrap();
        let audience = args[3].as_str().unwrap();
        assert_eq!(args[5], "prod");
        assert_eq!(
            args.contains(&json!("--mfa")),
            [
                "splunk.paas-inf.net",
                "risk-mitigation-service",
                "pollinator",
                "micros-server"
            ]
            .contains(&audience)
        );
        assert_eq!(
            args.contains(&json!("--groups")),
            audience == "splunk.paas-inf.net"
        );
        assert_eq!(args.last().unwrap(), "--cached");
    }
}

#[test]
fn narrow_service_profiles_only_touch_the_selected_audience() {
    for (profile, audience) in [
        ("risk", "risk-mitigation-service"),
        ("checks", "pollinator"),
        ("config", "mlp-config"),
        ("metrics", "phobos"),
        ("switcheroo", "flag-measurement-backend"),
    ] {
        let f = Fixture::new(json!({"atlas_valid":false}));
        let r = f.run(&["--profile", profile], 0);
        assert_eq!(r["targets"].as_array().unwrap().len(), 1);
        assert_eq!(r["targets"][0]["status"], "refreshed");
        assert_eq!(f.calls().len(), 3);
        for call in f.calls() {
            assert_eq!(call[0], "atlas");
            assert_eq!(call[1][3], audience);
        }
        let before = f.calls().len();
        f.run(&["--profile", profile, "--check", "--non-interactive"], 0);
        assert_eq!(f.calls().len() - before, 1);
    }
    let f = Fixture::new(json!({}));
    let r = f.run(&["--profile", "services", "--check"], 0);
    assert_eq!(r["targets"].as_array().unwrap().len(), 4);
    assert!(f.calls().iter().all(|c| c[0] == "atlas"));
}

#[test]
fn one_missing_service_blocks_work_and_exec_but_other_audiences_continue() {
    let f = Fixture::new(json!({"atlas_valid_by_audience":{"risk-mitigation-service":false}}));
    let r = f.run(&["--check"], 1);
    assert_eq!(r["targets"][3]["status"], "blocked");
    assert!(r["targets"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 3)
        .all(|(_, t)| t["status"] == "valid"));
    let marker = f.root.path().join("child-must-not-run");
    let out = f
        .command(&[
            "auth",
            "exec",
            "--check",
            "--",
            "/usr/bin/touch",
            marker.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(!marker.exists());
    assert!(!text(&out).contains(SECRET));
    let before = f.calls().len();
    let r = f.run(&[], 0);
    assert_eq!(r["targets"][3]["status"], "refreshed");
    let calls = f.calls();
    let renewals: Vec<_> = calls[before..]
        .iter()
        .filter(|c| c[1].as_array().unwrap().contains(&json!("--force")))
        .collect();
    assert_eq!(renewals.len(), 1);
    assert_eq!(renewals[0][1][3], "risk-mitigation-service");
}

#[test]
fn service_cache_cannot_substitute_a_different_audience_or_start_noninteractive_mfa() {
    for profile in ["risk", "checks", "config", "metrics"] {
        let f = Fixture::new(json!({"aud":"splunk.paas-inf.net"}));
        let r = f.run(&["--profile", profile], 1);
        assert_eq!(r["targets"][0]["status"], "failed");
        assert_eq!(f.calls().len(), 1);
        drop(f);
        let f = Fixture::new(json!({"atlas_valid":false}));
        let r = f.run(&["--profile", profile, "--non-interactive"], 1);
        assert_eq!(r["targets"][0]["status"], "blocked");
        assert_eq!(f.calls().len(), 1);
    }
}

#[test]
fn service_progress_identifies_the_audience_before_any_browser_prompt() {
    let f = Fixture::new(json!({}));
    let out = f
        .command(&["auth", "preflight", "--profile", "checks", "--force"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    let target = stderr
        .find("Renewing SLAuth (prod · pollinator · MFA)")
        .unwrap();
    let prompt = stderr.find("Requesting SLAuth token").unwrap();
    assert!(target < prompt);
    assert!(!text(&out).contains(SECRET));
}

// Barrier-driven concurrency contracts: no elapsed-time speedup assertions.
struct RunningAuth(std::process::Child);
impl RunningAuth {
    fn finish(mut self, expected: i32) -> Value {
        let deadline = Instant::now() + common::time(15);
        while self.0.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "auth workers did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut stdout = String::new();
        let mut stderr = String::new();
        use std::io::Read;
        self.0
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut stdout)
            .unwrap();
        if let Some(mut pipe) = self.0.stderr.take() {
            pipe.read_to_string(&mut stderr).unwrap();
        }
        assert_eq!(
            self.0.wait().unwrap().code(),
            Some(expected),
            "{stderr}\n{stdout}"
        );
        assert!(!stdout.contains(SECRET) && !stderr.contains(SECRET));
        serde_json::from_str(&stdout).unwrap()
    }
}
impl Drop for RunningAuth {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            unsafe {
                libc::kill(self.0.id() as i32, libc::SIGTERM);
            }
            let _ = self.0.wait();
        }
    }
}
impl Fixture {
    fn start(&self, extra: &[&str]) -> RunningAuth {
        RunningAuth(
            self.command(&[
                "auth",
                "preflight",
                "--json",
                "--timeout",
                &common::secs(30).to_string(),
            ])
            .args(extra)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
        )
    }
    fn started(&self, key: &str) {
        wait_file(&self.root.path().join(format!("started-{key}")));
    }
    fn finished(&self, key: &str) {
        wait_file(&self.root.path().join(format!("finished-{key}")));
    }
    fn release(&self, key: &str) {
        fs::write(self.root.path().join(format!("release-{key}")), "").unwrap();
    }
    fn has_started(&self, key: &str) -> bool {
        self.root.path().join(format!("started-{key}")).exists()
    }
}

#[test]
fn provider_checks_overlap_and_completion_order_does_not_change_report_order() {
    let f = Fixture::new(json!({"assert_serial":true,
        "hold_keys":["bb-auth-status", "twg-doctor", "atlas-cache-splunk.paas-inf.net"]}));
    let child = f.start(&["--check"]);
    // Current sequential implementation cannot reach all three barriers.
    for key in [
        "bb-auth-status",
        "twg-doctor",
        "atlas-cache-splunk.paas-inf.net",
    ] {
        f.started(key);
    }
    f.release("twg-doctor");
    f.finished("twg-doctor");
    f.release("atlas-cache-splunk.paas-inf.net");
    f.finished("atlas-cache-phobos");
    assert!(!f.has_started("bb-workspace-list"));
    f.release("bb-auth-status");
    let result = child.finish(0);
    let labels: Vec<_> = result["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["target"].as_str().unwrap())
        .collect();
    assert_eq!(labels.len(), 9);
    assert_eq!(&labels[..2], &["bitbucket:active", "twg"]);
    assert!(labels[2].contains("splunk.paas-inf.net"));
    assert!(labels[6].contains("phobos"));
    assert!(!f.root.path().join("provider-overlap").exists());
}

#[test]
fn custom_targets_share_one_worker_per_provider() {
    let f = Fixture::new(
        json!({"assert_serial":true,"hold_keys":["bb-auth-status", "atlas-cache-first"]}),
    );
    let config = f.profile(json!([
        {"provider":"slauth","audience":"first"},
        {"provider":"bitbucket","account":"office"},
        {"provider":"slauth","audience":"second"},
        {"provider":"bitbucket","account":"other"}
    ]));
    let child = f.start(&["--check", "--config", &config]);
    f.started("bb-auth-status");
    f.started("atlas-cache-first");
    assert!(!f.has_started("atlas-cache-second"));
    assert_eq!(f.calls().iter().filter(|v| v[0] == "bb").count(), 1);
    f.release("bb-auth-status");
    f.release("atlas-cache-first");
    let result = child.finish(0);
    assert_eq!(result["targets"][3]["target"], "bitbucket:other");
    assert!(!f.root.path().join("provider-overlap").exists());
}

#[test]
fn interactive_commands_are_exclusive_while_background_work_continues() {
    let f = Fixture::new(json!({"assert_interaction":true,"assert_serial":true,
        "hold_keys":["bb-auth-login", "atlas-force-service", "twg-doctor"]}));
    let config = f.profile(json!([
        {"provider":"bitbucket"}, {"provider":"twg"}, {"provider":"slauth","audience":"service"}
    ]));
    let child = f.start(&["--force", "--config", &config]);
    f.started("twg-doctor");
    let end = Instant::now() + common::time(5);
    while !f.has_started("bb-auth-login") && !f.has_started("atlas-force-service") {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    let (first, second) = if f.has_started("bb-auth-login") {
        ("bb-auth-login", "atlas-force-service")
    } else {
        ("atlas-force-service", "bb-auth-login")
    };
    f.finished("bb-auth-status");
    f.finished("atlas-cache-service");
    f.release("twg-doctor");
    f.finished("twg-auth-refresh");
    assert!(!f.root.path().join("interaction-overlap").exists());
    assert!(!f.has_started(second));
    f.release(first);
    f.started(second);
    f.release(second);
    let result = child.finish(0);
    assert!(result["targets"]
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v["status"] == "refreshed"
            || (v["target"] == "twg-bitbucket" && v["status"] == "valid")));
    assert!(!f.root.path().join("interaction-overlap").exists());
}

#[test]
fn queued_login_receives_its_full_command_deadline() {
    let f = Fixture::new(json!({"assert_interaction":true,
        "hold_keys":["bb-auth-status", "atlas-force-service", "bb-auth-login"]}));
    let config = f.profile(json!([
        {"provider":"slauth","audience":"service"}, {"provider":"bitbucket"}
    ]));
    let child = f.start(&[
        "--force",
        "--config",
        &config,
        "--timeout",
        &common::secs(2).to_string(),
        "--login-timeout",
        &common::secs(5).to_string(),
    ]);
    f.started("bb-auth-status");
    f.started("atlas-force-service");
    f.release("bb-auth-status");
    f.finished("bb-workspace-list");
    std::thread::sleep(common::time(3));
    f.release("atlas-force-service");
    f.started("bb-auth-login");
    std::thread::sleep(common::time(3));
    f.release("bb-auth-login");
    let result = child.finish(0);
    assert_eq!(result["status"], "completed");
    assert_eq!(result["targets"].as_array().unwrap().len(), 2);
    for target in result["targets"].as_array().unwrap() {
        assert_eq!(target["status"], "refreshed", "{result}");
    }
    assert!(!f.root.path().join("interaction-overlap").exists());
}

#[test]
fn provider_timeout_preserves_results_and_continues_other_provider_queues() {
    let f = Fixture::new(json!({"hang_keys":["twg-doctor"],
        "hold_keys":["atlas-cache-first", "atlas-cache-second"]}));
    let config = f.profile(json!([
        {"provider":"twg"},
        {"provider":"slauth","audience":"first"},
        {"provider":"slauth","audience":"second"},
        {"provider":"slauth","audience":"third"},
        {"provider":"bitbucket"}
    ]));
    let child = f.start(&[
        "--check",
        "--config",
        &config,
        "--timeout",
        &common::secs(5).to_string(),
    ]);
    f.started("twg-doctor");
    f.started("atlas-cache-first");
    std::thread::sleep(common::time(2));
    f.release("atlas-cache-first");
    f.started("atlas-cache-second");
    let descendant: i32 = fs::read_to_string(f.root.path().join("descendant-twg-doctor"))
        .unwrap()
        .parse()
        .unwrap();
    let deadline = Instant::now() + common::time(8);
    while alive(descendant) {
        assert!(
            Instant::now() < deadline,
            "timed-out provider descendant is still active"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    f.release("atlas-cache-second");
    let result = child.finish(1);
    assert_eq!(result["status"], "blocked", "{result}");
    let targets = result["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 5);
    assert_eq!(targets[0]["target"], "twg");
    assert_eq!(targets[0]["status"], "failed");
    assert!(targets[0]["reason"].as_str().unwrap().contains("deadline"));
    for (target, label) in targets[1..].iter().zip([
        "slauth:prod:first::mfa=false",
        "slauth:prod:second::mfa=false",
        "slauth:prod:third::mfa=false",
        "bitbucket:active",
    ]) {
        assert_eq!(target["target"], label);
        assert_eq!(target["status"], "valid", "{result}");
    }
    assert!(f.has_started("atlas-cache-third"));
}

#[test]
fn cancellation_cleans_multiple_workers_and_does_not_launch_queued_interaction() {
    let f = Fixture::new(json!({"assert_interaction":true,
        "hold_keys":["bb-auth-login", "atlas-force-service"],
        "hang_keys":["twg-doctor", "bb-auth-login", "atlas-force-service"]}));
    let config = f.profile(json!([
        {"provider":"bitbucket"}, {"provider":"twg"}, {"provider":"slauth","audience":"service"}
    ]));
    let child = f.start(&["--force", "--config", &config]);
    f.started("twg-doctor");
    f.finished("bb-auth-status");
    f.finished("atlas-cache-service");
    let end = Instant::now() + common::time(5);
    while !f.has_started("bb-auth-login") && !f.has_started("atlas-force-service") {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    unsafe {
        libc::kill(child.0.id() as i32, libc::SIGTERM);
    }
    child.finish(130);
    assert_ne!(
        f.has_started("bb-auth-login"),
        f.has_started("atlas-force-service")
    );
    for entry in fs::read_dir(f.root.path()).unwrap().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("descendant-")
        {
            let pid = fs::read_to_string(entry.path()).unwrap().parse().unwrap();
            assert!(!alive(pid));
        }
    }
    f.state(json!({}));
    f.run(&["--check"], 0); // Every worker stopped and the coordination lock released.
}

#[test]
fn composed_profiles_keep_the_default_and_a_named_active_account_distinct() {
    let f = Fixture::new(json!({"bb_inactive":true, "bb_other_active":true}));
    let config = f.root.path().join("accounts.json");
    fs::write(
        &config,
        json!({"schema_version":1, "profiles":{
            "default-account":[{"provider":"bitbucket"}],
            "named-account":[{"provider":"bitbucket","account":"active"}],
        }})
        .to_string(),
    )
    .unwrap();
    let result = f.run(
        &[
            "--check",
            "--config",
            config.to_str().unwrap(),
            "--profile",
            "default-account",
            "--include-profile",
            "named-account",
        ],
        1,
    );
    assert_eq!(result["targets"][0]["account"], "other");
    assert_eq!(result["targets"][1]["status"], "failed");
    assert!(result["targets"][1]["reason"]
        .as_str()
        .unwrap()
        .contains("inactive"));
}

#[test]
fn coordination_is_shared_across_temporary_directories() {
    let f = Fixture::new(json!({"hold_keys":["atlas-cache-splunk.paas-inf.net"]}));
    let first = f.start(&["--profile", "logs", "--check"]);
    f.started("atlas-cache-splunk.paas-inf.net");
    let other_temp = f.root.path().join("other-temp");
    fs::create_dir(&other_temp).unwrap();
    let second = f
        .command(&[
            "auth",
            "preflight",
            "--json",
            "--profile",
            "logs",
            "--check",
            "--coordination-timeout",
            &common::secs(1).to_string(),
            "--timeout",
            &common::secs(2).to_string(),
        ])
        .env("TMPDIR", other_temp)
        .output()
        .unwrap();
    f.release("atlas-cache-splunk.paas-inf.net");
    first.finish(0);
    assert_eq!(second.status.code(), Some(1), "{}", text(&second));
    assert!(
        text(&second).contains("coordination deadline"),
        "{}",
        text(&second)
    );
    assert_eq!(f.calls().len(), 1);
}

#[test]
fn coordination_timeout_is_independent_of_provider_command_timeout() {
    let f = Fixture::new(json!({"hold_keys":["atlas-cache-splunk.paas-inf.net"]}));
    let first = f.start(&["--profile", "logs", "--check"]);
    f.started("atlas-cache-splunk.paas-inf.net");
    let result = f
        .start(&[
            "--profile",
            "logs",
            "--check",
            "--coordination-timeout",
            &common::secs(1).to_string(),
        ])
        .finish(1);
    assert!(result["error"]
        .as_str()
        .unwrap()
        .contains("coordination deadline"));
    assert_eq!(f.calls().len(), 1);
    let second = f.start(&[
        "--profile",
        "logs",
        "--check",
        "--timeout",
        &common::secs(1).to_string(),
        "--coordination-timeout",
        &common::secs(5).to_string(),
    ]);
    // Exceed the provider timeout while the second invocation is queued.
    std::thread::sleep(Duration::from_millis(1200 * common::pace()));
    f.release("atlas-cache-splunk.paas-inf.net");
    first.finish(0);
    second.finish(0);
}

#[test]
fn default_work_blocks_missing_twg_bitbucket_even_when_oauth_and_bb_work() {
    let f = Fixture::new(json!({"twg_bb_valid": false}));
    let r = f.run(&["--check"], 1);
    let targets = r["targets"].as_array().unwrap();
    let token = targets
        .iter()
        .find(|t| t["target"] == "twg-bitbucket")
        .unwrap();
    assert_eq!(token["status"], "blocked");
    assert!(token["action"]
        .as_str()
        .unwrap()
        .contains("twg setup bitbucket --force"));
    assert_eq!(targets[0]["status"], "valid");
    assert_eq!(targets[1]["status"], "valid");
    assert!(f.calls().iter().all(|c| c[1][0] != "setup"));
}

#[test]
fn missing_twg_bitbucket_prevents_wrapped_command_without_renewing_other_auth() {
    let f = Fixture::new(json!({"twg_bb_valid": false}));
    let marker = f.root.path().join("must-not-run");
    let out = f
        .command(&[
            "auth",
            "exec",
            "--profile",
            "code",
            "--reuse-valid",
            "--",
            "/usr/bin/touch",
            marker.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(!marker.exists());
    assert!(!text(&out).contains(SECRET));
    assert!(f
        .calls()
        .iter()
        .all(|c| c[1][0] != "setup" && c[1][1] != "refresh" && c[1][1] != "login"));
}

#[test]
fn twg_bitbucket_checks_only_its_own_evidence_and_never_rotates_a_valid_token() {
    for args in [
        vec![],
        vec!["--check"],
        vec!["--force"],
        vec!["--non-interactive"],
    ] {
        let f = Fixture::new(json!({"twg_valid":false}));
        let mut command = f.command(&["auth", "preflight", "--profile", "twg-bitbucket", "--json"]);
        let out = command.args(args).output().unwrap();
        assert!(out.status.success(), "{}", text(&out));
        let r: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(r["targets"][0]["status"], "valid");
        assert!(r["targets"][0]["note"]
            .as_str()
            .unwrap()
            .contains("never automatically rotated"));
        assert_eq!(f.calls().len(), 1);
        assert_eq!(f.calls()[0][1][0], "doctor");
    }
}

#[test]
fn twg_bitbucket_failures_are_classified_without_refresh_or_secret_output() {
    for (response, expected) in [
        (
            json!({"attempted":false,"status":"missing","ok":false}),
            "blocked",
        ),
        (
            json!({"attempted":true,"status":"invalid-or-expired","ok":false}),
            "blocked",
        ),
        (
            json!({"attempted":true,"status":"forbidden","ok":false}),
            "failed",
        ),
        (
            json!({"attempted":true,"status":"error","ok":false,"message":SECRET}),
            "failed",
        ),
        (
            json!({"attempted":true,"status":"valid","ok":false}),
            "failed",
        ),
        (json!({"ok":true}), "failed"),
        (json!({}), "failed"),
        (
            json!({"attempted":false,"status":"valid","ok":true}),
            "failed",
        ),
    ] {
        let f = Fixture::new(json!({"twg_bb_response":response}));
        let r = f.run(&["--profile", "twg-bitbucket"], 1);
        assert_eq!(r["targets"][0]["status"], expected);
        assert_eq!(f.calls().len(), 1);
    }
}

#[test]
fn kerberos_checks_principal_and_renews_only_once_without_interactive_login() {
    let f = Fixture::new(json!({}));
    let config = f.profile(json!([{"provider":"kerberos","principal":"fixture@EXAMPLE.COM"}]));
    let r = f.run(&["--config", &config, "--check"], 0);
    assert_eq!(r["targets"][0]["account"], "fixture@EXAMPLE.COM");
    assert_eq!(r["targets"][0]["remaining_seconds"], Value::Null);
    assert_eq!(f.calls().len(), 2);
    f.state(json!({"kerberos_valid":false}));
    let before = f.calls().len();
    f.run(&["--config", &config, "--check"], 1);
    assert_eq!(f.calls().len() - before, 1);
    let r = f.run(&["--config", &config, "--non-interactive"], 0);
    assert_eq!(r["targets"][0]["status"], "refreshed");
    assert_eq!(f.calls().iter().filter(|c| c[0] == "kinit").count(), 1);
    assert!(f
        .calls()
        .iter()
        .filter(|c| c[0] == "kinit")
        .all(|c| c[1] == json!(["-R"])));
}

#[test]
fn kerberos_wrong_identity_and_provider_failures_never_trigger_renewal() {
    for state in [
        json!({"kerberos_principal":"someone@EXAMPLE.COM"}),
        json!({"mode":"malformed"}),
        json!({"mode":"permission"}),
        json!({"mode":"outage"}),
    ] {
        let f = Fixture::new(state);
        let config = f.profile(json!([{"provider":"kerberos","principal":"fixture@EXAMPLE.COM"}]));
        let r = f.run(&["--config", &config], 1);
        assert_eq!(r["targets"][0]["status"], "failed");
        assert!(f.calls().iter().all(|c| c[0] == "klist"));
    }
    let f = Fixture::new(json!({"kerberos_valid":false,"refresh_fails":true}));
    let r = f.run(&["--profile", "runtime", "--non-interactive"], 1);
    assert_eq!(r["targets"][0]["status"], "blocked");
    assert_eq!(f.calls().iter().filter(|c| c[0] == "kinit").count(), 1);
}

#[test]
fn included_profiles_add_requirements_deduplicate_and_validate_before_auth() {
    let f = Fixture::new(json!({}));
    let r = f.run(
        &[
            "--profile",
            "code",
            "--include-profile",
            "runtime",
            "--include-profile",
            "twg",
            "--check",
        ],
        0,
    );
    assert_eq!(r["targets"].as_array().unwrap().len(), 4);
    assert_eq!(r["targets"][3]["target"], "kerberos:default");
    assert_eq!(f.calls().iter().filter(|c| c[0] == "twg").count(), 1);
    drop(f);
    let f = Fixture::new(json!({"kerberos_valid":false}));
    let r = f.run(
        &[
            "--profile",
            "code",
            "--include-profile",
            "runtime",
            "--check",
        ],
        1,
    );
    assert_eq!(r["targets"][3]["status"], "blocked");
    drop(f);
    let f = Fixture::new(json!({}));
    f.run(
        &[
            "--profile",
            "code",
            "--include-profile",
            "unknown",
            "--check",
        ],
        1,
    );
    assert!(f.calls().is_empty());
}

#[test]
fn expired_kerberos_for_another_principal_cannot_be_renewed_as_the_requested_identity() {
    let f =
        Fixture::new(json!({"kerberos_valid":false,"kerberos_principal":"someone@EXAMPLE.COM"}));
    let config = f.profile(json!([{"provider":"kerberos","principal":"fixture@EXAMPLE.COM"}]));
    let r = f.run(&["--config", &config, "--non-interactive"], 1);
    assert_eq!(r["targets"][0]["status"], "failed");
    assert!(f.calls().iter().all(|c| c[0] == "klist"));
}

#[test]
fn included_custom_profiles_preserve_scope_and_block_child_on_missing_runtime_auth() {
    let f = Fixture::new(json!({"kerberos_valid":false}));
    let path = f.root.path().join("combined.json");
    fs::write(
        &path,
        json!({"schema_version":1,"profiles":{
            "work":[{"provider":"twg_bitbucket"}],
            "runtime":[{"provider":"kerberos","principal":"fixture@EXAMPLE.COM"}]
        }})
        .to_string(),
    )
    .unwrap();
    let marker = f.root.path().join("must-not-run");
    let out = f
        .command(&[
            "auth",
            "exec",
            "--config",
            path.to_str().unwrap(),
            "--include-profile",
            "runtime",
            "--check",
            "--",
            "/usr/bin/touch",
            marker.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(!marker.exists());
    assert!(f.calls().iter().all(|c| c[0] == "twg" || c[0] == "klist"));
    assert!(!text(&out).contains(SECRET));
    drop(f);
    for principal in ["unqualified", "user@", "@REALM", "-user@REALM"] {
        let f = Fixture::new(json!({}));
        let config = f.profile(json!([{"provider":"kerberos","principal":principal}]));
        f.run(&["--config", &config], 1);
        assert!(f.calls().is_empty());
    }
}

#[test]
fn twg_bitbucket_error_cannot_trigger_unrelated_oauth_renewal() {
    for args in [vec!["--reuse-valid"], vec!["--check"]] {
        let f = Fixture::new(json!({
            "twg_valid": false,
            "twg_token_present": true,
            "twg_bb_response": {"attempted":true,"ok":false,
                "status":"invalid-or-expired","message":"Bitbucket token has expired"}
        }));
        let mut command = f.command(&["auth", "preflight", "--profile", "twg", "--json"]);
        let out = command.args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        let r: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(r["targets"][0]["status"], "failed");
        assert_eq!(
            f.calls().len(),
            1,
            "must not renew OAuth for a Bitbucket error"
        );
    }
}

#[test]
fn manual_bitbucket_report_preserves_evidence_without_claiming_renewal() {
    for (provider_status, attempted, reason) in [
        ("missing", false, "not configured"),
        ("invalid-or-expired", true, "rejected"),
    ] {
        let f = Fixture::new(json!({"twg_bb_response":{
            "status":provider_status,"attempted":attempted,"ok":false,"message":SECRET
        }}));
        let r = f.run(&["--profile", "twg-bitbucket"], 1);
        let target = &r["targets"][0];
        assert_eq!(target["provider_status"], provider_status);
        assert!(target["reason"].as_str().unwrap().contains(reason));
        assert!(target["note"]
            .as_str()
            .unwrap()
            .contains("never automatically rotated"));
        let out = f
            .command(&["auth", "preflight", "--profile", "twg-bitbucket"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        let report = text(&out);
        assert!(report.contains("Checking TWG Bitbucket"), "{report}");
        assert!(!report.contains("Renewing TWG Bitbucket"), "{report}");
        assert!(!report.contains("renew all credentials"), "{report}");
        assert!(!report.contains(SECRET));
        assert!(f.calls().iter().all(|c| c[1][0] == "doctor"));
    }
}

#[test]
fn twg_oauth_expiry_is_still_classified_as_auth_when_a_token_is_present() {
    let f = Fixture::new(json!({
        "twg_token_present": true,
        "twg_connectivity_response": {"attempted":true,"ok":false,"message":"OAuth token has expired"}
    }));
    let r = f.run(&["--profile", "twg", "--check"], 1);
    assert_eq!(r["targets"][0]["status"], "blocked");
    assert_eq!(f.calls().len(), 1);
}

#[test]
fn fixture_groups_reject_nested_acquisition_without_leaking_slots() {
    let first = FixtureSlot::acquire();
    assert!(std::panic::catch_unwind(FixtureSlot::acquire).is_err());
    drop(first);
    // Rejection must neither poison the pool nor retain a slot.
    let _next = FixtureSlot::acquire();
}

#[test]
fn auth_inspect_resolves_profiles_without_launching_providers() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_workctl"))
        .args(["auth", "inspect", "--profile", "code", "--json"])
        .env("PATH", "/nonexistent")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["status"], "completed");
    assert_eq!(value["targets"].as_array().unwrap().len(), 3);
    assert_eq!(value["providers_invoked"], false);
    assert_eq!(value["targets"][0]["provider"], "bitbucket");
}

#[test]
fn client_readiness_preserves_healthy_bb_when_manual_twg_token_fails() {
    let f = Fixture::new(json!({"twg_bb_valid":false}));
    let value = f.run(&["--profile", "code", "--check"], 1);
    assert_eq!(value["status"], "blocked");
    let clients = value["clients"].as_array().unwrap();
    assert!(clients
        .iter()
        .any(|c| c["client"] == "bitbucket:active" && c["usable"] == true));
    assert!(clients
        .iter()
        .any(|c| c["client"] == "twg-bitbucket" && c["usable"] == false));
}

#[test]
fn micros_check_and_reuse_only_read_the_exact_mfa_cache() {
    let f = Fixture::new(json!({}));
    for mode in ["--check", "--reuse-valid"] {
        let r = f.run(&["--profile", "micros", mode], 0);
        assert_eq!(r["targets"][0]["target"], "micros");
        assert_eq!(r["targets"][0]["status"], "valid");
        assert!(r["targets"][0]["remaining_seconds"].as_u64().unwrap() > 300);
    }
    assert_eq!(f.calls().len(), 2);
    for call in f.calls() {
        assert_eq!(
            call,
            json!([
                "atlas",
                [
                    "slauth",
                    "token",
                    "--aud",
                    "micros-server",
                    "--env",
                    "prod",
                    "--output",
                    "jwt",
                    "--mfa",
                    "--cached"
                ]
            ])
        );
    }
}

#[test]
fn micros_renewal_requires_issuance_server_login_and_cache_verification() {
    let f = Fixture::new(json!({"assert_serial":true,"assert_interaction":true}));
    let out = f
        .command(&[
            "auth",
            "preflight",
            "--profile",
            "micros",
            "--force",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(!text(&out).contains(SECRET));
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["targets"][0]["status"], "refreshed");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.find("Requesting SLAuth token").unwrap()
            < stderr.find("Logging in to Micros").unwrap()
    );
    let calls = f.calls();
    assert_eq!(calls.len(), 5);
    assert!(calls[1][1].as_array().unwrap().contains(&json!("--force")));
    assert!(calls[2][1].as_array().unwrap().contains(&json!("--cached")));
    assert_eq!(calls[3], json!(["atlas", ["micros", "login"]]));
    assert!(calls[4][1].as_array().unwrap().contains(&json!("--cached")));
}

#[test]
fn micros_missing_cache_never_prompts_in_check_or_noninteractive_modes() {
    let f = Fixture::new(json!({"atlas_valid":false}));
    for mode in ["--check", "--non-interactive"] {
        let r = f.run(&["--profile", "micros", mode], 1);
        assert_eq!(r["targets"][0]["status"], "blocked");
    }
    assert_eq!(f.calls().len(), 2);
    assert!(f
        .calls()
        .iter()
        .all(|c| c[1].as_array().unwrap().contains(&json!("--cached"))));
}

#[test]
fn micros_failed_login_cannot_be_hidden_by_a_valid_cache() {
    let f = Fixture::new(json!({"atlas_valid":false,"micros_login_fails":true}));
    let r = f.run(&["--profile", "micros"], 1);
    assert_eq!(r["targets"][0]["status"], "failed");
    assert!(r["targets"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("Micros login failed"));
    assert_eq!(f.calls().len(), 4);
}

#[test]
fn micros_rejects_wrong_audience_outages_and_endpoint_overrides_without_login() {
    for state in [
        json!({"aud":"other"}),
        json!({"mode":"outage"}),
        json!({"mode":"malformed"}),
        json!({"mode":"permission"}),
    ] {
        let f = Fixture::new(state);
        let r = f.run(&["--profile", "micros"], 1);
        assert_eq!(r["targets"][0]["status"], "failed");
        assert_eq!(f.calls().len(), 1);
    }
    let f = Fixture::new(json!({}));
    for key in [
        "MICROS_URL",
        "MICROS_PERIMETER",
        "MICROS_TOKEN",
        "MICROS_AUTH_HEADER",
        "SLAUTH_ENV",
    ] {
        let out = f
            .command(&[
                "auth",
                "preflight",
                "--profile",
                "micros",
                "--check",
                "--json",
            ])
            .env(key, SECRET)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(!text(&out).contains(SECRET));
    }
    assert!(f.calls().is_empty());
}

#[test]
fn micros_profile_composes_deduplicates_and_inspects_offline() {
    let f = Fixture::new(json!({}));
    let out = f
        .command(&["auth", "inspect", "--profile", "micros", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["targets"], json!([{"provider":"micros"}]));
    assert_eq!(r["required_executables"], json!(["atlas"]));
    assert!(f.calls().is_empty());
    let r = f.run(
        &[
            "--profile",
            "metrics",
            "--include-profile",
            "micros",
            "--include-profile",
            "micros",
            "--check",
        ],
        0,
    );
    assert_eq!(r["targets"].as_array().unwrap().len(), 2);
    assert_eq!(r["targets"][1]["target"], "micros");
}

#[test]
fn micros_bad_issuance_never_runs_login_or_launches_a_wrapped_command() {
    for state in [
        json!({"atlas_valid":false,"refresh_fails":true}),
        json!({"atlas_valid":false,"refresh_stale":true}),
        json!({"atlas_valid":false,"refreshed_ttl":30}),
        json!({"atlas_valid":false,"refresh_denied":true}),
    ] {
        let f = Fixture::new(state);
        let out = f
            .command(&[
                "auth",
                "exec",
                "--profile",
                "micros",
                "--reuse-valid",
                "--",
                "/bin/sh",
                "-c",
                "echo child-must-not-run",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        assert!(!text(&out).contains("child-must-not-run"));
        assert!(!text(&out).contains(SECRET));
        assert!(!f.calls().iter().any(|c| c[1] == json!(["micros", "login"])));
    }
}

#[test]
fn micros_login_timeout_fails_even_with_a_fresh_cache() {
    let f = Fixture::new(json!({"atlas_valid":false,"hang_keys":["atlas-micros-login"]}));
    let r = f.run(
        &[
            "--profile",
            "micros",
            "--login-timeout",
            &common::secs(1).to_string(),
        ],
        1,
    );
    assert_eq!(r["targets"][0]["status"], "failed");
    let pid = fs::read_to_string(f.root.path().join("descendant-atlas-micros-login"))
        .unwrap()
        .parse::<i32>()
        .unwrap();
    assert!(!alive(pid), "Micros login descendant survived its deadline");
    assert_eq!(f.calls().len(), 4);
}

#[test]
fn micros_shares_atlas_worker_and_interaction_gate_with_other_profiles() {
    let f = Fixture::new(json!({"assert_serial":true,"assert_interaction":true}));
    let out = f
        .command(&[
            "auth",
            "preflight",
            "--force",
            "--profile",
            "bitbucket",
            "--include-profile",
            "micros",
            "--include-profile",
            "metrics",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(!f.root.path().join("provider-overlap").exists());
    assert!(!f.root.path().join("interaction-overlap").exists());
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["targets"][1]["target"], "micros");
    assert!(r["targets"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["status"] == "refreshed"));
}

struct PullRequestApi {
    server: std::process::Child,
    port: u16,
    root: tempfile::TempDir,
}

impl PullRequestApi {
    fn new(mode: &str) -> Self {
        use std::io::BufRead;

        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("openssl.cnf"),
            "[req]\ndistinguished_name=dn\nx509_extensions=extensions\nprompt=no\n[dn]\nCN=api.bitbucket.org\n[extensions]\nsubjectAltName=DNS:api.bitbucket.org\nbasicConstraints=critical,CA:TRUE\n",
        )
        .unwrap();
        let cert = Command::new("/usr/bin/openssl")
            .current_dir(root.path())
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-config",
                "openssl.cnf",
                "-keyout",
                "key.pem",
                "-out",
                "cert.pem",
            ])
            .output()
            .unwrap();
        assert!(cert.status.success(), "{}", text(&cert));
        let mut server = Command::new("/usr/bin/python3")
            .args(["-u", "-c", include_str!("fixtures/bitbucket_pr_api.py")])
            .arg(root.path())
            .env(common::PACE, common::pace().to_string())
            .arg(mode)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pipe = server.stdout.take().unwrap();
        let mut api = Self {
            server,
            port: 0,
            root,
        };
        let mut port = String::new();
        std::io::BufReader::new(pipe).read_line(&mut port).unwrap();
        api.port = port
            .trim()
            .parse()
            .expect("HTTPS fixture must publish its bound port");
        api
    }

    fn command(&self, fixture: &Fixture, args: &[&str]) -> Command {
        self.invocation(fixture, &["pull-request", "approve", "--json"], args)
    }

    fn invocation(&self, fixture: &Fixture, subcommand: &[&str], args: &[&str]) -> Command {
        let wrapper = fixture.root.path().join("bin/curl");
        if !wrapper.exists() {
            fs::write(
            &wrapper,
            r#"#!/bin/sh
test "$1" = "--disable" || exit 99
shift
exec /usr/bin/curl --disable --noproxy '*' --cacert "$PR_FIXTURE_CERT" --connect-to "api.bitbucket.org:443:127.0.0.1:$PR_FIXTURE_PORT" "$@"
"#,
        )
        .unwrap();
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut command = fixture.command(subcommand);
        if subcommand.get(1) == Some(&"approve")
            && !args.iter().any(|arg| {
                matches!(
                    *arg,
                    "--author-team" | "--author-email" | "--author-account-id"
                )
            })
        {
            command.arg("--all-authors");
        }
        command
            .arg("--non-interactive")
            .args(args)
            .env("PR_FIXTURE_PORT", self.port.to_string())
            .env("PR_FIXTURE_CERT", self.root.path().join("cert.pem"));
        command
    }

    fn requests(&self) -> Vec<(String, String)> {
        fs::read_to_string(self.root.path().join("http.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn posts(&self) -> Vec<String> {
        let mut paths: Vec<_> = self
            .requests()
            .into_iter()
            .filter_map(|(method, path)| (method == "POST").then_some(path))
            .collect();
        paths.sort_unstable();
        paths
    }
}

impl Drop for PullRequestApi {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

fn approval_result(output: Output, code: i32) -> Value {
    let printable = text(&output);
    assert!(!printable.contains(SECRET), "credential exposed");
    assert_eq!(output.status.code(), Some(code), "{printable}");
    serde_json::from_slice(&output.stdout).expect("one JSON result")
}

#[test]
fn factory_bitbucket_reads_preserve_scope_and_partial_coverage() {
    let api = PullRequestApi::new("factory_read");
    let fixture = Fixture::new(json!({"bb_valid":true,"twg_bb_valid":false}));
    let commands = ["pull-request", "read", "--json"];
    let read = |args: &[&str], code| {
        approval_result(
            api.invocation(&fixture, &commands, args).output().unwrap(),
            code,
        )
    };
    let identity = read(&["identity"], 0);
    assert_eq!(identity["schema_version"], 1);
    assert_eq!(identity["account_id"], "reviewer-account");

    let partial = read(&["--max-pages", "1", "mine", "team"], 1);
    assert_eq!(partial["status"], "partial");
    assert_eq!(partial["items"][0]["queued"], true);
    assert_eq!(partial["items"].as_array().unwrap().len(), 1);
    let all = read(&["open", "team/one"], 0);
    assert_eq!(all["status"], "complete");
    assert_eq!(all["items"][1]["id"], 2);
    let bad_page = read(&["open", "team/two"], 1);
    assert_eq!(bad_page["status"], "partial");
    assert_eq!(bad_page["items"].as_array().unwrap().len(), 1);
    assert!(bad_page["error"].to_string().contains("escaped"));

    let merged = read(&["show", "team/one#3"], 0);
    assert_eq!(merged["state"], "MERGED");
    let tasks = read(&["show", "team/one#3", "--section", "tasks"], 0);
    assert_eq!(tasks["items"][0]["state"], "RESOLVED");
    assert!(api.posts().is_empty());
    assert!(fixture.calls().iter().all(|call| call[0] != "twg"));
}

#[test]
fn print_review_request_e2e_discovers_authored_open_prs_across_all_pages_and_workspaces() {
    let api = PullRequestApi::new("discover_review_requests");
    let fixture = Fixture::new(json!({"bb_valid":true}));
    let out = api
        .invocation(&fixture, &["pull-request", "print-review-request"], &[])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(out.stderr.is_empty(), "{}", text(&out));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        concat!(
            "Could someone please review these?\n",
            "Checks the other workspace https://bitbucket.org/other-team/three/pull-requests/8\n",
            "[RFC] Preserves the current title https://bitbucket.org/team/one/pull-requests/8\n",
            "Preserves the second repository [low-risk] https://bitbucket.org/team/two/pull-requests/8\n",
        )
    );
    let requests = api.requests();
    assert!(requests.iter().all(|(method, _)| method == "GET"));
    assert_eq!(requests.len(), 6);
    assert_eq!(
        requests
            .iter()
            .filter(|(_, path)| path == "/2.0/user/workspaces")
            .count(),
        2
    );
    assert_eq!(
        requests
            .iter()
            .filter(|(_, path)| path.starts_with("/2.0/workspaces/team/pullrequests/"))
            .count(),
        2
    );
}

#[test]
fn print_review_request_e2e_advances_past_slow_workspaces_and_retries_rate_limits() {
    let api = PullRequestApi::new("workspace_pool");
    let fixture = Fixture::new(json!({"bb_valid":true}));
    let out = api
        .invocation(&fixture, &["pull-request", "print-review-request"], &[])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let expected = (0..13).fold("Could someone please review these?\n".to_owned(), |mut output, index| {
        use std::fmt::Write;
        writeln!(output, "workspace-{index:02} https://bitbucket.org/workspace-{index:02}/repo/pull-requests/1").unwrap();
        output
    });
    assert_eq!(String::from_utf8(out.stdout).unwrap(), expected);
    let requests = api.requests();
    assert!(requests.iter().all(|(method, _)| method == "GET"));
    assert_eq!(requests.len(), 16);
    assert_eq!(
        requests
            .iter()
            .filter(|(_, path)| path.contains("/workspace-01/"))
            .count(),
        2
    );
}

#[test]
fn print_review_request_e2e_distinguishes_empty_results_from_failed_discovery() {
    let fixture = Fixture::new(json!({"bb_valid":true}));
    let command = &["pull-request", "print-review-request"];
    let empty = PullRequestApi::new("discover_review_requests_empty");
    let out = empty.invocation(&fixture, command, &[]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(out.stdout, b"No open pull requests available for review.\n");

    let queued = PullRequestApi::new("print_review_request");
    let out = queued
        .invocation(&fixture, command, &["team/one#13"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(out.stdout, b"No open pull requests available for review.\n");

    let broken = PullRequestApi::new("discover_review_requests_bad_page");
    let out = broken.invocation(&fixture, command, &[]).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr)
        .contains("team: Bitbucket pagination escaped the requested collection"));
    assert_eq!(
        broken
            .requests()
            .iter()
            .filter(|(_, path)| path == "/2.0/user/workspaces")
            .count(),
        2
    );
}

#[test]
fn print_review_request_e2e_prints_current_titles_in_input_order_without_writes() {
    let api = PullRequestApi::new("print_review_request");
    let fixture = Fixture::new(json!({"bb_valid":true}));
    let out = api
        .invocation(
            &fixture,
            &["pull-request", "print-review-request"],
            &[
                "https://bitbucket.org/team/two/pull-requests/8/?a=b#comment",
                "team/one#13",
                "TEAM/ONE#1",
                "team/one#8",
                "team/two#008",
            ],
        )
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(out.stderr.is_empty(), "{}", text(&out));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        concat!(
            "Could someone please review these?\n",
            "Logs the request and trace IDs https://bitbucket.org/team/two/pull-requests/8\n",
            "Reuses the owner’s lease without an extra Redis round trip https://bitbucket.org/team/one/pull-requests/1\n",
            "Handles \\u{1b} control characters https://bitbucket.org/team/one/pull-requests/8\n",
        )
    );
    assert_eq!(
        api.requests(),
        [
            ("GET".into(), "/2.0/user".into()),
            (
                "GET".into(),
                "/2.0/repositories/team/two/pullrequests/8".into()
            ),
            (
                "GET".into(),
                "/2.0/repositories/team/one/pullrequests/13".into()
            ),
            (
                "GET".into(),
                "/2.0/repositories/team/one/pullrequests/1".into()
            ),
            (
                "GET".into(),
                "/2.0/repositories/team/one/pullrequests/8".into()
            ),
        ]
    );
}

#[test]
fn ready_review_batch_continues_with_verified_candidates_and_reports_gaps() {
    let api = PullRequestApi::new("ready_review_requests");
    let fixture = Fixture::new(json!({"bb_valid":true}));
    let twg = fixture.root.path().join("bin/twg");
    fs::remove_file(&twg).unwrap();
    // TWG's separate token can fail while native Bitbucket OAuth works.
    fs::write(&twg, "#!/bin/sh\nexit 77\n").unwrap();
    fs::set_permissions(&twg, fs::Permissions::from_mode(0o755)).unwrap();
    let command = &["pull-request", "print-review-request", "--json"];
    let empty = api
        .invocation(
            &fixture,
            command,
            &[
                "--ready",
                "team/one#2",
                "team/one#3",
                "team/one#4",
                "team/one#5",
                "team/one#10",
            ],
        )
        .output()
        .unwrap();
    let empty = approval_result(empty, 0);
    assert_eq!(empty["status"], "completed");
    assert!(empty["message"].is_null());
    assert_eq!(empty["warnings"], json!([]));

    let discovered = api
        .invocation(&fixture, command, &["--ready"])
        .output()
        .unwrap();
    assert!(approval_result(discovered, 0)["message"]
        .as_str()
        .unwrap()
        .ends_with("/pull-requests/1"));

    let output = api
        .invocation(
            &fixture,
            command,
            &[
                "--ready",
                "team/one#1",
                "team/one#1",
                "team/one#6",
                "team/one#11",
                "team/one#12",
                "team/one#7",
                "team/one#8",
            ],
        )
        .output()
        .unwrap();
    let output = approval_result(output, 1);
    assert_eq!(output["status"], "partial");
    assert_eq!(
        output["message"],
        concat!(
            "Could an eligible reviewer please approve these? Required CI is green.\n",
            "Review candidate 1 https://bitbucket.org/team/one/pull-requests/1",
        )
    );
    assert_eq!(
        output["warnings"],
        json!([
            "team/one#6: PR changed while checking readiness",
            "team/one#11: no reviewer is assigned",
            "team/one#12: no effective default reviewer is assigned",
            "team/one#7: Bitbucket rate limit requested a 5m 0s cooldown beyond the remaining wait budget",
            "team/one#8: Bitbucket rate limit requested a 5m 0s cooldown beyond the remaining wait budget",
        ])
    );
    let requests = api.requests();
    assert!(requests.iter().all(|(method, _)| method == "GET"));
    assert_eq!(
        requests
            .iter()
            .filter(|(_, path)| path.ends_with("/pullrequests/1"))
            .count(),
        4
    );
    assert!(!requests
        .iter()
        .any(|(_, path)| path.ends_with("/pullrequests/8")));
}

#[test]
fn print_review_request_e2e_refuses_incomplete_messages_and_invalid_references() {
    let api = PullRequestApi::new("print_review_request");
    let fixture = Fixture::new(json!({"bb_valid":true}));
    let command = &["pull-request", "print-review-request"];
    let invalid = api
        .invocation(
            &fixture,
            command,
            &[
                "team/one#1",
                "https://bitbucket.org.example/team/one/pull-requests/9",
            ],
        )
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2), "{}", text(&invalid));
    assert!(invalid.stdout.is_empty());
    let closed = api
        .invocation(&fixture, command, &["team/one#1", "team/one#9"])
        .output()
        .unwrap();
    assert_eq!(closed.status.code(), Some(1), "{}", text(&closed));
    assert!(closed.stdout.is_empty());
    assert!(String::from_utf8_lossy(&closed.stderr)
        .contains("team/one#9: pull request is no longer open"));

    for (reference, reason) in [
        ("team/one#10", "different pull request ID"),
        ("team/one#11", "empty pull request title"),
        ("team/one#14", "expected JSON schema"),
        ("team/one#15", "expected JSON schema"),
        ("team/one#16", "still a draft"),
        ("team/one#404", "HTTP 404"),
    ] {
        let failed = api
            .invocation(
                &fixture,
                &["pull-request", "print-review-request", "--json"],
                &["team/one#1", reference],
            )
            .output()
            .unwrap();
        assert_eq!(failed.status.code(), Some(1), "{}", text(&failed));
        let failed: Value = serde_json::from_slice(&failed.stdout).unwrap();
        assert_eq!(failed["status"], "failed");
        assert!(failed["message"].is_null());
        let error = failed["error"].as_str().unwrap();
        assert!(
            error.contains(reference) && error.contains(reason),
            "{error}"
        );
    }

    let success = api
        .invocation(
            &fixture,
            &["pull-request", "print-review-request", "--json"],
            &["team/two#8", "team/one#13", "team/two#12"],
        )
        .output()
        .unwrap();
    assert_eq!(success.status.code(), Some(0), "{}", text(&success));
    let success: Value = serde_json::from_slice(&success.stdout).unwrap();
    assert_eq!(success["schema_version"], 1);
    assert_eq!(success["operation"], "pr.print-review-request");
    assert_eq!(success["status"], "completed");
    assert_eq!(
        success["message"],
        concat!(
            "Could someone please review these?\n",
            "Logs the request and trace IDs https://bitbucket.org/team/two/pull-requests/8\n",
            "https://bitbucket.org/team/two/pull-requests/12",
        )
    );
    assert!(success["error"].is_null());
    assert!(api.posts().is_empty());
}

#[test]
fn pr_approve_e2e_refreshes_and_approves_only_assigned_prs_across_pages_and_reruns() {
    let api = PullRequestApi::new("read_drop");
    let fixture = Fixture::new(json!({"bb_valid":false,"bb_silent":true}));
    let repos = ["team/one", "https://bitbucket.org/team/two/", "TEAM/ONE"];
    let preview = approval_result(
        api.command(&fixture, &[&repos[..], &["--dry-run"]].concat())
            .output()
            .unwrap(),
        0,
    );
    assert_eq!(preview["repositories"], json!(["team/one", "team/two"]));
    assert_eq!(
        preview["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["status"] == "would_approve")
            .count(),
        3
    );
    assert!(api.posts().is_empty());
    assert_eq!(
        api.requests()
            .iter()
            .filter(|(method, path)| method == "GET"
                && path == "/2.0/repositories/team/one/pullrequests")
            .count(),
        3,
        "truncated second page must be fetched again before discovery succeeds"
    );
    let calls = fixture.calls();
    assert_eq!(calls[0], json!(["bb", ["auth", "status"]]));
    assert_eq!(calls[1], json!(["bb", ["auth", "token"]]));
    assert!(calls.contains(&json!(["bb", ["auth", "token", "--account", "office"]])));
    assert!(!calls.contains(&json!(["bb", ["auth", "login"]])));

    let first = approval_result(api.command(&fixture, &repos).output().unwrap(), 0);
    let expected = vec![
        "/2.0/repositories/team/one/pullrequests/1/approve",
        "/2.0/repositories/team/one/pullrequests/6/approve",
        "/2.0/repositories/team/two/pullrequests/8/approve",
    ];
    assert_eq!(api.posts(), expected);
    let statuses = |result: &Value| {
        result["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["id"].as_u64().unwrap(),
                    r["status"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        statuses(&first),
        [
            (1, "approved".into()),
            (2, "already_approved".into()),
            (3, "previously_approved".into()),
            (6, "approved".into()),
            (7, "no_longer_eligible".into()),
            (9, "no_longer_eligible".into()),
            (8, "approved".into()),
        ]
    );
    let second = approval_result(
        api.invocation(&fixture, &["pr", "approve", "--json"], &repos)
            .output()
            .unwrap(),
        0,
    );
    assert_eq!(first["operation"], "pr.approve");
    assert_eq!(second["operation"], first["operation"]);
    assert!(!statuses(&second).iter().any(|(_, s)| s == "approved"));
    assert_eq!(api.posts(), expected, "rerun must not repeat any approval");
    let human = api
        .invocation(
            &fixture,
            &["pull-request", "approve"],
            &["team/two", "--dry-run"],
        )
        .output()
        .unwrap();
    assert!(human.status.success(), "{}", text(&human));
    assert!(String::from_utf8_lossy(&human.stdout)
        .starts_with("Approval preview · 0 eligible · 1 prior approval · "));
    assert_eq!(String::from_utf8_lossy(&human.stdout).lines().count(), 1);
    assert!(!String::from_utf8_lossy(&human.stderr).contains("Checking team/two #8"));
    assert_eq!(api.posts(), expected);
    assert!(api
        .requests()
        .iter()
        .all(|(_, route)| !route.contains("unlisted")));
}

#[test]
fn pr_approve_e2e_never_overrides_requested_changes_or_approves_drafts() {
    // "late_verdicts" hides both states from discovery, so only the read made
    // immediately before the write can stop the approval.
    for mode in ["verdicts", "late_verdicts"] {
        let api = PullRequestApi::new(mode);
        let fixture = Fixture::new(json!({"bb_valid":true}));
        let result = approval_result(api.command(&fixture, &["team/two"]).output().unwrap(), 0);
        let statuses: Vec<_> = result["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["id"].as_u64().unwrap(), row["status"].as_str().unwrap()))
            .collect();
        assert_eq!(
            statuses,
            [(8, "approved"), (13, "changes_requested"), (14, "draft")],
            "{mode}"
        );
        assert_eq!(
            api.posts(),
            ["/2.0/repositories/team/two/pullrequests/8/approve"],
            "{mode}"
        );
    }
}

#[test]
fn pr_approve_e2e_rejects_bad_scope_pagination_and_blocked_auth_before_any_write() {
    let fixture = Fixture::new(json!({}));
    for mode in ["escape", "cycle", "normal"] {
        let api = PullRequestApi::new(mode);
        let repos = if mode == "normal" {
            vec!["team/one", "team/bad"]
        } else {
            vec!["team/one"]
        };
        let result = approval_result(api.command(&fixture, &repos).output().unwrap(), 1);
        let error = result["error"].as_str().unwrap();
        assert!(
            error.contains(if mode == "normal" {
                "HTTP 403"
            } else {
                "pagination"
            }),
            "{error}"
        );
        assert!(api.posts().is_empty());
        assert!(!api
            .requests()
            .iter()
            .any(|(_, path)| path.contains("unlisted")));
    }

    let api = PullRequestApi::new("normal");
    for args in [
        vec![],
        vec!["team/one", "https://other.invalid/team/two"],
        vec!["team/../two"],
    ] {
        let output = api.command(&fixture, &args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    }
    fixture.state(json!({"bb_valid":false}));
    let blocked = approval_result(api.command(&fixture, &["team/one"]).output().unwrap(), 1);
    assert!(blocked["error"].as_str().unwrap().contains("bb auth login"));
    assert!(api.requests().is_empty());
}

#[test]
fn pr_approve_e2e_reports_partial_failure_and_never_replays_a_write() {
    let api = PullRequestApi::new("partial");
    let fixture = Fixture::new(json!({}));
    let result = approval_result(
        api.command(&fixture, &["team/one", "team/two"])
            .output()
            .unwrap(),
        1,
    );
    assert_eq!(result["status"], "failed");
    let rows = result["results"].as_array().unwrap();
    assert_eq!(
        rows.iter().find(|r| r["id"] == 1).unwrap()["status"],
        "failed"
    );
    assert!(rows.iter().find(|r| r["id"] == 6).unwrap()["reason"]
        .as_str()
        .unwrap()
        .contains("503"));
    assert_eq!(
        rows.iter().find(|r| r["id"] == 8).unwrap()["status"],
        "approved"
    );
    assert_eq!(
        api.posts(),
        [
            "/2.0/repositories/team/one/pullrequests/1/approve",
            "/2.0/repositories/team/two/pullrequests/8/approve",
        ]
    );
}

#[test]
fn pr_approve_e2e_serializes_overlapping_runs() {
    let api = PullRequestApi::new("normal");
    let fixture = Fixture::new(json!({}));
    let spawn = || {
        api.command(&fixture, &["team/two"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = spawn();
    let second = spawn();
    let first = approval_result(first.wait_with_output().unwrap(), 0);
    let second = approval_result(second.wait_with_output().unwrap(), 0);
    let mut statuses = [
        first["results"][0]["status"].as_str().unwrap(),
        second["results"][0]["status"].as_str().unwrap(),
    ];
    statuses.sort_unstable();
    assert_eq!(statuses, ["approved", "previously_approved"]);
    assert_eq!(
        api.posts(),
        ["/2.0/repositories/team/two/pullrequests/8/approve"]
    );
}

#[test]
fn pr_approve_e2e_waits_cancellably_and_previews_bypass_the_write_lock() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    let api = PullRequestApi::new("normal");
    let fixture = Fixture::new(json!({}));
    let uid = unsafe { libc::geteuid() };
    let lock = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(
            fixture
                .root
                .path()
                .join(format!("workctl-pr-approve-{uid}.lock")),
        )
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );

    let spawn = |args: &[&str]| {
        RunningAuth(
            api.command(&fixture, args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    };
    let timed_out = spawn(&["team/two", "--lock-timeout", &common::secs(1).to_string()]).finish(1);
    assert!(timed_out["error"]
        .as_str()
        .unwrap()
        .contains("coordination deadline"));
    assert!(fixture.calls().is_empty());

    let wait = |name: &str| {
        let progress = fixture.root.path().join(name);
        let child = RunningAuth(
            api.command(&fixture, &["team/two"])
                .stdout(Stdio::piped())
                .stderr(fs::File::create(&progress).unwrap())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + common::time(10);
        while !fs::read_to_string(&progress)
            .unwrap()
            .contains("Waiting for another pull request approval run")
        {
            assert!(Instant::now() < deadline, "approval wait was not reported");
            std::thread::sleep(Duration::from_millis(10));
        }
        child
    };
    let cancelled = wait("cancelled-progress");
    assert_eq!(
        unsafe { libc::kill(cancelled.0.id() as i32, libc::SIGINT) },
        0
    );
    assert_eq!(cancelled.finish(130)["status"], "interrupted");
    assert!(fixture.calls().is_empty());

    let mut queued = wait("queued-progress");
    let preview = spawn(&["team/two", "--dry-run"]).finish(0);
    assert_eq!(preview["results"][0]["status"], "would_approve");
    assert!(api.posts().is_empty());
    assert!(queued.0.try_wait().unwrap().is_none());

    drop(lock);
    let result = queued.finish(0);
    assert_eq!(result["results"][0]["status"], "approved");
    assert_eq!(
        api.posts(),
        ["/2.0/repositories/team/two/pullrequests/8/approve"]
    );
}

const AUTHOR_TEAM: &str = "a281a177-e938-48ab-a46e-d8315e03101b";

fn membership_page(nodes: Value, next: Option<&str>) -> Value {
    json!({
        "apiVersion": "v2",
        "command": "teams.members.list",
        "data": {
            "id": format!("ari:cloud:identity::team/{AUTHOR_TEAM}"),
            "state": "ACTIVE",
            "members": {
                "nodes": nodes,
                "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next}
            }
        }
    })
}

#[test]
fn pr_approve_e2e_limits_authors_to_verified_team_members_across_pages() {
    let api = PullRequestApi::new("author_team");
    let first = membership_page(
        json!([
            {"state":"FULL_MEMBER","member":{"accountId":"first-member"}},
            {"state":"INVITED","member":{"accountId":"invited-member"}}
        ]),
        Some("page-two"),
    );
    let second = membership_page(
        json!([
            {"state":"FULL_MEMBER","member":{"accountId":"second-member"}}
        ]),
        None,
    );
    let fixture = Fixture::new(json!({"twg_valid":false,"team_membership_pages":[first,second]}));
    let result = approval_result(
        api.command(
            &fixture,
            &["--author-team", AUTHOR_TEAM, "team/one", "team/two"],
        )
        .output()
        .unwrap(),
        0,
    );
    assert_eq!(result["author_team"], AUTHOR_TEAM);
    assert_eq!(
        api.posts(),
        [
            "/2.0/repositories/team/one/pullrequests/1/approve",
            "/2.0/repositories/team/one/pullrequests/6/approve"
        ]
    );
    assert!(!api
        .requests()
        .iter()
        .any(|(_, path)| path.ends_with("/2/activity")));
    let rows = result["results"].as_array().unwrap();
    assert_eq!(
        rows.iter().find(|row| row["id"] == 11).unwrap()["status"],
        "author_outside_team",
        "a different author in fresh detail must block the write"
    );
    assert!(rows.iter().all(|row| row["id"] != 8 && row["id"] != 12));
    assert!(fixture
        .calls()
        .iter()
        .any(|call| call[0] == "twg" && call[1][0] == "auth" && call[1][1] == "refresh"));
    let members_calls: Vec<_> = fixture
        .calls()
        .into_iter()
        .filter(|call| call[0] == "twg" && call[1][0] == "teams")
        .collect();
    assert_eq!(members_calls.len(), 2);
    assert_eq!(
        members_calls[1][1].as_array().unwrap().last().unwrap(),
        "--after=page-two"
    );
}

#[test]
fn pr_approve_e2e_fails_closed_when_team_membership_is_incomplete() {
    let api = PullRequestApi::new("author_team");
    let member = json!([{"state":"FULL_MEMBER","member":{"accountId":"first-member"}}]);
    let first = membership_page(member.clone(), Some("page-two"));
    let mut wrong_team = membership_page(member, None);
    wrong_team["data"]["id"] =
        json!("ari:cloud:identity::team/00000000-0000-0000-0000-000000000000");
    let fixture = Fixture::new(json!({}));
    for (second, reason) in [
        (Value::Null, "could not read"),
        (wrong_team, "did not verify"),
        (first.clone(), "repeated"),
    ] {
        fixture.state(json!({"team_membership_pages":[first,second]}));
        let result = approval_result(
            api.command(&fixture, &["--author-team", AUTHOR_TEAM, "team/one"])
                .output()
                .unwrap(),
            1,
        );
        assert!(
            result["error"].as_str().unwrap().contains(reason),
            "{result}"
        );
        assert!(
            api.requests().is_empty(),
            "any Bitbucket request requires a fully verified team roster"
        );
    }
}

fn author_directory_response() -> Value {
    json!({
        "apiVersion": "v2",
        "command": "user.get",
        "data": {"accountId":"first-member","accountStatus":"active","email":"author@example.com"},
        "meta": {"resultCount":1}
    })
}

#[test]
fn pr_approve_e2e_targets_one_author_by_email_or_account_id() {
    let api = PullRequestApi::new("author_account");
    let fixture = Fixture::new(json!({"author_directory_response":author_directory_response()}));
    let preview = approval_result(
        api.command(
            &fixture,
            &[
                "--author-account-id",
                "first-member",
                "--dry-run",
                "team/one",
                "team/two",
            ],
        )
        .output()
        .unwrap(),
        0,
    );
    assert!(fixture.calls().iter().all(|call| call[0] != "twg"));
    assert!(api.posts().is_empty());
    assert_eq!(preview["author_account_id"], "first-member");
    assert_eq!(preview["results"][0]["status"], "would_approve");

    let args = [
        "--author-email",
        "Author@Example.com",
        "team/one",
        "team/two",
    ];
    let result = approval_result(api.command(&fixture, &args).output().unwrap(), 0);
    let rows = result["results"].as_array().unwrap();
    assert_eq!(result["author_account_id"], "first-member");
    assert_eq!(
        rows.iter()
            .filter(|row| row["status"] == "approved")
            .count(),
        1
    );
    assert!(rows
        .iter()
        .any(|row| row["id"] == 11 && row["status"] == "author_mismatch"));
    assert!(rows
        .iter()
        .all(|row| row["id"] != 6 && row["id"] != 8 && row["id"] != 12));
    assert_eq!(
        api.posts(),
        ["/2.0/repositories/team/one/pullrequests/1/approve"]
    );
    approval_result(api.command(&fixture, &args).output().unwrap(), 0);
    assert_eq!(
        api.posts(),
        ["/2.0/repositories/team/one/pullrequests/1/approve"]
    );
}

#[test]
fn pr_approve_e2e_expands_author_email_shorthand_before_verifying_identity() {
    let api = PullRequestApi::new("author_account");
    let mut response = author_directory_response();
    let fixture = Fixture::new(json!({
        "author_directory_email": "author@atlassian.com",
        "author_directory_response": response,
    }));
    let args = ["--author-email", "author", "team/one"];
    let rejected = approval_result(api.command(&fixture, &args).output().unwrap(), 1);
    assert!(rejected["error"].as_str().unwrap().contains("exact email"));
    assert!(api.requests().is_empty());

    response["data"]["email"] = json!("author@atlassian.com");
    fixture.state(json!({
        "author_directory_email": "author@atlassian.com",
        "author_directory_response": response,
    }));
    let result = approval_result(api.command(&fixture, &args).output().unwrap(), 0);
    assert_eq!(result["author_account_id"], "first-member");
    assert_eq!(
        api.posts(),
        ["/2.0/repositories/team/one/pullrequests/1/approve"]
    );
}

#[test]
fn pr_approve_e2e_requires_an_exact_unambiguous_active_email_match() {
    let api = PullRequestApi::new("author_account");
    let fixture = Fixture::new(json!({}));
    let response = author_directory_response();
    let mut cases = vec![Value::Null];
    for (field, value) in [
        ("/data/email", json!("another.author@example.com")),
        ("/data/accountStatus", json!("inactive")),
        ("/data/accountId", Value::Null),
        ("/meta/resultCount", json!(2)),
        ("/meta/resultCount", json!(0)),
    ] {
        let mut invalid = response.clone();
        *invalid.pointer_mut(field).unwrap() = value;
        cases.push(invalid);
    }
    let mut partial = response;
    partial["meta"]["partial"] = json!(true);
    cases.push(partial);
    for invalid in cases {
        fixture.state(json!({"author_directory_response":invalid}));
        let result = approval_result(
            api.command(
                &fixture,
                &["--author-email", "Author@Example.com", "team/one"],
            )
            .output()
            .unwrap(),
            1,
        );
        assert!(result["error"].as_str().unwrap().contains("exact email"));
        assert!(result.get("author_account_id").is_none());
    }
    assert!(api.requests().is_empty());
    assert!(fixture.calls().iter().all(|call| call[0] != "bb"));
}

#[test]
fn pr_approve_e2e_requires_an_explicit_author_scope_before_authentication() {
    let fixture = Fixture::new(json!({}));
    for flags in [
        vec![],
        vec!["--all-authors", "--author-team", AUTHOR_TEAM],
        vec![
            "--author-team",
            AUTHOR_TEAM,
            "--author-account-id",
            "first-member",
        ],
        vec![
            "--author-email",
            "Author@Example.com",
            "--author-account-id",
            "first-member",
        ],
    ] {
        let mut command = fixture.command(&["pull-request", "approve", "team/one"]);
        let output = command.args(flags).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{}", text(&output));
        assert!(text(&output).contains("--author-team"));
        assert!(text(&output).contains("--all-authors"));
    }
    assert!(fixture.calls().is_empty());
}

#[test]
fn pr_approve_e2e_honors_rate_limits_and_rechecks_before_retrying_a_write() {
    let fixture = Fixture::new(json!({}));
    let api = PullRequestApi::new("rate_partial");
    let result = approval_result(api.command(&fixture, &["team/two"]).output().unwrap(), 0);
    assert_eq!(result["results"][0]["status"], "approved");
    let requests = api.requests();
    assert!(!requests.iter().any(|(method, _)| method == "EARLY"));
    let posts: Vec<_> = requests
        .iter()
        .enumerate()
        .filter_map(|(index, (method, _))| (method == "POST").then_some(index))
        .collect();
    assert_eq!(posts.len(), 2);
    let between = &requests[posts[0] + 1..posts[1]];
    assert!(between
        .iter()
        .any(|(_, path)| path.ends_with("/8/activity")));
    assert!(between.iter().any(|(_, path)| path.ends_with("/8")));
}

#[test]
fn pr_approve_e2e_stops_on_a_retry_after_beyond_the_wait_budget() {
    let fixture = Fixture::new(json!({}));
    let api = PullRequestApi::new("rate_long");
    let result = approval_result(api.command(&fixture, &["team/two"]).output().unwrap(), 1);
    assert!(
        result["error"].as_str().unwrap().contains("rate limit"),
        "{result}"
    );
    assert_eq!(
        api.requests().len(),
        2,
        "identity and one rate-limited listing"
    );
    assert!(api.posts().is_empty());
}

#[test]
fn pr_approve_e2e_overlaps_independent_verification_reads() {
    let fixture = Fixture::new(json!({}));
    let api = PullRequestApi::new("overlap");
    let result = approval_result(
        api.command(&fixture, &["team/one", "--dry-run"])
            .output()
            .unwrap(),
        0,
    );
    assert_eq!(result["results"][0]["status"], "would_approve");
    assert_eq!(result["results"][1]["status"], "already_approved");
    assert!(api.posts().is_empty());
}

#[test]
fn pr_approve_e2e_uses_fresh_state_when_a_rate_limited_write_was_committed() {
    let fixture = Fixture::new(json!({}));
    let api = PullRequestApi::new("rate_after_commit");
    let result = approval_result(api.command(&fixture, &["team/two"]).output().unwrap(), 0);
    assert_eq!(result["results"][0]["status"], "previously_approved");
    assert_eq!(
        api.posts(),
        ["/2.0/repositories/team/two/pullrequests/8/approve"]
    );
    assert!(!api.requests().iter().any(|(method, _)| method == "EARLY"));
}

#[test]
fn pr_approve_e2e_overlaps_repository_discovery() {
    let fixture = Fixture::new(json!({}));
    let api = PullRequestApi::new("discovery_overlap");
    let result = approval_result(
        api.command(&fixture, &["team/one", "team/two", "--dry-run"])
            .output()
            .unwrap(),
        0,
    );
    assert_eq!(result["results"][0]["repository"], "team/one");
    assert_eq!(
        result["results"].as_array().unwrap().last().unwrap()["repository"],
        "team/two"
    );
    assert!(api.posts().is_empty());
}

#[test]
fn pr_approve_e2e_recovers_expired_oauth_and_rechecks_the_rejected_write() {
    let fixture = Fixture::new(json!({"bb_rotate_during_approval":true}));
    let api = PullRequestApi::new("auth_expiry");
    let result = approval_result(api.command(&fixture, &["team/two"]).output().unwrap(), 0);
    assert_eq!(result["results"][0]["status"], "approved");
    let requests = api.requests();
    let posts: Vec<_> = requests
        .iter()
        .enumerate()
        .filter_map(|(index, (method, _))| (method == "POST").then_some(index))
        .collect();
    assert_eq!(posts.len(), 2);
    let between = &requests[posts[0] + 1..posts[1]];
    assert!(between.iter().any(|(_, path)| path == "/2.0/user"));
    assert!(between
        .iter()
        .any(|(_, path)| path.ends_with("/8/activity")));
    assert!(between.iter().any(|(_, path)| path.ends_with("/8")));
    assert_eq!(
        fixture
            .calls()
            .iter()
            .filter(|call| call[1] == json!(["auth", "token", "--account", "office"]))
            .count(),
        2
    );
}

#[test]
fn pr_approve_e2e_stops_if_oauth_cannot_verify_the_original_identity() {
    for (mode, rotate, reason) in [
        ("identity_change", true, "different Bitbucket identity"),
        ("unchanged_token", false, "did not provide a new token"),
    ] {
        let fixture = Fixture::new(json!({"bb_rotate_during_approval":rotate}));
        let api = PullRequestApi::new(mode);
        let result = approval_result(api.command(&fixture, &["team/two"]).output().unwrap(), 1);
        assert!(
            result["error"].as_str().unwrap().contains(reason),
            "{result}"
        );
        assert_eq!(
            api.posts(),
            ["/2.0/repositories/team/two/pullrequests/8/approve"]
        );
    }
}

#[test]
fn pr_approve_e2e_coalesces_expiry_recovery_across_workers() {
    let fixture = Fixture::new(json!({"bb_rotate_during_approval":true}));
    let api = PullRequestApi::new("concurrent_expiry");
    let result = approval_result(
        api.command(&fixture, &["team/one", "--dry-run"])
            .output()
            .unwrap(),
        0,
    );
    assert_eq!(result["results"][0]["status"], "would_approve");
    assert_eq!(result["results"][1]["status"], "already_approved");
    assert_eq!(
        fixture
            .calls()
            .iter()
            .filter(|call| call[1] == json!(["auth", "token", "--account", "office"]))
            .count(),
        2,
        "one startup acquisition and one shared renewal"
    );
    assert!(api.posts().is_empty());
}

#[test]
fn pr_approve_e2e_reports_a_compact_human_summary_and_actionable_errors() {
    let fixture = Fixture::new(json!({}));
    let api = PullRequestApi::new("partial");
    let output = api
        .invocation(
            &fixture,
            &["pull-request", "approve"],
            &["team/one", "team/two"],
        )
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert!(
        stdout.starts_with(
            "Approval incomplete · 1 approved · 2 prior approvals · 2 skipped · 2 failed · "
        ),
        "{stdout}"
    );
    assert!(stderr.contains("Discovering pull requests…"));
    assert!(stderr.contains("Checking 7 pull requests…"));
    assert!(stderr.contains("workctl: team/one #1: Approval could not be verified"));
    assert!(stderr.contains("workctl: team/one #6: Bitbucket API returned HTTP 503"));
    assert!(!stderr.contains("Checking team/"));
    assert!(!text(&output).contains(SECRET));
}
