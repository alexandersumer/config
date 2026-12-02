//! Select approval requests from the same Bitbucket checks the merge driver uses.

use super::{append_pull_request, authored, Batch, Client, Details, Reference, API};
use crate::auth::process;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

#[derive(Deserialize, PartialEq)]
struct Snapshot {
    #[serde(flatten)]
    details: Details,
    author: User,
    source: Revision,
    destination: Revision,
    description: String,
    reviewers: Vec<User>,
    participants: Vec<Value>,
}

#[derive(Deserialize, PartialEq)]
struct User {
    uuid: String,
}

#[derive(Deserialize, PartialEq)]
struct Revision {
    commit: Commit,
}

#[derive(Deserialize, PartialEq)]
struct Commit {
    hash: String,
}

#[derive(Deserialize)]
struct DefaultReviewer {
    user: User,
}

#[derive(Deserialize)]
struct Check {
    #[serde(rename = "type")]
    category: String,
    status: String,
    required: bool,
    blocking: bool,
    check: Option<Definition>,
    observed: Option<Value>,
}

#[derive(Deserialize)]
struct Definition {
    kind: Option<String>,
}

#[derive(PartialEq)]
enum Approval {
    Any,
    DefaultReviewer,
}

enum Unverified {
    Read(String),
    RateLimited,
}

impl From<String> for Unverified {
    fn from(error: String) -> Self {
        Self::Read(error)
    }
}

fn snapshot(client: &Client, reference: &Reference) -> Result<Snapshot, String> {
    let Reference { repository, id } = reference;
    let snapshot: Snapshot = client.request(&format!(
        "{API}/repositories/{repository}/pullrequests/{id}?fields=id,title,state,queued,draft,description,author.uuid,source.commit.hash,destination.commit.hash,reviewers.uuid,participants.user.uuid,participants.approved,participants.state"
    ))?;
    if snapshot.details.id != *id {
        return Err("Bitbucket returned a different pull request ID".into());
    }
    if snapshot.source.commit.hash.is_empty() || snapshot.destination.commit.hash.is_empty() {
        return Err("Bitbucket did not identify both revisions".into());
    }
    Ok(snapshot)
}

fn merge_checks(client: &Client, reference: &Reference) -> Result<Vec<Check>, Unverified> {
    let mut command = Command::new("twg");
    command
        .args(["bb", "prs", "mergeability"])
        .arg(reference.id.to_string())
        .args([
            "--repo",
            &reference.repository,
            "--mode",
            "user",
            "-o",
            "json",
            "--output-summary",
            "none",
        ])
        .env("TWG_AGENT_DEFAULTS", "0");
    let output = process::capture(&client.session, "Bitbucket merge checks", command, 30, None)?;
    if output.code != 0 {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("429 Too Many Requests") || stderr.contains("HTTP status: 429") {
            return Err(Unverified::RateLimited);
        }
        return Err(Unverified::Read(format!(
            "TWG could not read Bitbucket merge checks (exit {})",
            output.code
        )));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|_| Unverified::Read("TWG returned invalid Bitbucket merge checks".into()))
}

fn missing_approval(checks: &[Check]) -> Option<Approval> {
    let mut approval = None;
    let mut mergeable = false;
    let mut successful_build = false;
    for check in checks {
        let kind = check.check.as_ref().and_then(|value| value.kind.as_deref());
        if check.status == "PASSED" && !check.blocking {
            mergeable |= check.category == "git_mergeability_check";
            successful_build |= check.required
                && kind == Some("minimum_successful_builds")
                && check.observed.as_ref().is_some_and(|observed| {
                    observed["successful_build_count"]
                        .as_u64()
                        .is_some_and(|count| count > 0)
                });
            continue;
        }
        // Keep a failed or running build out even if this repository makes it advisory.
        if check.category == "standard_merge_check"
            && matches!(kind, Some("failed_builds" | "in_progress_builds"))
        {
            return None;
        }
        if !check.blocking
            && (!check.required
                || check.category == "custom_on_merge_check" && check.status == "PENDING")
        {
            continue;
        }
        if check.category != "standard_merge_check"
            || check.status != "FAILED"
            || !check.required
            || !check.blocking
        {
            return None;
        }
        match kind {
            Some("minimum_default_reviewer_approvals") => {
                approval = Some(Approval::DefaultReviewer)
            }
            Some("minimum_approvals") => {
                approval.get_or_insert(Approval::Any);
            }
            _ => return None,
        }
    }
    if mergeable && successful_build {
        approval
    } else {
        None
    }
}

fn eligible_title(
    client: &Client,
    reference: &Reference,
    defaults: &mut BTreeMap<String, BTreeSet<String>>,
) -> Result<Option<String>, Unverified> {
    let before = snapshot(client, reference)?;
    if before.details.state != "OPEN"
        || before.details.draft
        || before.details.queued
        || Some(before.author.uuid.as_str()) != client.owner.as_deref()
        || before.description.lines().any(|line| {
            line.trim_start_matches([' ', '\t', '*', '_', '#'])
                .to_ascii_lowercase()
                .starts_with("merge hold")
        })
    {
        return Ok(None);
    }
    if !before.reviewers.iter().any(|user| user != &before.author) {
        return Err("no reviewer is assigned".to_owned().into());
    }
    let Some(approval) = missing_approval(&merge_checks(client, reference)?) else {
        return Ok(None);
    };
    if approval == Approval::DefaultReviewer {
        let repository = &reference.repository;
        if !defaults.contains_key(repository) {
            let mut reviewers = BTreeSet::new();
            client.any_page(
                &format!("{API}/repositories/{repository}/effective-default-reviewers"),
                "pagelen=50&fields=next,values.user.uuid",
                |reviewer: DefaultReviewer| {
                    reviewers.insert(reviewer.user.uuid);
                    Ok(false)
                },
            )?;
            defaults.insert(repository.clone(), reviewers);
        }
        if !before
            .reviewers
            .iter()
            .any(|user| user != &before.author && defaults[repository].contains(&user.uuid))
        {
            return Err("no effective default reviewer is assigned"
                .to_owned()
                .into());
        }
    }
    let after = snapshot(client, reference)?;
    if before != after {
        return Err("PR changed while checking readiness".to_owned().into());
    }
    Ok(Some(after.details.title))
}

pub(super) fn batch(client: &Client, mut references: Vec<Reference>) -> Result<Batch, String> {
    if references.is_empty() {
        references = authored(client)?
            .into_iter()
            .map(|(reference, _)| reference)
            .collect();
    }
    let mut message = String::new();
    let mut warnings = Vec::new();
    let mut seen = BTreeSet::new();
    let mut defaults = BTreeMap::new();
    let mut rate_limited = false;
    for reference in references {
        if !seen.insert(reference.clone()) {
            continue;
        }
        let result = if rate_limited {
            Err(Unverified::RateLimited)
        } else {
            eligible_title(client, &reference, &mut defaults)
        };
        let error = match result {
            Ok(Some(title)) => append_pull_request(&mut message, &reference, &title).err(),
            Ok(None) => None,
            Err(Unverified::Read(error)) => Some(error),
            Err(Unverified::RateLimited) => {
                rate_limited = true;
                Some("Bitbucket merge checks were rate limited".into())
            }
        };
        if let Some(error) = error {
            warnings.push(format!(
                "{}#{}: {error}",
                reference.repository, reference.id
            ));
        }
    }
    Ok(Batch {
        message: (!message.is_empty()).then(|| {
            format!(
                "Could an eligible reviewer please approve these? Required CI is green.{message}"
            )
        }),
        warnings,
    })
}
