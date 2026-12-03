//! Factory recovery and coverage through the public workctl entry point.
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Factory(tempfile::TempDir);

impl Factory {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn invoke(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_workctl"))
            .args(["--json", "factory", "--workspace"])
            .arg(self.path())
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, args: &[&str]) -> Value {
        let output = self.invoke(args);
        assert!(
            output.status.success(),
            "{args:?}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn fail(&self, args: &[&str], message: &str) {
        let output = self.invoke(args);
        assert!(!output.status.success(), "{args:?} should fail");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            result["error"].as_str().unwrap().contains(message),
            "{result}"
        );
    }

    fn start(&self, lane: &str) -> String {
        self.run(&["begin", lane])["run"].to_string()
    }

    fn claim(&self, resource: &str) -> String {
        self.run(&["claim", resource, "worker-a"])["claim"]
            .as_str()
            .unwrap()
            .into()
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(
            self.path()
                .join(".artifacts/software-factory/state.sqlite3"),
        )
        .unwrap()
    }
}

fn lane<'a>(report: &'a Value, key: &str) -> &'a Value {
    report["lanes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["lane"] == key)
        .unwrap()
}

#[test]
fn starting_a_merge_run_delivers_current_policy_to_its_worker() {
    let factory = Factory::new();
    for lane in ["merge-bitbucket", "merge-github"] {
        let run = factory.run(&["begin", lane]);
        assert_eq!(run["lane"], lane);
        let policy = run["merge_policy"]
            .as_str()
            .expect("merge policy at run start");
        assert!(
            policy.contains("Merge or queue ready PRs as soon as their current head is verified")
        );
        assert!(policy.contains("Retain provider-valid approvals"));
        assert!(policy.contains("explicit merge hold"));
        assert!(policy.contains("a concrete prerequisite to merging"));
        assert!(policy.contains("inspect resolved tasks too"));
        assert!(policy.contains("leave queued merges and running checks due"));
        assert!(policy.contains("list --owner merge-bitbucket --capability pr-task --due"));
        assert!(policy.contains("recheck mergeability in the same pass"));
        assert!(policy.contains("Only the named actor clears a manual hold"));
    }
    assert!(factory.run(&["begin", "resume"])["merge_policy"].is_null());
}

#[test]
fn rejecting_invalid_task_keys_keeps_unreachable_work_out_of_the_queue() {
    let factory = Factory::new();
    let mut record = [
        "put",
        "pr:bitbucket/workspace/repository/12ask:34",
        "--repo",
        "workspace/repository",
        "--source",
        "explicit",
        "--owner",
        "merge-bitbucket",
        "--capability",
        "pr-task",
        "--state",
        "waiting",
        "--due",
        "1",
        "--criterion",
        "Predecessor is merged",
        "--next-action",
        "Read the predecessor state",
        "--evidence",
        "Provider task 34",
    ];
    factory.fail(&record, "PR_ID:task:TASK_ID");
    record[1] = "pr:bitbucket/workspace/elsewhere/12:task:34";
    factory.fail(&record, "matching repository");
    record[1] = "pr:bitbucket/workspace/repository/12:task:0";
    factory.fail(&record, "PR_ID:task:TASK_ID");
    assert!(factory.run(&["list", "--capability", "pr-task"])["items"]
        .as_array()
        .unwrap()
        .is_empty());
    record[1] = "pr:bitbucket/workspace/repository/12:task:34:2026-12-02T00:00:00Z";
    assert_eq!(factory.run(&record)["key"], record[1]);
    let legacy = "pr:bitbucket/workspace/repository/12ask:34";
    factory
        .db()
        .execute(
            "UPDATE work SET key=?1 WHERE key=?2",
            rusqlite::params![legacy, record[1]],
        )
        .unwrap();
    record[1] = legacy;
    record[11] = "canceled";
    assert_eq!(factory.run(&record)["state"], "canceled");
}

#[test]
fn a_completed_pr_task_stays_due_until_provider_readback() {
    let factory = Factory::new();
    let pr = "pr:bitbucket/workspace/repository/12";
    let task = format!("{pr}:task:34");
    let merge = format!("{pr}:merge");
    let record_task = |key, capability, state, evidence| {
        factory.run(&[
            "put",
            key,
            "--repo",
            "workspace/repository",
            "--source",
            "explicit",
            "--owner",
            "merge-bitbucket",
            "--capability",
            capability,
            "--state",
            state,
            "--due",
            "1",
            "--criterion",
            "Published head passes the task's check",
            "--next-action",
            "Resolve task 34 after proof",
            "--evidence",
            evidence,
        ])
    };
    record_task(&task, "pr-task", "waiting", "Provider task 34");
    record_task(&merge, "merge", "waiting", "Provider PR 12");
    let due = || {
        factory.run(&[
            "list",
            "--owner",
            "merge-bitbucket",
            "--capability",
            "pr-task",
            "--due",
        ])
    };
    assert_eq!(due()["items"].as_array().unwrap().len(), 1);
    assert_eq!(due()["items"][0]["key"], task);

    let claim = factory.claim(pr);
    let prepare = |claim, observed| {
        [
            "prepare",
            claim,
            "task",
            "--expected",
            "verified-head",
            "--observed",
            observed,
            "--intent",
            "Resolve native task 34 after verifying the check",
        ]
    };
    factory.fail(&prepare(&claim, "new-head"), "provider head differs");
    let github = factory.claim("pr:github/owner/repository/12");
    factory.fail(
        &prepare(&github, "verified-head"),
        "needs a Bitbucket PR claim",
    );
    let receipt = factory.run(&prepare(&claim, "verified-head"))["receipt"].to_string();
    factory.fail(&["claim", pr, "next-worker"], "reconcile receipt");
    assert_eq!(due()["items"][0]["key"], task);

    let proof = "Provider task 34 is RESOLVED";
    factory.run(&["resolve", &receipt, "applied", "--evidence", proof]);
    record_task(&task, "pr-task", "verified", proof);
    assert!(due()["items"].as_array().unwrap().is_empty());
    assert_eq!(
        factory.run(&["list", "--owner", "merge-bitbucket", "--due"])["items"][0]["key"],
        merge
    );
}

#[test]
fn watchdog_marks_lanes_overdue_after_two_scheduled_intervals() {
    for (key, cadence) in [
        ("merge-bitbucket", 10 * 60),
        ("merge-github", 10 * 60),
        ("review", 30 * 60),
        ("cleanup", 2 * 60 * 60),
    ] {
        let factory = Factory::new();
        let run = factory.start(key);
        factory.run(&[
            "finish",
            &run,
            "complete",
            "--scanned",
            "0",
            "--eligible",
            "0",
        ]);
        let db = factory.db();
        for (elapsed, expected) in [(2 * cadence - 60, "healthy"), (2 * cadence, "overdue")] {
            db.execute(
                "UPDATE runs SET started=unixepoch()-?1,ended=unixepoch()-?1 WHERE id=?2",
                rusqlite::params![elapsed, run],
            )
            .unwrap();
            let report = factory.run(&["watchdog", "tick"]);
            assert_eq!(lane(&report, key)["cadence_seconds"], cadence, "{key}");
            assert_eq!(lane(&report, key)["state"], expected, "{key}");
        }
    }
}

#[test]
fn required_ci_repair_stays_visible_until_work_starts_and_provider_checks_pass() {
    let factory = Factory::new();
    let pr = "pr:bitbucket/workspace/repository/12";
    let key = format!("{pr}:ci");
    let from = "aa0123456789";
    let to = "bb0123456789";
    let observe = |state, head| {
        factory.run(&[
            "observe-ci",
            pr,
            state,
            "--source-sha",
            head,
            "--evidence",
            "Required PR build checked at the live source head",
        ])
    };
    let items = || factory.run(&["list", "--pr", pr, "--repairs"])["items"][0].clone();
    let put = |state, owner, extra: &[&str]| {
        let mut args = vec![
            "put",
            &key,
            "--repo",
            "workspace/repository",
            "--source",
            "explicit",
            "--criterion",
            "Required builds pass",
            "--owner",
            owner,
            "--next-action",
            "Recheck the failed required build",
            "--capability",
            "Required CI repair",
            "--due",
            "0",
            "--state",
            state,
            "--evidence",
            "Failed required Bitbucket build 123",
        ];
        args.extend(extra);
        factory.run(&args)
    };

    assert!(observe("clear", from)["state"].is_null());
    assert_eq!(observe("failed", from)["state"], "ready");
    let detected = items()["repair_detected_at"].clone();
    assert!(detected.is_number());
    let chat = "chat:local/unavailable-repair-owner";
    put("waiting", chat, &["--signal", "The next hosted build"]);
    assert_eq!(items()["signal"], from);
    assert_eq!(observe("failed", from)["state"], "waiting");
    assert_eq!(factory.run(&["status"])["overdue"][0]["key"], key);
    assert_eq!(factory.run(&["status"])["overdue"][0]["owner"], chat);
    assert!(items()["repair_started_at"].is_null());
    factory
        .db()
        .execute(
            "UPDATE work SET repair_detected_at=1,due=9999999999 WHERE key=?1",
            [&key],
        )
        .unwrap();
    assert_eq!(factory.run(&["status"])["overdue"][0]["key"], key);
    let detected = items()["repair_detected_at"].clone();

    put(
        "blocked",
        "merge-bitbucket",
        &[
            "--dependency",
            "Alex must authorize this source branch push",
        ],
    );
    assert_eq!(factory.run(&["status"])["overdue"], json!([]));
    let retry_args = |claim: &str, head: &str| {
        [
            "prepare",
            claim,
            "ci-retry",
            "--expected",
            head,
            "--observed",
            head,
            "--before",
            "pullrequests:main",
            "--intent",
            "Retry timed-out runner 123",
        ]
        .map(str::to_owned)
    };
    let retry = retry_args(&factory.claim(pr), from);
    let receipt = factory.run(&retry.iter().map(String::as_str).collect::<Vec<_>>());
    factory.run(&[
        "resolve",
        &receipt["receipt"].to_string(),
        "applied",
        "--evidence",
        "Hosted build 124 started",
    ]);
    let retry = retry_args(&factory.claim(pr), "aa0123456789bbbb");
    factory.fail(
        &retry.iter().map(String::as_str).collect::<Vec<_>>(),
        "already has a retry receipt",
    );
    put(
        "active",
        "merge-bitbucket",
        &[
            "--first-action",
            "Started retry 124 for confirmed runner loss",
        ],
    );
    put(
        "waiting",
        "merge-bitbucket",
        &["--dependency", "Bitbucket pipeline 124 is running"],
    );
    assert!(items()["repair_started_at"].is_number());
    assert_eq!(
        items()["repair_start_evidence"],
        "Started retry 124 for confirmed runner loss"
    );
    assert_eq!(observe("failed", to)["state"], "ready");
    assert_eq!(items()["repair_detected_at"], detected);
    assert!(items()["repair_dependency"].is_null());
    factory.fail(
        &[
            "observe-ci",
            pr,
            "clear",
            "--source-sha",
            from,
            "--evidence",
            "A response from the previously observed revision",
        ],
        "different recorded head",
    );
    assert_eq!(
        factory.run(&[
            "observe-ci",
            pr,
            "clear",
            "--source-sha",
            "cc0123456789",
            "--previous-head",
            to,
            "--evidence",
            "All required builds passed on the fixed PR head",
        ])["state"],
        "verified"
    );
    assert!(items()["repair_verified_at"].is_number());
    assert_eq!(
        factory.run(&["list", "--repairs", "--due"])["items"],
        json!([])
    );
    assert_eq!(observe("failed", to)["state"], "ready");
    assert!(items()["repair_started_at"].is_null());
    assert!(items()["repair_verified_at"].is_null());
}

#[test]
fn only_provider_observation_settles_a_repair() {
    let factory = Factory::new();
    let pr = "pr:bitbucket/workspace/repository/12";
    let key = format!("{pr}:ci");
    let observe = |state| {
        factory.run(&[
            "observe-ci",
            pr,
            state,
            "--source-sha",
            "aa0123456789",
            "--evidence",
            "Required Bitbucket build checked at the current head",
        ])
    };
    observe("failed");
    for state in ["verified", "canceled"] {
        factory.fail(
            &[
                "put",
                &key,
                "--repo",
                "workspace/repository",
                "--source",
                "explicit",
                "--criterion",
                "Required builds pass",
                "--owner",
                "merge-bitbucket",
                "--next-action",
                "None",
                "--capability",
                "Required CI repair",
                "--due",
                "0",
                "--state",
                state,
                "--evidence",
                "Chat marked the repair complete",
            ],
            "must be settled with observe-ci or observe-conflict",
        );
    }
    factory
        .db()
        .execute(
            "UPDATE work SET state='verified',signal='old chat metadata' WHERE key=?1",
            [&key],
        )
        .unwrap();
    assert_eq!(observe("clear")["state"], "verified");
    let item = &factory.run(&["list", "--pr", pr, "--repairs"])["items"][0];
    assert_eq!(item["signal"], "aa0123456789");
    assert!(item["repair_verified_at"].is_number());
}

#[test]
fn an_existing_conflict_survives_the_repair_progress_upgrade() {
    use std::fs::{DirBuilder, OpenOptions};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    let factory = Factory::new();
    let dir = factory.path().join(".artifacts/software-factory");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap();
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dir.join("state.sqlite3"))
        .unwrap();
    let db = factory.db();
    db.execute_batch(include_str!("../src/factory/schema.sql"))
        .unwrap();
    db.execute_batch("PRAGMA user_version=1;
        INSERT INTO installed VALUES (1);
        INSERT INTO work(key,repo,source,criterion,owner,next_action,capability,due,state,evidence,admitted,updated,signal)
        VALUES('pr:bitbucket/workspace/repository/12:conflict','workspace/repository','explicit','Fix conflict',
          'merge-bitbucket','Recover Git access','Git repair',0,'blocked','SSH failure',0,1,'aa0123456789/bb0123456789');"
    ).unwrap();
    drop(db);

    let overdue = factory.run(&["status"]);
    assert_eq!(overdue["overdue"][0]["next_action"], "Recover Git access");
    assert_eq!(
        factory.run(&[
            "observe-conflict",
            "pr:bitbucket/workspace/repository/12",
            "conflicting",
            "--source-sha",
            "aa0123456789",
            "--target-sha",
            "bb0123456789",
            "--evidence",
            "Current provider conflict",
        ])["state"],
        "blocked"
    );
    let item = &factory.run(&["list", "--repairs"])["items"][0];
    assert_eq!(item["evidence"], "SSH failure");
    assert!(item["repair_detected_at"].is_number());
}

#[test]
fn a_destination_change_reopens_conflict_repair_without_releasing_the_merge_hold() {
    let factory = Factory::new();
    let pr = "pr:bitbucket/workspace/repository/12";
    let merge = format!("{pr}:merge");
    let conflict = format!("{pr}:conflict");
    let src = "aa0123456789";
    let dst = "bb0123456789";
    let observe = |status, source, target| {
        factory.run(&[
            "observe-conflict",
            pr,
            status,
            "--source-sha",
            source,
            "--target-sha",
            target,
            "--evidence",
            "Fresh provider mergeability on the observed source and target",
        ])
    };
    let put = |key, state, owner, action, evidence| {
        factory.run(&[
            "put",
            key,
            "--repo",
            "workspace/repository",
            "--source",
            "explicit",
            "--criterion",
            "Verify terminal outcome",
            "--owner",
            owner,
            "--next-action",
            action,
            "--capability",
            "provider readback",
            "--due",
            "0",
            "--state",
            state,
            "--evidence",
            evidence,
        ])
    };

    put(
        &merge,
        "waiting",
        "human",
        "Merge manually",
        "Unresolved provider hold",
    );
    assert_eq!(observe("clear", src, dst)["state"], Value::Null);
    assert_eq!(
        observe("conflicting", src, "cc0123456789")["state"],
        "ready"
    );
    let due = factory.run(&["list", "--conflicts", "--due"]);
    assert_eq!(due["items"][0]["key"], conflict);
    assert_eq!(due["items"][0]["owner"], "merge-bitbucket");
    assert_eq!(due["items"].as_array().unwrap().len(), 1);

    put(
        &conflict,
        "blocked",
        "merge-bitbucket",
        "Recheck Git access",
        "SSH failed",
    );
    assert_eq!(
        observe("conflicting", src, "cc0123456789")["state"],
        "blocked"
    );
    assert_eq!(
        factory.run(&["list", "--conflicts", "--due"])["items"][0]["evidence"],
        "SSH failed"
    );
    assert_eq!(
        observe("clear", "dd0123456789", "cc0123456789")["state"],
        "verified"
    );
    assert!(factory.run(&["list", "--conflicts", "--due"])["items"]
        .as_array()
        .unwrap()
        .is_empty());

    assert_eq!(
        observe("conflicting", "dd0123456789", "ee0123456789")["state"],
        "ready"
    );
    let items = factory.run(&["list"]);
    let hold = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["key"] == merge)
        .unwrap();
    assert_eq!(hold["state"], "waiting");
    assert_eq!(hold["owner"], "human");
    assert_eq!(hold["next_action"], "Merge manually");
    assert_eq!(hold["evidence"], "Unresolved provider hold");
}

#[test]
fn intake_and_robustness_join_the_watchdog_when_they_start() {
    for (key, cadence) in [("intake", 60 * 60), ("robustness", 900)] {
        let factory = Factory::new();
        let initial = factory.run(&["status"]);
        assert!(initial["lanes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["lane"] != key));

        let db = factory.db();
        db.execute("UPDATE installed SET at=unixepoch()-86400", [])
            .unwrap();
        let first = factory.start(key);
        let report = factory.run(&["watchdog", "tick"]);
        assert_eq!(lane(&report, key)["state"], "running");
        assert_eq!(lane(&report, key)["cadence_seconds"], cadence);

        db.execute(
            "UPDATE runs SET started=unixepoch()-?1 WHERE id=?2",
            rusqlite::params![2 * cadence, first],
        )
        .unwrap();
        let retry = factory.start(key);
        let report = factory.run(&["watchdog", "tick"]);
        assert_eq!(lane(&report, key)["state"], "overdue");
        assert!(report["alerts"]
            .as_array()
            .unwrap()
            .contains(&Value::from(format!("{key}: overdue"))));

        factory.run(&[
            "finish",
            &retry,
            "complete",
            "--scanned",
            "0",
            "--eligible",
            "0",
        ]);
        let report = factory.run(&["watchdog", "tick"]);
        assert_eq!(lane(&report, key)["state"], "healthy");
        assert_eq!(lane(&report, key)["coverage"], "complete");
    }
}

#[test]
fn ongoing_partial_coverage_and_a_missed_schedule_have_distinct_health() {
    let factory = Factory::new();
    let run = factory.start("review");
    factory.run(&[
        "finish",
        &run,
        "partial",
        "--scanned",
        "12",
        "--detail",
        "Repository ownership unresolved",
    ]);
    factory
        .db()
        .execute("UPDATE installed SET at=unixepoch()-7200", [])
        .unwrap();

    let active = factory.run(&["watchdog", "tick"]);
    let review = lane(&active, "review");
    assert_eq!(review["state"], "degraded");
    assert_eq!(review["coverage"], "partial");
    assert!(review["last_complete"].is_null());
    assert_eq!(review["last_finished"], review["ended"]);

    factory
        .db()
        .execute(
            "UPDATE runs SET started=unixepoch()-3600,ended=unixepoch()-3600 WHERE lane='review'",
            [],
        )
        .unwrap();
    let unresolved = factory.start("review");
    factory
        .db()
        .execute(
            "UPDATE runs SET started=unixepoch()-25000 WHERE id=?1",
            [&unresolved],
        )
        .unwrap();
    let independent = factory.start("merge-github");
    factory.run(&[
        "finish",
        &independent,
        "complete",
        "--scanned",
        "1",
        "--eligible",
        "0",
    ]);

    let stale = factory.run(&["watchdog", "tick"]);
    assert_eq!(lane(&stale, "review")["state"], "overdue");
    assert_eq!(lane(&stale, "merge-github")["state"], "healthy");
}

#[test]
fn a_failed_queue_does_not_hide_an_independent_healthy_empty_queue() {
    let factory = Factory::new();
    let bb = factory.start("merge-bitbucket");
    let gh = factory.start("merge-github");
    factory.fail(&["finish", &gh, "complete"], "scanned and eligible");
    factory.run(&["finish", &bb, "failed", "--detail", "Bitbucket HTTP 401"]);
    factory.run(&[
        "finish",
        &gh,
        "complete",
        "--scanned",
        "0",
        "--eligible",
        "0",
    ]);
    // A retry being in flight must not hide the last failed scan.
    factory.start("merge-bitbucket");
    factory
        .db()
        .execute("UPDATE installed SET at=unixepoch()-4000", [])
        .unwrap();
    let report = factory.run(&["watchdog", "tick"]);
    assert_eq!(lane(&report, "merge-bitbucket")["coverage"], "failed");
    assert_eq!(lane(&report, "merge-github")["state"], "healthy");
    assert_eq!(lane(&report, "review")["state"], "overdue");
    let retry = factory.start("merge-bitbucket");
    factory.run(&[
        "finish",
        &retry,
        "complete",
        "--scanned",
        "3",
        "--eligible",
        "1",
    ]);
    assert_eq!(
        lane(&factory.run(&["status"]), "merge-bitbucket")["state"],
        "healthy"
    );
}

#[test]
fn competing_writes_and_a_lost_response_reconcile_before_retry() {
    let factory = Factory::new();
    let resource = "pr:bitbucket/atlassian/alta/123";
    let success_count = std::thread::scope(|scope| {
        let first = scope.spawn(|| factory.invoke(&["claim", resource, "worker-a"]));
        let second = scope.spawn(|| factory.invoke(&["claim", resource, "worker-b"]));
        [first.join().unwrap(), second.join().unwrap()]
            .into_iter()
            .filter(|output| output.status.success())
            .map(|output| serde_json::from_slice::<Value>(&output.stdout).unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(success_count.len(), 1);
    let token = success_count[0]["claim"].as_str().unwrap();
    factory.fail(
        &[
            "prepare",
            token,
            "merge",
            "--expected",
            "head-a",
            "--observed",
            "head-b",
            "--intent",
            "Merge a head that changed after review",
        ],
        "provider head differs",
    );
    let receipt = factory.run(&[
        "prepare",
        token,
        "merge",
        "--expected",
        "head-a",
        "--observed",
        "head-a",
        "--intent",
        "Merge the reviewed head",
    ])["receipt"]
        .to_string();
    let idle_claim = factory.claim("chat:local/expired");
    // A provider-side effect happened, then the worker lost its response and expired.
    let provider = factory.path().join("provider-merge");
    std::fs::write(&provider, "MERGED head-a").unwrap();
    factory
        .db()
        .execute("UPDATE claims SET expires=0", [])
        .unwrap();
    let run = factory.start("merge-bitbucket");
    factory.run(&[
        "finish",
        &run,
        "complete",
        "--scanned",
        "1",
        "--eligible",
        "0",
    ]);
    factory.fail(&["release", &idle_claim], "claim missing");
    assert_eq!(
        factory
            .db()
            .query_row(
                "SELECT count(*) FROM claims WHERE token=?1",
                [token],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    factory.fail(&["claim", resource, "recovery"], "reconcile receipt");
    let pending = factory.run(&["pending", "--resource", resource]);
    assert_eq!(pending["receipts"][0]["expected"], "head-a");
    let confirmed = std::fs::read_to_string(provider).unwrap();
    factory.run(&["resolve", &receipt, "applied", "--evidence", &confirmed]);
    factory.run(&["resolve", &receipt, "applied", "--evidence", &confirmed]);
    factory.fail(
        &["resolve", &receipt, "absent", "--evidence", "other"],
        "cannot transition",
    );
    assert!(factory.run(&["pending"])["receipts"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn settling_merge_preserves_the_acceptance_handoff_across_retries() {
    let factory = Factory::new();
    let merge = "pr:bitbucket/workspace/repository/12:merge";
    let runtime = "pr:bitbucket/workspace/repository/12:runtime";
    let put = |key, state, owner, action, evidence| {
        factory.run(&[
            "put",
            key,
            "--repo",
            "workspace/repository",
            "--source",
            "explicit",
            "--criterion",
            "Verify terminal outcome",
            "--owner",
            owner,
            "--next-action",
            action,
            "--capability",
            "provider readback",
            "--due",
            "0",
            "--state",
            state,
            "--evidence",
            evidence,
        ])
    };
    let source_sha = "aa01234567890123456789012345678901234567bb";
    let merge_sha = "bb01234567890123456789012345678901234567aa";
    let settle = [
        "settle-merge",
        merge,
        "--acceptance",
        runtime,
        "--source-sha",
        source_sha,
        "--merge-sha",
        merge_sha,
        "--evidence",
        "provider confirmed both revisions",
    ];

    put(
        merge,
        "waiting",
        "merge-bitbucket",
        "Read terminal merge",
        "PR 12",
    );
    factory.fail(&settle, "record the acceptance check");
    let waiting = factory.run(&["list", "--due"]);
    assert_eq!(waiting["items"][0]["state"], "waiting");

    let other_runtime = "pr:bitbucket/workspace/repository/13:runtime";
    put(
        other_runtime,
        "active",
        "rollout",
        "Verify PR 13",
        "PR 13 evidence",
    );
    let mut wrong_pr = settle;
    wrong_pr[3] = other_runtime;
    factory.fail(&wrong_pr, "must belong to the same pull request");
    let after_mismatch = factory.run(&["list", "--due"]);
    assert_eq!(after_mismatch["items"][0]["key"], other_runtime);
    assert!(after_mismatch["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["key"] == merge && row["state"] == "waiting" && row["evidence"] == "PR 12"));
    assert!(after_mismatch["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["key"] == other_runtime && row["evidence"] == "PR 13 evidence"));
    let one_pr = factory.run(&["list", "--pr", "pr:bitbucket/workspace/repository/12"]);
    assert_eq!(one_pr["items"].as_array().unwrap().len(), 1);
    assert_eq!(one_pr["items"][0]["key"], merge);
    put(
        other_runtime,
        "canceled",
        "rollout",
        "No further action",
        "Fixture complete",
    );

    put(
        runtime,
        "active",
        "rollout",
        "Verify the serving revision",
        "Existing rollout evidence",
    );
    let resource = "pr:bitbucket/workspace/repository/12";
    let claim = factory.claim(resource);
    let receipt = factory.run(&[
        "prepare",
        &claim,
        "merge",
        "--expected",
        source_sha,
        "--observed",
        source_sha,
        "--intent",
        "Submit the recorded PR to the merge queue",
    ])["receipt"]
        .to_string();
    factory.run(&[
        "resolve",
        &receipt,
        "applied",
        "--evidence",
        "Provider confirmed queued",
    ]);
    assert_eq!(
        factory.run(&["list", "--due"])["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let readback = factory.run(&settle);
    assert_eq!(readback["state"], "verified");
    assert_eq!(factory.run(&settle), readback);

    let current = factory.run(&["list"]);
    let items = current["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    let merge_check = items.iter().find(|item| item["key"] == merge).unwrap();
    let acceptance = items.iter().find(|item| item["key"] == runtime).unwrap();
    assert_eq!(merge_check["state"], "verified");
    assert_eq!(acceptance["state"], "active");
    assert_eq!(acceptance["owner"], "rollout");
    assert_eq!(acceptance["next_action"], "Verify the serving revision");
    let evidence = acceptance["evidence"].as_str().unwrap();
    assert!(evidence.ends_with("Existing rollout evidence"));
    assert_eq!(evidence.matches(merge_sha).count(), 1);

    let mut mismatched = settle;
    mismatched[7] = "abcdef123456789012345678901234567890abcd";
    factory.fail(&mismatched, "already verified with different evidence");

    let docs_only = "pr:bitbucket/workspace/repository/13:merge";
    put(
        docs_only,
        "waiting",
        "merge-bitbucket",
        "Read terminal merge",
        "PR 13",
    );
    let doc_proof = [
        "settle-merge",
        docs_only,
        "--release-at-merge",
        "--source-sha",
        source_sha,
        "--merge-sha",
        merge_sha,
        "--evidence",
        "provider confirmed the documentation merge",
    ];
    assert_eq!(factory.run(&doc_proof)["state"], "verified");
    assert!(factory.run(&doc_proof)["acceptance"].is_null());

    let queued_merge = "pr:bitbucket/workspace/repository/14:merge";
    let rollout_check = "pr:bitbucket/workspace/repository/14:runtime";
    put(
        queued_merge,
        "waiting",
        "merge-bitbucket",
        "Read merge",
        "PR 14",
    );
    put(
        rollout_check,
        "waiting",
        "rollout",
        "Verify release",
        "Await PR 14",
    );
    let future_due = i64::MAX;
    factory
        .db()
        .execute(
            "UPDATE work SET due=?2 WHERE key=?1",
            rusqlite::params![rollout_check, future_due],
        )
        .unwrap();
    let warm_handoff = [
        "settle-merge",
        queued_merge,
        "--acceptance",
        rollout_check,
        "--source-sha",
        source_sha,
        "--merge-sha",
        merge_sha,
        "--evidence",
        "Provider readback of PR 14",
    ];
    factory.run(&warm_handoff);
    let due_checks = [
        "list",
        "--pr",
        "pr:bitbucket/workspace/repository/14",
        "--due",
    ];
    assert_eq!(factory.run(&due_checks)["items"][0]["key"], rollout_check);
    factory
        .db()
        .execute(
            "UPDATE work SET due=?2 WHERE key=?1",
            rusqlite::params![rollout_check, future_due],
        )
        .unwrap();
    factory.run(&warm_handoff);
    assert_eq!(factory.run(&due_checks)["items"], serde_json::json!([]));
}

#[test]
fn dispatch_receipt_links_the_assigned_work_and_both_turns() {
    let factory = Factory::new();
    let chat = "chat:local/project";
    let key = "project:publish";
    factory.run(&[
        "put",
        key,
        "--repo",
        "workspace/repository",
        "--source",
        "explicit",
        "--criterion",
        "Publish the verified change",
        "--owner",
        chat,
        "--next-action",
        "Push the tested commit",
        "--capability",
        "Git",
        "--due",
        "0",
        "--state",
        "active",
        "--evidence",
        "Targeted tests passed",
    ]);
    let claim = factory.claim(chat);
    let mut prepare = [
        "prepare",
        &claim,
        "dispatch",
        "--expected",
        "previous-turn",
        "--work",
        "other-work",
        "--intent",
        "Resume the exact next action",
    ];
    factory.fail(&prepare, "assigned to the claimed chat");
    prepare[6] = key;
    let handoff = factory.run(&prepare);
    let message = handoff["message"]
        .as_str()
        .expect("scoped dispatch message");
    assert!(message.contains("$drive-to-completion"));
    assert!(message.contains("Factory criterion: project:publish"));
    assert!(message.contains("Repository: workspace/repository"));
    assert!(message.contains("Outcome to verify: Publish the verified change"));
    assert!(message.contains("Action for this turn: Resume the exact next action"));
    assert!(message.contains("Recorded evidence: Targeted tests passed"));
    let receipt = handoff["receipt"].to_string();
    factory.fail(&["release", &claim], "has an unresolved write");
    let args = [
        "resolve",
        &receipt,
        "applied",
        "--evidence",
        "New turn visible",
    ];
    factory.fail(&args, "record the destination turn");
    let mut confirmed = args.to_vec();
    confirmed.extend(["--destination-turn", "delivery-turn"]);
    assert_eq!(factory.run(&confirmed)["result"], "applied");
    assert_eq!(factory.run(&confirmed)["changed"], false);
    let next_claim = factory.claim(chat);
    assert_eq!(factory.run(&["release", &claim])["released"], true);
    assert_eq!(factory.run(&["release", &next_claim])["released"], true);
    factory.fail(&["release", "unknown-claim"], "claim missing");
    let last = confirmed.len() - 1;
    confirmed[last] = "different-turn";
    factory.fail(&confirmed, "destination turn must confirm");

    assert!(factory.run(&["pending", "--resource", chat])["receipts"]
        .as_array()
        .unwrap()
        .is_empty());
    let history = factory.run(&["receipts", chat, "--action", "dispatch"]);
    let dispatch = &history["receipts"][0];
    assert_eq!(dispatch["expected"], "previous-turn");
    assert_eq!(dispatch["prior"], "delivery-turn");
    assert_eq!(dispatch["target"], key);
    let due = factory.run(&["list", "--owner-prefix", "chat:", "--due"]);
    assert_eq!(due["items"][0]["key"], key);
    assert_eq!(due["items"][0]["state"], "active");
    let other = factory.run(&["list", "--owner-prefix", "resume", "--due"]);
    assert!(other["items"].as_array().unwrap().is_empty());
}

#[test]
fn prepare_rechecks_claim_expiry_after_waiting_for_the_write_lock() {
    let factory = Factory::new();
    let resource = "chat:host/1";
    let claim = factory.run(&["claim", resource, "worker-a", "--seconds", "2"]);
    let token = claim["claim"].as_str().unwrap();
    let expires = Duration::from_secs(claim["expires"].as_u64().unwrap());
    let mut db = factory.db();
    let lock = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();

    std::thread::scope(|scope| {
        let prepare = scope.spawn(|| {
            factory.invoke(&[
                "prepare",
                token,
                "dispatch",
                "--expected",
                "turn-a",
                "--intent",
                "Resume the project chat",
            ])
        });
        let remaining = expires.saturating_sub(UNIX_EPOCH.elapsed().unwrap());
        std::thread::sleep(remaining);
        lock.commit().unwrap();
        let output = prepare.join().unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!output.status.success(), "{result}");
        assert_eq!(result["error"], "claim missing or expired");
    });
    assert_eq!(factory.run(&["pending"])["receipts"], serde_json::json!([]));
}

#[test]
fn rollout_stays_recoverable_after_write_readback_until_observation_or_restore() {
    let factory = Factory::new();
    let deadline = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 60)
        .to_string();
    let prod = factory.claim("switcheroo:alta-service/prod-east/flag/cohort");
    let prepare = |token| {
        [
            "prepare",
            token,
            "rollout",
            "--expected",
            "rev-1",
            "--intent",
            "Restore on synthetic failure",
            "--before",
            "disabled",
            "--after",
            "enabled",
            "--approval",
            "approved-1",
            "--deadline",
            &deadline,
        ]
    };
    factory.fail(&prepare(&prod), "outside the scheduled ALTA staging scope");
    let resource = "switcheroo:alta-service/stg-east/flag/qa-tenant";
    let token = factory.claim(resource);
    let id = factory.run(&prepare(&token))["receipt"].clone();
    let receipt = id.to_string();
    let db = factory.db();
    db.execute("UPDATE receipts SET prepared=unixepoch()-7200", [])
        .unwrap();
    assert_eq!(factory.run(&["status"])["unsettled"][0]["id"], id);

    factory.run(&[
        "resolve",
        &receipt,
        "applied",
        "--evidence",
        "revision rev-1 reads enabled",
    ]);
    assert_eq!(factory.run(&["status"])["unsettled"], serde_json::json!([]));
    db.execute("UPDATE receipts SET deadline=unixepoch()", [])
        .unwrap();
    assert_eq!(factory.run(&["status"])["unsettled"][0]["id"], id);

    factory
        .db()
        .execute("UPDATE claims SET expires=0", [])
        .unwrap();
    factory.fail(&["claim", resource, "another-stage"], "reconcile receipt");
    let pending = factory.run(&["pending", "--resource", resource]);
    assert_eq!(pending["receipts"][0]["result"], "observing");
    assert_eq!(pending["receipts"][0]["prior"], "disabled");
    factory.fail(
        &["resolve", &receipt, "reverted", "--evidence", "readback"],
        "cannot transition",
    );
    factory.run(&[
        "resolve",
        &receipt,
        "reverting",
        "--evidence",
        "rollback signal exceeded",
    ]);
    factory.run(&[
        "resolve",
        &receipt,
        "reverted",
        "--evidence",
        "verified disabled",
    ]);
    factory.claim(resource);
}

#[test]
fn unattended_intake_requires_policy_measurement_and_capacity() {
    let factory = Factory::new();
    let candidate = |key| {
        vec![
            "admit",
            key,
            "--repo",
            "atlassian/alta",
            "--source",
            "ci",
            "--criterion",
            "CI rejects the bad behavior",
            "--owner",
            "resume",
            "--next-action",
            "Reproduce the regression",
            "--capability",
            "bitbucket",
            "--due",
            "0",
            "--state",
            "candidate",
            "--evidence",
            "build 123 reproduced on the repository default branch",
        ]
    };
    let measurement = [
        "--baseline",
        "normal and failing calls reproduced on main",
        "--signal",
        "failure result at the public entry point by result class",
        "--decision",
        "bad behavior fails before the fix and succeeds after it",
    ];
    assert_eq!(factory.run(&candidate("ci:one"))["decision"], "observe");
    let saved_candidates = || {
        factory.run(&[
            "list",
            "--owner",
            "resume",
            "--due",
            "--admission-candidates",
        ])
    };
    assert_eq!(saved_candidates()["items"], json!([]));
    factory.fail(
        &[
            "policy",
            "atlassian/alta",
            "enabled",
            "--sources",
            "slack,confluence",
        ],
        "supply context only",
    );
    factory.run(&["policy", "atlassian/alta", "enabled", "--sources", "ci"]);
    assert_eq!(
        factory.run(&candidate("ci:one"))["decision"],
        "needs-measurement"
    );
    let uncorroborated = [candidate("ci:one"), measurement.to_vec()].concat();
    assert_eq!(
        factory.run(&uncorroborated)["decision"],
        "needs-corroboration"
    );
    let justification = [
        "--impact",
        "A regression blocks normal changes from merging",
        "--corroboration",
        "Same failure verified on the provider default branch",
    ];
    let first = [uncorroborated, justification.to_vec()].concat();
    assert_eq!(factory.run(&first)["decision"], "admitted");
    assert_eq!(factory.run(&first)["decision"], "existing");
    let second = [
        candidate("ci:two"),
        measurement.to_vec(),
        justification.to_vec(),
    ]
    .concat();
    assert_eq!(factory.run(&second)["decision"], "at-capacity");
    let mut waiting = candidate("ci:one");
    waiting[0] = "put";
    waiting[17] = "waiting";
    assert_eq!(factory.run(&waiting)["state"], "waiting");
    assert_eq!(factory.run(&second)["decision"], "admitted");
    assert_eq!(factory.run(&first)["state"], "waiting");

    let third = [
        candidate("ci:three"),
        measurement.to_vec(),
        justification.to_vec(),
    ]
    .concat();
    assert_eq!(factory.run(&third)["decision"], "at-capacity");
    assert_eq!(saved_candidates()["items"], json!([]));
    let mut other_repo = candidate("ci:ams");
    other_repo[0] = "put";
    other_repo[3] = "atlassian/agent-memory-service";
    factory.run(&other_repo);
    factory.run(&[
        "policy",
        "atlassian/agent-memory-service",
        "enabled",
        "--sources",
        "ci",
    ]);
    assert_eq!(saved_candidates()["items"][0]["key"], "ci:ams");
    factory.run(&[
        "policy",
        "atlassian/agent-memory-service",
        "observe",
        "--sources",
        "ci",
    ]);

    let mut blocked = candidate("ci:two");
    blocked[0] = "put";
    blocked[17] = "blocked";
    assert_eq!(factory.run(&blocked)["state"], "blocked");
    let mut future = candidate("ci:future");
    future[0] = "put";
    future[15] = "4102444800";
    factory.run(&future);
    let mut other_source = candidate("jira:one");
    other_source[5] = "jira";
    assert_eq!(factory.run(&other_source)["decision"], "observe");
    let available = saved_candidates();
    assert_eq!(available["items"].as_array().unwrap().len(), 1);
    assert_eq!(available["items"][0]["key"], "ci:three");
    assert_eq!(available["items"][0]["baseline"], measurement[1]);

    let mut stale = candidate("ci:three");
    stale[0] = "put";
    stale[17] = "canceled";
    assert_eq!(factory.run(&stale)["state"], "canceled");
    assert_eq!(factory.run(&third)["state"], "canceled");
    assert_eq!(saved_candidates()["items"], json!([]));
}

#[test]
fn watchdog_configuration_is_scoped_to_the_given_workspace() {
    let factory = Factory::new();
    let definition = factory.run(&["watchdog", "plist"]);
    let plist = definition["plist"].as_str().unwrap();
    assert!(plist.contains(factory.path().canonicalize().unwrap().to_str().unwrap()));
    assert!(plist.contains("StartInterval"));
    assert!(plist.contains("<string>--notify</string>"));
    assert!(!factory.path().join(".artifacts").exists());
}
