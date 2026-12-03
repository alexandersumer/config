//! Read-only Bitbucket evidence for factory workers.
use super::{check_curl, print_review_request, repository, valid_slug, Client, API};
use crate::{presentation, runtime};
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Debug, clap::Args)]
pub(crate) struct Options {
    /// Maximum pages per collection. A result stopped at this budget is partial.
    #[arg(long, global = true, default_value_t = 5, value_parser = clap::value_parser!(u16).range(1..=20))]
    max_pages: u16,
    /// Allow silent OAuth refresh without browser login
    #[arg(long, global = true)]
    non_interactive: bool,
    #[command(subcommand)]
    command: Read,
}

#[derive(Debug, clap::Subcommand)]
enum Read {
    /// Identify the active Bitbucket account
    Identity,
    /// List the authenticated user's open PRs in one workspace, including queued PRs
    Mine {
        #[arg(value_parser = workspace)]
        workspace: String,
    },
    /// List open PRs in one repository
    Open {
        #[arg(value_parser = repository)]
        repository: String,
    },
    /// Read a specific PR in any state or one of its evidence collections
    Show {
        #[arg(value_parser = print_review_request::pull_request)]
        pull_request: print_review_request::Reference,
        #[arg(long, value_enum)]
        section: Option<Section>,
    },
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum Section {
    Activity,
    Checks,
    Comments,
    Tasks,
}

impl Section {
    fn path(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Checks => "mergeability/checks",
            Self::Comments => "comments",
            Self::Tasks => "tasks",
        }
    }
}

fn workspace(value: &str) -> Result<String, String> {
    if !valid_slug(value) {
        return Err("expected a Bitbucket workspace slug".into());
    }
    Ok(value.to_ascii_lowercase())
}

const OPEN_QUERY: &str = concat!(
    "state=OPEN&pagelen=50&fields=next,values.id,values.title,values.state,values.draft,",
    "values.queued,values.updated_on,values.author,values.source.commit.hash,",
    "values.destination.repository.full_name,values.links.html.href"
);

fn collection(
    client: &Client,
    endpoint: &str,
    query: &str,
    max_pages: u16,
    mut include: impl FnMut(&Value) -> Result<bool, String>,
) -> (Value, u8) {
    let mut items = Vec::new();
    let coverage = client.bounded_page(endpoint, query, max_pages.into(), |item: Value| {
        if include(&item)? {
            items.push(item);
        }
        Ok(false)
    });
    match coverage {
        Ok(false) => (json!({"status": "complete", "items": items}), 0),
        otherwise => {
            let status = if items.is_empty() && otherwise.is_err() {
                "failed"
            } else {
                "partial"
            };
            let error = otherwise
                .err()
                .unwrap_or_else(|| "Bitbucket page budget reached".into());
            (json!({"status": status, "items": items, "error": error}), 1)
        }
    }
}

fn open_pr(
    item: &Value,
    in_scope: impl FnOnce(&str) -> bool,
    owner: Option<&str>,
) -> Result<Option<(String, u64)>, String> {
    let invalid = || "Bitbucket returned an invalid or out-of-scope PR reference".to_owned();
    let repo = item
        .pointer("/destination/repository/full_name")
        .and_then(Value::as_str)
        .filter(|repo| in_scope(repo))
        .ok_or_else(invalid)?;
    let id = item["id"]
        .as_u64()
        .filter(|id| *id > 0)
        .ok_or_else(invalid)?;
    let state = item["state"].as_str().ok_or_else(invalid)?;
    let matches_owner = match owner {
        Some(uuid) => item["author"]["uuid"].as_str().ok_or_else(invalid)? == uuid,
        None => true,
    };
    Ok((state == "OPEN" && matches_owner).then(|| (repo.to_ascii_lowercase(), id)))
}

fn read(options: Options) -> Result<(Value, u8), String> {
    let _signals =
        runtime::Signals::install().map_err(|_| "Cannot install cancellation handlers")?;
    check_curl()?;
    let client = Client::connect(options.non_interactive, false)?;
    let owner = client
        .owner
        .as_deref()
        .expect("verified Bitbucket identity");
    let max_pages = options.max_pages;
    Ok(match options.command {
        Read::Identity => (json!({"uuid": owner, "account_id": client.account_id}), 0),
        Read::Mine { workspace } => {
            let uuid = owner.trim_matches(['{', '}']);
            let endpoint = format!("{API}/workspaces/{workspace}/pullrequests/%7B{uuid}%7D");
            let mut seen = BTreeSet::new();
            collection(&client, &endpoint, OPEN_QUERY, max_pages, |item| {
                let key = open_pr(
                    item,
                    |repo| {
                        repository(repo).is_ok()
                            && repo
                                .split_once('/')
                                .is_some_and(|(slug, _)| slug.eq_ignore_ascii_case(&workspace))
                    },
                    Some(owner),
                )?;
                Ok(key.is_some_and(|key| seen.insert(key)))
            })
        }
        Read::Open { repository } => {
            let endpoint = format!("{API}/repositories/{repository}/pullrequests");
            let query = format!("{OPEN_QUERY}&sort=-updated_on");
            let mut seen = BTreeSet::new();
            collection(&client, &endpoint, &query, max_pages, |item| {
                let key = open_pr(item, |repo| repo.eq_ignore_ascii_case(&repository), None)?;
                Ok(key.is_some_and(|key| seen.insert(key)))
            })
        }
        Read::Show {
            pull_request,
            section,
        } => {
            let repo = pull_request.repository;
            let id = pull_request.id;
            let endpoint = format!("{API}/repositories/{repo}/pullrequests/{id}");
            if let Some(section) = section {
                collection(
                    &client,
                    &format!("{endpoint}/{}", section.path()),
                    "pagelen=50",
                    max_pages,
                    |_| Ok(true),
                )
            } else {
                let result: Value = client.request(&endpoint)?;
                if result["id"].as_u64() != Some(id) || !result["state"].is_string() {
                    return Err("Bitbucket returned a different or invalid pull request".into());
                }
                (result, 0)
            }
        }
    })
}

pub(crate) fn run(options: Options) -> u8 {
    let (mut result, code) = match read(options) {
        Ok(result) => result,
        Err(error) => (json!({"status": "failed", "error": error}), 1),
    };
    if runtime::interrupted() {
        return 130;
    }
    result["schema_version"] = json!(1);
    let output = presentation::json(&result);
    if output == 0 {
        code
    } else {
        output
    }
}
