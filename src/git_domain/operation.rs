//! One operation, used by every selected primary checkout.
use super::git::{self, FetchIo, Git};
use super::status::{Checkout, Status};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::fd::FromRawFd;
use std::os::unix::{
    ffi::{OsStrExt, OsStringExt},
    fs::MetadataExt,
};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

struct Operation {
    git: Git,
    status: Status,
    status_path: PathBuf,
}
struct PromisorRemote {
    name: String,
    redirect: Option<String>,
}

impl Operation {
    fn stage(&mut self, stage: &'static str) -> Result<(), String> {
        self.status.stage = stage.into();
        self.status.write(&self.status_path)?;
        println!("Stage: {stage}");
        Ok(())
    }
    fn verify_head(&self, local_ref: &str, oid: &str) -> Result<(), String> {
        let actual_ref = self.git.optional(&["symbolic-ref", "--quiet", "HEAD"])?;
        if !actual_ref.is_some_and(|actual| {
            actual.strip_suffix(b"\n").unwrap_or(&actual) == local_ref.as_bytes()
        }) {
            return Err(
                "Target branch changed during hook or concurrent operation; refusing reset".into(),
            );
        }
        let actual = self.git.text(&["rev-parse", "HEAD"])?;
        if actual != oid {
            return Err(
                "Target branch tip changed during hook or concurrent operation; refusing reset"
                    .into(),
            );
        }
        Ok(())
    }
    fn clean(&self) -> Result<(), String> {
        let mut sparse_paths = Vec::new();
        let masked = |path: &[u8]| {
            format!(
                "Tracked path has assume-unchanged or skip-worktree set: {}; refusing reset",
                super::display(OsString::from_vec(path.to_vec()))
            )
        };
        let entries = self.git.call(&["ls-files", "-v", "-z"])?;
        for entry in entries.split(|b| *b == 0).filter(|entry| !entry.is_empty()) {
            let path = entry
                .get(2..)
                .filter(|path| !path.is_empty())
                .ok_or("Invalid Git index listing; refusing reset")?;
            if entry[0].is_ascii_lowercase() {
                return Err(masked(path));
            }
            if entry[0] == b'S' {
                let full = self.git.cwd.join(OsStr::from_bytes(path));
                if git::exists(&full)? {
                    return Err(masked(path));
                }
                sparse_paths.extend_from_slice(path);
                sparse_paths.push(0);
            }
        }
        if !sparse_paths.is_empty() {
            if self
                .git
                .optional(&["config", "--type=bool", "--get", "core.sparseCheckout"])?
                .as_deref()
                != Some(b"true\n")
            {
                return Err(masked(sparse_paths.split(|b| *b == 0).next().unwrap()));
            }
            let included = self.git.sparse_included(&sparse_paths)?;
            if !included.is_empty() {
                return Err(masked(included.split(|b| *b == 0).next().unwrap()));
            }
        }
        if !self
            .git
            .call(&[
                "--no-optional-locks",
                "status",
                "--porcelain=v1",
                "--untracked-files=no",
            ])?
            .is_empty()
        {
            return Err(format!(
                "Tracked changes or a dirty submodule: refusing reset; inspect with: git -C {} -c core.fsmonitor=false status --short --untracked-files=no",
                crate::presentation::shell_arg(self.git.cwd.as_os_str())
            ));
        }
        self.check_no_operation()
    }
    fn check_no_operation(&self) -> Result<(), String> {
        for marker in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "BISECT_LOG",
            "sequencer",
        ] {
            if git::exists(&self.git.metadata(marker))? {
                return Err(format!(
                    "Git operation in progress ({marker}): refusing reset"
                ));
            }
        }
        Ok(())
    }
    fn vacant_head(&self) -> Result<Option<String>, String> {
        if git::exists(&self.git.metadata("index"))? {
            return Ok(None);
        }
        let Some(head) =
            self.git
                .optional(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?
        else {
            return Ok(None);
        };
        let head = super::object_id(&git::reference_text(head)?)?;
        self.check_no_operation()?;
        if git::exists(&self.git.metadata("index.lock"))? {
            return Err("Git index is locked; refusing to initialize checkout".into());
        }
        for entry in fs::read_dir(&self.git.cwd).map_err(|e| e.to_string())? {
            if entry.map_err(|e| e.to_string())?.file_name() != ".git" {
                // A genuinely empty HEAD is already handled by normal reset checks.
                if self.git.call(&["ls-tree", "-z", &head])?.is_empty() {
                    return Ok(None);
                }
                return Err(
                    "Git index is missing and checkout contains local entries; refusing to initialize checkout"
                        .into(),
                );
            }
        }
        Ok(Some(head))
    }
    fn tree(&self, target: &str) -> Result<(), String> {
        self.clean()?;
        let ignore_case = filesystem_ignores_case(&self.git.cwd)?;
        let key = |path: &[u8]| {
            if ignore_case {
                String::from_utf8_lossy(path).to_lowercase().into_bytes()
            } else {
                path.to_vec()
            }
        };
        let tracked_bytes = self
            .git
            .call(&["ls-tree", "-r", "--name-only", "-z", target])?;
        let tracked_paths: Vec<_> = tracked_bytes
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(key)
            .collect();
        let tracked: BTreeSet<&[u8]> = tracked_paths.iter().map(Vec::as_slice).collect();
        // Git reports nothing inside a submodule as untracked, and a reset that
        // replaces the gitlink with a file or directory deletes whatever its
        // directory holds. Refuse while that directory has contents.
        for entry in self
            .git
            .call(&["ls-files", "--stage", "-z"])?
            .split(|b| *b == 0)
        {
            let Some(path) = entry
                .strip_prefix(b"160000 ")
                .and_then(|rest| rest.splitn(2, |b| *b == b'\t').nth(1))
            else {
                continue;
            };
            if !tree_collision(&tracked, &key(path)) {
                continue;
            }
            let still_a_submodule = self
                .git
                .call_os(&[
                    OsStr::new("--literal-pathspecs"),
                    OsStr::new("ls-tree"),
                    OsStr::new("-z"),
                    OsStr::new(target),
                    OsStr::new("--"),
                    OsStr::from_bytes(path),
                ])?
                .starts_with(b"160000 ");
            let populated = fs::read_dir(self.git.cwd.join(OsStr::from_bytes(path)))
                .is_ok_and(|mut entries| entries.next().is_some());
            if populated && !still_a_submodule {
                return Err(format!(
                    "Submodule contents would be replaced: {}",
                    super::display(OsString::from_vec(path.to_vec()))
                ));
            }
        }
        // Deliberately omit --exclude-standard: ignored paths need protection too.
        for entry in self
            .git
            .call(&["ls-files", "--others", "--directory", "-z"])?
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
        {
            if !tree_collision(&tracked, &key(entry)) {
                continue;
            }
            // --directory collapses an entire untracked directory to one entry.
            // Sharing a directory is safe; only overlapping contents collide.
            // Expand just this candidate, keeping unrelated caches inexpensive.
            // Git leaves nested repositories opaque and does not follow symlinks.
            let collision = if let Some(path) = entry.strip_suffix(b"/") {
                if tracked.contains(key(path).as_slice()) {
                    Some(entry.to_vec())
                } else {
                    let pathspec = OsString::from_vec([b":(literal)".as_slice(), path].concat());
                    self.git
                        .call_os(&[
                            OsStr::new("ls-files"),
                            OsStr::new("--others"),
                            OsStr::new("-z"),
                            OsStr::new("--"),
                            &pathspec,
                        ])?
                        .split(|b| *b == 0)
                        .find(|p| !p.is_empty() && tree_collision(&tracked, &key(p)))
                        .map(<[u8]>::to_vec)
                }
            } else {
                Some(entry.to_vec())
            };
            if let Some(path) = collision {
                return Err(format!(
                    "Untracked or ignored path would be overwritten: {}",
                    super::display(OsString::from_vec(path))
                ));
            }
        }
        Ok(())
    }
    fn check_target_refs(&self, targets: &[&str]) -> Result<(), String> {
        for target in targets {
            if self
                .git
                .optional(&["symbolic-ref", "--quiet", target])?
                .is_some()
            {
                return Err(format!(
                    "Target ref is symbolic: {target}; refusing to replace another branch"
                ));
            }
        }
        if self.git.text(&["rev-parse", "--show-ref-format"])? == "reftable" {
            return Ok(());
        }
        let refs = self.git.text(&["for-each-ref", "--format=%(refname)"])?;
        let alias = refs.lines().find(|name| {
            targets
                .iter()
                .any(|target| name != target && name.to_lowercase() == target.to_lowercase())
        });
        let Some(alias) = alias else {
            return Ok(());
        };
        let common = self.git.cwd.join(git::path_output(
            &self.git.call(&["rev-parse", "--git-common-dir"])?,
        ));
        if filesystem_ignores_case(&common)? {
            return Err(format!(
                "Target ref conflicts by case with {alias} on this filesystem; refusing reset without changing refs"
            ));
        }
        Ok(())
    }
    fn clear_fetch_head(&self) -> Result<(), String> {
        match fs::remove_file(self.git.metadata("FETCH_HEAD")) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Cannot clear previous FETCH_HEAD: {e}")),
        }
    }
    fn promisor_remotes(
        &self,
        target_remote: &str,
        target_redirect: Option<String>,
    ) -> Result<Vec<PromisorRemote>, String> {
        if self
            .git
            .optional(&[
                "config",
                "--get-regexp",
                "^(extensions\\.partialclone|remote\\..*\\.promisor)$",
            ])?
            .is_none()
        {
            return Ok(Vec::new());
        }
        let flags = self.git.optional(&[
            "config",
            "--type=bool",
            "--get-regexp",
            "^remote\\..*\\.promisor$",
        ])?;
        let flags = flags
            .map(git::reference_text)
            .transpose()?
            .unwrap_or_default();
        let legacy = self
            .git
            .optional(&["config", "--get", "extensions.partialClone"])?
            .map(git::reference_text)
            .transpose()?;
        let mut seen = BTreeSet::new();
        let mut names: Vec<_> = flags
            .lines()
            .filter_map(|line| {
                line.strip_prefix("remote.")
                    .and_then(|line| line.strip_suffix(".promisor true"))
            })
            .chain(legacy.as_deref())
            .filter(|name| seen.insert(*name))
            .collect();
        if let Some(index) = names.iter().position(|name| *name == target_remote) {
            let selected = names.remove(index);
            names.insert(0, selected);
        }
        let mut target_redirect = target_redirect;
        Ok(names
            .into_iter()
            .map(|name| PromisorRemote {
                name: name.to_owned(),
                redirect: if name == target_remote {
                    target_redirect.take()
                } else {
                    None
                },
            })
            .collect())
    }

    fn checkout_blobs(&self, trees: &[&str]) -> Result<Vec<u8>, String> {
        let sparse = self
            .git
            .optional(&["config", "--type=bool", "--get", "core.sparseCheckout"])?
            .as_deref()
            == Some(b"true\n");
        let mut paths = BTreeMap::<Vec<u8>, BTreeSet<String>>::new();
        for tree in trees {
            let listing = self.git.call(&["ls-tree", "-r", "-z", tree])?;
            for record in listing
                .split(|byte| *byte == 0)
                .filter(|record| !record.is_empty())
            {
                let (metadata, path) = record.split_at(
                    record
                        .iter()
                        .position(|b| *b == b'\t')
                        .ok_or("Invalid Git tree listing")?,
                );
                let metadata =
                    std::str::from_utf8(metadata).map_err(|_| "Invalid Git tree metadata")?;
                let (_, object) = metadata
                    .split_once(' ')
                    .ok_or("Invalid Git tree metadata")?;
                if let Some(oid) = object.strip_prefix("blob ") {
                    paths
                        .entry(path[1..].to_vec())
                        .or_default()
                        .insert(super::object_id(oid)?);
                }
            }
        }
        let included = if sparse {
            let rules: Vec<_> = paths
                .keys()
                .flat_map(|path| path.iter().copied().chain([0]))
                .collect();
            let included = self.git.sparse_included(&rules)?;
            Some(
                included
                    .split(|byte| *byte == 0)
                    .map(<[u8]>::to_vec)
                    .collect::<BTreeSet<_>>(),
            )
        } else {
            None
        };
        let objects: BTreeSet<_> = paths
            .into_iter()
            .filter(|(path, _)| {
                included
                    .as_ref()
                    .is_none_or(|included| included.contains(path))
                    || matches!(
                        path.rsplit(|byte| *byte == b'/').next(),
                        Some(b".gitattributes" | b".gitmodules")
                    )
            })
            .flat_map(|(_, objects)| objects)
            .collect();
        Ok(objects
            .into_iter()
            .flat_map(|oid| oid.into_bytes().into_iter().chain([b'\n']))
            .collect())
    }

    fn hydrate_checkout(
        &mut self,
        trees: &[&str],
        promisors: &mut [PromisorRemote],
        fetch_stderr: &fs::File,
    ) -> Result<(), String> {
        self.stage("fetch checkout objects")?;
        // One server can serve both trees in the common case. With multiple
        // servers the remote tip and old local tip may have different sources.
        if promisors.len() == 1 {
            return self.fetch_checkout_blobs(trees, promisors, fetch_stderr);
        }
        for tree in trees {
            self.fetch_checkout_blobs(&[*tree], promisors, fetch_stderr)?;
        }
        Ok(())
    }

    fn fetch_checkout_blobs(
        &self,
        trees: &[&str],
        promisors: &mut [PromisorRemote],
        fetch_stderr: &fs::File,
    ) -> Result<(), String> {
        let objects = self.checkout_blobs(trees)?;
        let mut missing = self.git.missing_blobs(&objects)?;
        let mut refusal = None;
        for promisor in promisors {
            if missing.is_empty() {
                return Ok(());
            }
            let name = &promisor.name;
            let url = self.git.text(&["remote", "get-url", name])?;
            match self.git.remote_call(
                name,
                &url,
                &mut promisor.redirect,
                &[
                    "-c",
                    "maintenance.auto=false",
                    "-c",
                    "gc.auto=0",
                    "-c",
                    "fetch.negotiationAlgorithm=noop",
                    "fetch",
                    "--progress",
                    "--no-write-fetch-head",
                    "--no-tags",
                    "--no-prune",
                    "--no-prune-tags",
                    "--no-recurse-submodules",
                    "--refmap=",
                    "--filter=blob:none",
                    "--stdin",
                    "--",
                    name,
                ],
                Some(FetchIo {
                    stderr: fetch_stderr,
                    input: Some(&missing),
                }),
                || Ok(()),
            ) {
                Ok(output) => print!("{}", git::redact(OsString::from_vec(output))),
                Err(error) if git::remote_access_error(&error) => {
                    return Err(format!(
                        "{error}\nVerify access to promisor remote {}.",
                        git::diagnostic(name)
                    ));
                }
                Err(error) if object_refused(&error, &missing) => refusal = Some(error),
                Err(error) => return Err(error),
            }
            missing = self.git.missing_blobs(&missing)?;
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(refusal.unwrap_or_else(|| {
                "Promisor fetch completed but required checkout objects are still missing".into()
            }))
        }
    }

    fn reset(
        &mut self,
        remote: &str,
        explicit: Option<&str>,
        hint: Option<&str>,
        fetch_stderr: &fs::File,
    ) -> Result<(), String> {
        self.stage("preflight")?;
        let vacant_head = self.vacant_head()?;
        if vacant_head.is_none() {
            self.clean()?;
        }
        if let Some(hint) = hint {
            super::object_id(hint)?;
            if !self.git.has_local_commit(hint) {
                return Err(
                    "Fetch negotiation tip could not be verified as a locally available commit"
                        .into(),
                );
            }
        }
        let url = self.git.call(&["remote", "get-url", remote])?;
        let url = OsString::from_vec(url.strip_suffix(b"\n").unwrap_or(&url).to_vec());
        let effective_url = url.to_str().unwrap_or_default();
        let remote_url = git::redact(&url);
        let mut redirect = None;
        println!("Remote: {}", super::display(&remote_url));
        let remote_error = |error: String| {
            if git::remote_access_error(&error) {
                format!("{error}\nRemote {remote} ({remote_url}) is missing or inaccessible with current credentials; verify its URL and access before retrying.")
            } else {
                error
            }
        };
        if let Some(branch) = explicit {
            self.git
                .call(&["check-ref-format", &format!("refs/heads/{branch}")])?;
        }
        self.stage("resolve remote target")?;
        let wanted = explicit.map(|b| format!("refs/heads/{b}"));
        let mut args = vec!["ls-remote", "--symref", remote, "HEAD"];
        if let Some(ref wanted) = wanted {
            args.push(wanted);
        }
        let advertised = git::reference_text(
            self.git
                .remote_call(remote, effective_url, &mut redirect, &args, None, || Ok(()))
                .map_err(remote_error)?,
        )?;
        let branch = match explicit {
            Some(branch) => branch.to_owned(),
            None => {
                let heads: Vec<_> = advertised
                    .lines()
                    .filter_map(|line| {
                        line.strip_prefix("ref: refs/heads/")
                            .and_then(|s| s.strip_suffix("\tHEAD"))
                    })
                    .collect();
                if heads.len() != 1 {
                    return Err("Remote HEAD does not identify one default branch".into());
                }
                heads[0].to_owned()
            }
        };
        if branch.starts_with('-') {
            return Err("Target branch starts with '-' and cannot be switched safely".into());
        }
        self.git
            .call(&["check-ref-format", &format!("refs/heads/{branch}")])?;
        let full = format!("refs/heads/{branch}");
        let advertised_ref = if explicit.is_some() {
            full.as_str()
        } else {
            "HEAD"
        };
        let oid = advertised
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .find(|(value, name)| !value.starts_with("ref:") && *name == advertised_ref)
            .map(|(oid, _)| oid.to_owned())
            .ok_or("Target branch is not advertised by the remote")?;
        let oid =
            super::object_id(&oid).map_err(|_| "Remote advertised an invalid commit object ID")?;
        let specs = self
            .git
            .text(&["config", "--get-all", &format!("remote.{remote}.fetch")])?;
        let destination = fetch_destination(&specs, &full)?;
        let local_ref = format!("refs/heads/{branch}");
        self.check_target_refs(&[&destination, &local_ref])?;
        self.status.target = Some(format!("{remote}/{branch} ({})", &oid[..oid.len().min(12)]));
        self.status.write(&self.status_path)?;
        println!("Target: {}", self.status.target.as_deref().unwrap());
        self.stage("fetch")?;
        // A prior fetch is not evidence for this attempt, even if Git exits zero
        // without writing FETCH_HEAD (for example through a wrapper).
        self.clear_fetch_head()?;
        let refspec = format!("+{full}:{destination}");
        let mut args = vec![
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
            "fetch",
            "--progress",
            "--atomic",
            "--write-fetch-head",
            "--no-tags",
            "--no-prune",
            "--no-prune-tags",
            "--no-recurse-submodules",
            "--refmap=",
        ];
        let tip = if let Some(hint) = hint {
            Some(hint)
        } else if self.git.text(&["rev-parse", "--is-shallow-repository"])? == "true"
            && self.git.has_local_commit(&oid)
        {
            Some(oid.as_str())
        } else {
            None
        };
        let tip_option = tip.map(|tip| format!("--negotiation-tip={tip}"));
        let previous_tip = if tip.is_some()
            && self
                .git
                .optional(&["show-ref", "--verify", "--quiet", &destination])?
                .is_some()
        {
            Some(format!("--negotiation-tip={destination}"))
        } else {
            None
        };
        if let (Some(tip), Some(option)) = (tip, tip_option.as_deref()) {
            println!("Fetch negotiation uses a locally available remote commit: {tip}");
            args.push(option);
            args.extend(previous_tip.as_deref());
        }
        args.extend([remote, &refspec]);
        let output = self
            .git
            .remote_call(
                remote,
                effective_url,
                &mut redirect,
                &args,
                Some(FetchIo {
                    stderr: fetch_stderr,
                    input: None,
                }),
                || self.clear_fetch_head(),
            )
            .map_err(remote_error)?;
        print!("{}", git::redact(OsString::from_vec(output)));
        // A stale preexisting tracking ref is not proof that this fetch included it.
        let fetch_head = fs::read(self.git.metadata("FETCH_HEAD"))
            .map_err(|e| format!("Cannot inspect FETCH_HEAD: {e}"))?;
        let oid = fetched_tip(&fetch_head, &branch)?;
        let fetched = self.git.text(&["rev-parse", "--verify", &destination])?;
        if fetched != oid {
            return Err(
                "Fetched tracking ref differs from FETCH_HEAD; refusing stale reset".into(),
            );
        }
        self.git
            .call(&["cat-file", "-e", &format!("{oid}^{{commit}}")])?;
        self.status.target = Some(format!("{remote}/{branch} ({})", &oid[..oid.len().min(12)]));
        self.status.write(&self.status_path)?;
        println!(
            "Verified target: {}",
            self.status.target.as_deref().unwrap()
        );
        let local_tip = || {
            self.git
                .optional(&["rev-parse", "--verify", "--quiet", &local_ref])?
                .map(git::reference_text)
                .transpose()
        };
        let old = local_tip()?;
        let mut promisors = self.promisor_remotes(remote, redirect)?;
        let partial = !promisors.is_empty();
        if partial {
            let mut trees = vec![oid.as_str()];
            trees.extend(old.as_deref().filter(|old| *old != oid));
            if let Some(head) = vacant_head.as_deref().filter(|head| !trees.contains(head)) {
                trees.push(head);
            }
            self.hydrate_checkout(&trees, &mut promisors, fetch_stderr)?;
            if self
                .git
                .optional(&["rev-parse", "--verify", "--quiet", &local_ref])?
                .map(git::reference_text)
                .transpose()?
                != old
            {
                return Err(
                    "Target branch tip changed while fetching checkout objects; refusing reset"
                        .into(),
                );
            }
        }
        let expected_checkout = || Checkout {
            local_ref: local_ref.clone(),
            oid: oid.clone(),
            upstream: destination.clone(),
        };
        if let Some(head) = vacant_head.as_deref() {
            if self.vacant_head()?.as_deref() != Some(head) {
                return Err("Vacant checkout changed during fetch; refusing initialization".into());
            }
            self.status.checkout = Some(expected_checkout());
            self.stage("initialize checkout")?;
            // Merging the identical tree into itself preserves a newly created
            // index and refuses worktree collisions even after the final probe.
            checkout_action(
                &self.git,
                partial,
                &[
                    "read-tree",
                    "-m",
                    "-u",
                    "--no-recurse-submodules",
                    head,
                    head,
                ],
            )?;
            if self.git.text(&["rev-parse", "--verify", "HEAD^{commit}"])? != head {
                return Err("HEAD changed during checkout initialization; refusing reset".into());
            }
            println!("Initialized vacant checkout at {head}");
        }
        self.stage("check trees and backup")?;
        self.tree(&oid)?;
        if let Some(old) = &old {
            self.tree(&local_ref)?;
            if old != &oid {
                let stamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(|e| e.to_string())?
                    .as_nanos();
                let backup = format!(
                    "refs/home-reset-backups/{stamp}-{}/{branch}",
                    std::process::id()
                );
                self.git
                    .call(&["update-ref", &backup, old, &"0".repeat(old.len())])?;
                self.status.backups.push(backup.clone());
                self.status.write(&self.status_path)?;
                println!("Backup: {backup}");
                println!(
                    "Recover with: {}",
                    super::output::recovery_command(&self.git.cwd, &backup)
                );
            }
        }
        self.status.checkout.get_or_insert_with(expected_checkout);
        self.stage("switch")?;
        if old.is_some() {
            checkout_action(
                &self.git,
                partial,
                &[
                    "switch",
                    "--no-recurse-submodules",
                    "--no-overwrite-ignore",
                    &branch,
                ],
            )?;
        } else {
            checkout_action(
                &self.git,
                partial,
                &[
                    "switch",
                    "--no-recurse-submodules",
                    "--no-overwrite-ignore",
                    "--no-track",
                    "--create",
                    &branch,
                    &oid,
                ],
            )?;
        }
        self.status.state = Some(format!("switched to {branch}"));
        self.status.write(&self.status_path)?;
        println!("State: switched to {branch}");
        self.stage("post-switch safety check")?;
        self.tree(&oid)?;
        self.verify_head(&local_ref, old.as_deref().unwrap_or(&oid))?;
        self.stage("set upstream")?;
        self.git.action(&[
            "branch",
            &format!("--set-upstream-to={destination}"),
            &branch,
        ])?;
        self.stage("reset")?;
        checkout_action(
            &self.git,
            partial,
            // Git checks filesystem aliases and refuses overwriting local files.
            &["reset", "--no-recurse-submodules", "--keep", &oid],
        )?;
        self.stage("post-reset verification")?;
        self.clean()?;
        self.verify_head(&local_ref, &oid)?;
        self.status.state = Some(format!("reset completed at {oid}"));
        self.status.write(&self.status_path)?;
        println!("State: reset completed at {oid}");
        Ok(())
    }
}

fn object_refused(error: &str, requested: &[u8]) -> bool {
    // Only a refusal for a requested OID justifies trying another promisor.
    // Transport and authentication errors keep their normal failure handling.
    error.lines().any(|line| {
        let Some((prefix, oid)) = line.trim_end().rsplit_once(' ') else {
            return false;
        };
        (prefix.ends_with("upload-pack: not our ref")
            || prefix.ends_with("Server does not allow request for unadvertised object"))
            && !oid.is_empty()
            && requested
                .split(|b| *b == b'\n')
                .any(|want| want == oid.as_bytes())
    })
}

fn checkout_action(git: &Git, local_only: bool, args: &[&str]) -> Result<(), String> {
    if local_only {
        let local: Vec<_> = ["--no-lazy-fetch"]
            .into_iter()
            .chain(args.iter().copied())
            .collect();
        git.action(&local)
    } else {
        git.action(args)
    }
}

pub(super) fn verify_checkout(
    path: &std::path::Path,
    common: &std::path::Path,
    expected: &Checkout,
) -> Result<(), String> {
    let git = Git::for_verification(path.to_path_buf())?;
    let actual_common = git
        .cwd
        .join(git::path_output(&git.call(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ])?))
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if actual_common != common {
        return Err("Git directory changed during reset".into());
    }
    let op = Operation {
        git,
        status: Status::default(),
        status_path: PathBuf::new(),
    };
    op.clean()?;
    op.verify_head(&expected.local_ref, &expected.oid)?;
    let upstream = op
        .git
        .text(&["rev-parse", "--symbolic-full-name", "@{upstream}"])?;
    if upstream != expected.upstream {
        return Err("Target upstream has not been verified".into());
    }
    op.verify_head(&expected.local_ref, &expected.oid)
}

fn filesystem_ignores_case(directory: &std::path::Path) -> Result<bool, String> {
    let probe = tempfile::Builder::new()
        .prefix(".workctl-case-")
        .tempfile_in(directory)
        .map_err(|e| e.to_string())?;
    let upper = probe.path().with_file_name(
        probe
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_uppercase(),
    );
    match fs::metadata(upper) {
        Ok(metadata) => {
            let original = probe.as_file().metadata().map_err(|e| e.to_string())?;
            Ok(metadata.dev() == original.dev() && metadata.ino() == original.ino())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

fn tree_collision(tracked: &BTreeSet<&[u8]>, entry: &[u8]) -> bool {
    let path = entry.strip_suffix(b"/").unwrap_or(entry);
    let prefix = [path, b"/"].concat();
    let parent_collision = path
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'/')
        .map(|(i, _)| &path[..i])
        .chain(std::iter::once(path))
        .any(|p| tracked.contains(p));
    parent_collision
        || tracked
            .range(prefix.as_slice()..)
            .next()
            .is_some_and(|p| p.starts_with(&prefix))
}

fn fetched_tip(fetch_head: &[u8], branch: &str) -> Result<String, String> {
    let text = std::str::from_utf8(fetch_head).map_err(|_| "Invalid FETCH_HEAD text")?;
    let mut lines = text.lines();
    let fields: Vec<_> = lines.next().unwrap_or_default().splitn(3, '\t').collect();
    if lines.next().is_some()
        || fields.len() != 3
        || !fields[2].starts_with(&format!("branch '{branch}' of "))
        || !matches!(fields[0].len(), 40 | 64)
        || !fields[0].bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(
            "FETCH_HEAD does not identify the selected branch; refusing stale reset".into(),
        );
    }
    Ok(fields[0].to_owned())
}

fn matches(pattern: &str, value: &str) -> Option<String> {
    match pattern.split_once('*') {
        Some((before, after)) => value
            .strip_prefix(before)?
            .strip_suffix(after)
            .map(str::to_owned),
        None if pattern == value => Some(String::new()),
        _ => None,
    }
}
fn fetch_destination(specs: &str, target: &str) -> Result<String, String> {
    let specs: Vec<_> = specs.lines().collect();
    if specs.iter().any(|s| {
        s.strip_prefix('^')
            .is_some_and(|s| matches(s, target).is_some())
    }) {
        return Err("Target branch is excluded by existing fetch configuration; configuration left unchanged".into());
    }
    let mut destinations = BTreeSet::new();
    for spec in specs {
        if spec.starts_with('^') {
            continue;
        }
        if let Some((source, dest)) = spec.trim_start_matches('+').split_once(':') {
            let fixed = dest.split('*').next().unwrap_or(dest);
            if dest.starts_with("refs/heads/")
                || (dest.contains('*') && "refs/heads/".starts_with(fixed))
            {
                return Err("Fetch mapping can replace local branches; refusing reset without changing configuration".into());
            }
            if let Some(middle) = matches(source, target) {
                let dest = dest.replace('*', &middle);
                // Do not follow a custom mapping into local branches or tags.
                if !dest.starts_with("refs/remotes/") {
                    return Err("Target fetch mapping does not use remote-tracking refs; configuration left unchanged".into());
                }
                destinations.insert(dest);
            }
        }
    }
    if destinations.len() != 1 {
        return Err("Target requires one unambiguous remote-tracking fetch mapping; configuration left unchanged".into());
    }
    Ok(destinations.into_iter().next().unwrap())
}

pub(super) fn worker(args: &[OsString]) -> u8 {
    let inherited_lock = std::env::var("RESET_TO_ORIGIN_WORKER_LOCK")
        .ok()
        .and_then(|v| v.parse::<i32>().ok());
    if !inherited_lock.is_some_and(|fd| fd > 2 && unsafe { libc::fcntl(fd, libc::F_GETFD) } != -1) {
        eprintln!("Internal workers require a supervisor-owned repository lock");
        return 2;
    }
    if args.len() != 3 {
        eprintln!("Invalid internal worker arguments");
        return 2;
    }
    let Some(remote) = args[0].to_str() else {
        return 2;
    };
    let Some(branch) = args[1].to_str() else {
        return 2;
    };
    let Some(hint) = args[2].to_str() else {
        return 2;
    };
    let cwd = match std::env::current_dir() {
        Ok(path) => path,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    // Adopt the inherited descriptor for the worker lifetime and validate that
    // it protects this primary checkout, not a caller-supplied arbitrary file.
    let lock = unsafe { fs::File::from_raw_fd(inherited_lock.unwrap()) };
    // Only this worker inherits coordination from the supervisor. Git hooks,
    // credential helpers and other detached descendants can outlive a reset;
    // letting them inherit it makes later operations spuriously report busy.
    // Set this before Git::new, which already launches a Git subprocess.
    if unsafe { libc::fcntl(inherited_lock.unwrap(), libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
        eprintln!(
            "Cannot isolate repository coordination lock: {}",
            std::io::Error::last_os_error()
        );
        return 1;
    }
    let Some(fetch_fd) = std::env::var("RESET_TO_ORIGIN_WORKER_FETCH_STDERR")
        .ok()
        .and_then(|value| value.parse::<i32>().ok())
        .filter(|&fd| fd > 2 && Some(fd) != inherited_lock)
    else {
        eprintln!("Internal workers require a supervisor-owned fetch output file");
        return 2;
    };
    if unsafe { libc::fcntl(fetch_fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
        eprintln!(
            "Cannot isolate fetch output file: {}",
            std::io::Error::last_os_error()
        );
        return 1;
    }
    let fetch_stderr = unsafe { fs::File::from_raw_fd(fetch_fd) };
    let git = match Git::new(cwd) {
        Ok(git) => git,
        Err(e) => {
            eprintln!("Error [preflight]: {e}");
            return 1;
        }
    };
    let matching = lock
        .metadata()
        .ok()
        .zip(fs::metadata(git.directory.join("repo-batch.lock")).ok())
        .is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino());
    if !matching {
        eprintln!("Internal worker lock does not protect this primary checkout");
        return 2;
    }
    let Some(status_path) = std::env::var_os("RESET_TO_ORIGIN_WORKER_STATUS") else {
        eprintln!("Internal workers require a supervisor-owned status path");
        return 2;
    };
    let mut op = Operation {
        git,
        status: Status {
            stage: "preflight".into(),
            ..Status::default()
        },
        status_path: PathBuf::from(status_path),
    };
    let result = op.reset(
        remote,
        if branch.is_empty() {
            None
        } else {
            Some(branch)
        },
        (!hint.is_empty()).then_some(hint),
        &fetch_stderr,
    );
    if let Err(error) = &result {
        let error = git::redact(error);
        eprintln!("Error [{}]: {error}", op.status.stage);
        op.status.error = Some(format!("Error [{}]: {error}", op.status.stage));
    }
    op.status.complete = true;
    if let Err(error) = op.status.write(&op.status_path) {
        eprintln!("{error}");
        return 1;
    }
    if result.is_ok() {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mappings_obey_exclusions_and_preserve_custom_destinations() {
        assert_eq!(
            fetch_destination("+refs/heads/*:refs/remotes/custom/*", "refs/heads/topic/x").unwrap(),
            "refs/remotes/custom/topic/x"
        );
        assert!(fetch_destination(
            "+refs/heads/*:refs/remotes/origin/*\n^refs/heads/topic/*",
            "refs/heads/topic/x"
        )
        .is_err());
        assert!(fetch_destination("+refs/heads/*:refs/heads/*", "refs/heads/main").is_err());
        assert!(fetch_destination(
            "+refs/heads/main:refs/remotes/a/main\n+refs/heads/main:refs/remotes/b/main",
            "refs/heads/main"
        )
        .is_err());
    }
}
