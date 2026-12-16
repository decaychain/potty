//! What GitLab and JIRA say about a work item: merge requests, pipelines, ticket status. These
//! are observed facts, fetched from the services and never taken from what an agent reported.
//!
//! Requests are made by running `curl`, so the terminal carries no HTTP or TLS stack and the
//! system's certificates and proxy settings apply. Secrets reach `curl` on its standard input,
//! never on a command line, and only ever go to the host they were configured for.
use crate::agent::{Link, LinkKind};
use crate::items::{Branch, Item, Stage};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

const MAX_CONFIG: u64 = 64 * 1024;
const MAX_BODY: usize = 4 * 1024 * 1024;
/// How long a result stays fresh: while its item has a live session, and otherwise.
const ACTIVE: Duration = Duration::from_secs(45);
const IDLE: Duration = Duration::from_secs(300);
/// A running pipeline is what the user is waiting for, so look again sooner.
const RUNNING: Duration = Duration::from_secs(20);

/// A credential. Deliberately not `Debug`-printable.
#[derive(Clone, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Secret(String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub gitlab: Vec<GitLab>,
    #[serde(default)]
    pub jira: Vec<Jira>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GitLab {
    /// As it appears in a repository's origin, e.g. `gitlab.example.com`.
    pub host: String,
    #[serde(default)]
    pub token: Option<Secret>,
    /// A shell command that prints the token, instead of keeping it in the file.
    #[serde(default)]
    pub token_command: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Jira {
    /// The site's base address, e.g. `https://jira.example.com`.
    pub url: String,
    /// Atlassian Cloud signs in with an account e-mail and an API token. Leave it out for a
    /// Data Center personal access token.
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub token: Option<Secret>,
    #[serde(default)]
    pub token_command: Option<String>,
    /// Project keys this site holds. Empty means any.
    #[serde(default)]
    pub projects: Vec<String>,
}

impl Config {
    /// `Ok(None)` when there is no file: the feature is simply not set up.
    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        let meta = match std::fs::metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if !meta.is_file() || meta.len() > MAX_CONFIG {
            return Err(io::Error::other("is not a small regular file"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.mode() & 0o077 != 0 {
                return Err(io::Error::other(
                    "holds credentials and must be readable by you only (chmod 600)",
                ));
            }
        }
        let mut config: Self = toml::from_str(&std::fs::read_to_string(path)?)
            .map_err(|e| io::Error::other(e.message().to_owned()))?;
        config.check().map_err(io::Error::other)?;
        Ok(Some(config))
    }

    fn check(&mut self) -> Result<(), String> {
        let one =
            |token: &Option<Secret>, command: &Option<String>, what: &str| match (token, command) {
                (Some(_), None) | (None, Some(_)) => Ok(()),
                _ => Err(format!("{what} needs either token or token_command")),
            };
        for gitlab in &mut self.gitlab {
            gitlab.host = gitlab.host.trim().to_ascii_lowercase();
            if gitlab.host.is_empty() || !gitlab.host.chars().all(host_char) {
                return Err("gitlab host must be a bare host name".into());
            }
            one(&gitlab.token, &gitlab.token_command, &gitlab.host)?;
        }
        for jira in &mut self.jira {
            jira.url = jira.url.trim().trim_end_matches('/').to_owned();
            let host = jira.url.strip_prefix("https://").unwrap_or_default();
            if host.is_empty() || !host.chars().all(|c| host_char(c) || c == '/' || c == ':') {
                return Err("jira url must be an https:// address".into());
            }
            one(&jira.token, &jira.token_command, &jira.url)?;
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.gitlab.is_empty() && self.jira.is_empty()
    }
}

fn host_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')
}

// ---- Transport -------------------------------------------------------------------------------

/// One GET. Holds credentials, so it is never printed.
pub struct Request {
    pub url: String,
    pub bearer: Option<Secret>,
    /// `user:password` for HTTP Basic authentication.
    pub basic: Option<Secret>,
}

pub struct Response {
    pub status: u16,
    pub body: String,
}

pub trait Transport: Send {
    fn get(&self, request: &Request) -> io::Result<Response>;
}

/// Runs the system's `curl`. It ignores `~/.curlrc`, never follows redirects (which could carry
/// a token to another host), and speaks only the listed protocols.
pub struct Curl {
    pub protocols: &'static str,
}

impl Default for Curl {
    fn default() -> Self {
        Self {
            protocols: "=https",
        }
    }
}

/// A value for a `curl --config` file, or `None` if it cannot be written safely.
fn quoted(value: &str) -> Option<String> {
    if value.chars().any(char::is_control) {
        return None;
    }
    Some(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

impl Curl {
    fn config(request: &Request) -> Option<String> {
        let mut config = format!("url = {}\n", quoted(&request.url)?);
        if let Some(token) = &request.bearer {
            let header = format!("Authorization: Bearer {}", token.0);
            config.push_str(&format!("header = {}\n", quoted(&header)?));
        }
        if let Some(user) = &request.basic {
            config.push_str(&format!("user = {}\n", quoted(&user.0)?));
        }
        Some(config)
    }
}

impl Transport for Curl {
    fn get(&self, request: &Request) -> io::Result<Response> {
        let config = Self::config(request)
            .ok_or_else(|| io::Error::other("request contains control characters"))?;
        let mut command = std::process::Command::new("curl");
        command
            // Must come first to take effect.
            .arg("-q")
            .args(["--silent", "--show-error", "--globoff"])
            .args(["--connect-timeout", "8", "--max-time", "20"])
            .args(["--proto", self.protocols, "--max-redirs", "0"])
            .args(["--header", "Accept: application/json"])
            .args(["--write-out", "\n%{http_code}", "--config", "-"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: no console flashing up for each request.
            command.creation_flags(0x0800_0000);
        }
        let mut child = command
            .spawn()
            .map_err(|e| io::Error::other(format!("cannot run curl: {e}")))?;
        child
            .stdin
            .take()
            .expect("piped")
            .write_all(config.as_bytes())?;
        let output = child.wait_with_output()?;
        if !output.status.success() {
            let reason = String::from_utf8_lossy(&output.stderr);
            let reason = reason.lines().next().unwrap_or("curl failed").trim();
            return Err(io::Error::other(crate::agent::excerpt(reason, 160)));
        }
        if output.stdout.len() > MAX_BODY {
            return Err(io::Error::other("response too large"));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let (body, status) = text
            .rsplit_once('\n')
            .ok_or_else(|| io::Error::other("no status from curl"))?;
        Ok(Response {
            status: status
                .trim()
                .parse()
                .map_err(|_| io::Error::other("no status from curl"))?,
            body: body.to_owned(),
        })
    }
}

/// Percent-encode everything but unreserved characters, so a project path or branch name can
/// neither add path segments nor query parameters.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// ---- What was observed -----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Created, waiting, pending or running: someone is waiting for it.
    Active,
    Passed,
    Failed,
    /// Stopped at a manual job.
    Manual,
    Canceled,
    Skipped,
    Unknown,
}

/// A job that failed and may not. Its pipeline can still be running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pipeline {
    pub id: u64,
    pub status: String,
    pub url: String,
    /// The branch or tag it runs on, or `refs/merge-requests/<iid>/head`.
    pub on: String,
    pub failed: Vec<Job>,
}

impl Pipeline {
    pub fn phase(&self) -> Phase {
        match self.status.as_str() {
            "created"
            | "waiting_for_resource"
            | "preparing"
            | "pending"
            | "running"
            | "scheduled" => Phase::Active,
            "success" => Phase::Passed,
            "failed" => Phase::Failed,
            "manual" => Phase::Manual,
            "canceled" | "canceling" => Phase::Canceled,
            "skipped" => Phase::Skipped,
            _ => Phase::Unknown,
        }
    }
    /// Running, and already certain to fail.
    pub fn failing(&self) -> bool {
        self.phase() == Phase::Active && !self.failed.is_empty()
    }
    pub fn label(&self) -> &'static str {
        match self.phase() {
            Phase::Active if self.failing() => "pipeline failing",
            Phase::Active => "pipeline running",
            Phase::Passed => "pipeline passed",
            Phase::Failed => "pipeline failed",
            Phase::Manual => "pipeline needs a manual step",
            Phase::Canceled => "pipeline canceled",
            Phase::Skipped => "pipeline skipped",
            Phase::Unknown => "pipeline state unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approvals {
    pub given: u32,
    pub required: u32,
    pub left: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeRequest {
    pub iid: u64,
    pub title: String,
    /// The branch it merges.
    pub source: String,
    /// `opened`, `merged`, `closed` or `locked`.
    pub state: String,
    pub draft: bool,
    pub url: String,
    pub conflicts: bool,
    /// False while a discussion that blocks merging is unresolved.
    pub threads_resolved: bool,
    pub pipeline: Option<Pipeline>,
    pub approvals: Option<Approvals>,
}

impl MergeRequest {
    pub fn open(&self) -> bool {
        self.state == "opened"
    }
    /// Somebody approved it and no required approval is missing. GitLab's own `approved` is
    /// also true when no approval is required and nobody has looked, which is not the same.
    pub fn approved(&self) -> bool {
        self.approvals
            .as_ref()
            .is_some_and(|a| a.given > 0 && a.left == 0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchState {
    /// Open ones first, then the most recently updated.
    pub merge_requests: Vec<MergeRequest>,
    /// The branch's latest pipeline, looked up when no merge request is open.
    pub pipeline: Option<Pipeline>,
    pub error: Option<String>,
}

impl BranchState {
    /// The pipelines that matter now: each open merge request's, else the branch's own.
    pub fn pipelines(&self) -> impl Iterator<Item = &Pipeline> {
        self.merge_requests
            .iter()
            .filter(|mr| mr.open())
            .filter_map(|mr| mr.pipeline.as_ref())
            .chain(self.pipeline.as_ref())
    }
}

/// What a link an agent gave turned out to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Linked {
    /// What the merge request merges, or the pipeline runs on.
    pub branch: Branch,
    pub state: BranchState,
}

impl Linked {
    /// Whether the merge request is named after one of the item's tickets. If so it is the
    /// item's own whoever linked it; if not it may only have been mentioned.
    pub fn concerns(&self, item: &Item) -> bool {
        self.state.merge_requests.iter().any(|mr| {
            [&mr.source, &mr.title]
                .into_iter()
                .flat_map(|text| crate::items::tickets(text))
                .any(|ticket| item.tickets.contains(&ticket))
        })
    }

    /// Whether `known` already covers this: it holds the same merge request or pipeline, or a
    /// newer pipeline for the same work, or that work is merged.
    pub fn covered_by(&self, known: &Branch, state: &BranchState) -> bool {
        if !known.repo.eq_ignore_ascii_case(&self.branch.repo) {
            return false;
        }
        let same = |mr: &MergeRequest| state.merge_requests.iter().any(|m| m.iid == mr.iid);
        if self.state.merge_requests.iter().any(same) {
            return true;
        }
        let Some(pipeline) = &self.state.pipeline else {
            return false;
        };
        let on = self.branch.branch.as_str();
        let own = |mr: &MergeRequest| {
            mr.source == on
                || on
                    .strip_prefix("refs/merge-requests/")
                    .and_then(|rest| rest.split('/').next())
                    .is_some_and(|iid| iid.parse() == Ok(mr.iid))
        };
        let newer = |p: &Pipeline| p.id >= pipeline.id;
        state.merge_requests.iter().any(|mr| {
            mr.pipeline.as_ref().is_some_and(|p| p.id == pipeline.id)
                || own(mr) && (!mr.open() || mr.pipeline.as_ref().is_some_and(newer))
        }) || state
            .pipeline
            .as_ref()
            .is_some_and(|p| p.id == pipeline.id || known.branch == on && newer(p))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TicketState {
    pub summary: String,
    pub status: String,
    /// The status belongs to JIRA's "done" category.
    pub done: bool,
    pub url: String,
    pub error: Option<String>,
}

/// The stage an item is in, as far as its merge requests tell. The user's own choice wins.
pub fn stage<'a>(item: &Item, branches: impl IntoIterator<Item = &'a BranchState>) -> Stage {
    if item.closed || item.stage.is_some() {
        return item.stage();
    }
    let (mut reviewing, mut drafting, mut merged) = (false, false, false);
    for mr in branches.into_iter().flat_map(|b| &b.merge_requests) {
        reviewing |= mr.open() && !mr.draft;
        drafting |= mr.open() && mr.draft;
        merged |= mr.state == "merged";
    }
    if reviewing {
        Stage::InReview
    } else if merged && !drafting {
        // Merged, and all that is left is what the user still has to do, if anything.
        if item.open_todos() > 0 {
            Stage::Verifying
        } else {
            Stage::Done
        }
    } else {
        item.stage()
    }
}

// ---- Reading the services' answers -----------------------------------------------------------

fn text(value: &serde_json::Value, key: &str, max: usize) -> String {
    crate::agent::excerpt(value[key].as_str().unwrap_or_default(), max)
}

/// A link the panel may offer: https, on the host that was asked.
fn link(value: &serde_json::Value, key: &str, host: &str) -> String {
    let url = value[key].as_str().unwrap_or_default();
    let on_host = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split('/').next())
        .is_some_and(|h| h.eq_ignore_ascii_case(host));
    if on_host && url.len() <= 2048 && crate::contexts::link_valid(url) {
        url.to_owned()
    } else {
        String::new()
    }
}

fn pipeline(value: &serde_json::Value, host: &str) -> Option<Pipeline> {
    Some(Pipeline {
        id: value["id"].as_u64()?,
        status: text(value, "status", 40),
        url: link(value, "web_url", host),
        on: text(value, "ref", 256),
        failed: Vec::new(),
    })
}

fn merge_request(value: &serde_json::Value, host: &str) -> Option<MergeRequest> {
    Some(MergeRequest {
        iid: value["iid"].as_u64()?,
        title: text(value, "title", 200),
        source: text(value, "source_branch", 256),
        state: text(value, "state", 20),
        draft: value["draft"].as_bool().unwrap_or(false)
            || value["work_in_progress"].as_bool().unwrap_or(false),
        url: link(value, "web_url", host),
        conflicts: value["has_conflicts"].as_bool().unwrap_or(false),
        threads_resolved: value["blocking_discussions_resolved"]
            .as_bool()
            .unwrap_or(true),
        pipeline: pipeline(&value["head_pipeline"], host),
        approvals: None,
    })
}

fn approvals(value: &serde_json::Value) -> Option<Approvals> {
    let count = |key: &str| value[key].as_u64().map(|n| n.min(999) as u32);
    Some(Approvals {
        given: value["approved_by"].as_array()?.len().min(999) as u32,
        required: count("approvals_required").unwrap_or(0),
        left: count("approvals_left").unwrap_or(0),
    })
}

fn refusal(service: &str, host: &str, status: u16) -> String {
    match status {
        401 | 403 => format!("{service} refused the token for {host} ({status})"),
        404 => format!("Not found on {host}, or not visible to the token"),
        _ => format!("{service} on {host} answered {status}"),
    }
}

// ---- Asking ----------------------------------------------------------------------------------

/// A project on a configured GitLab.
struct Project {
    host: String,
    api: String,
    token: Secret,
}

/// Fetches the state of branches and tickets from the configured services.
pub struct Poller<T: Transport> {
    pub transport: T,
    pub config: Config,
    /// Output of each `token_command`, kept until the service refuses it.
    tokens: BTreeMap<String, Secret>,
    run: fn(&str) -> io::Result<String>,
}

impl<T: Transport> Poller<T> {
    pub fn new(transport: T, config: Config) -> Self {
        Self {
            transport,
            config,
            tokens: BTreeMap::new(),
            run: run_token_command,
        }
    }

    fn secret(&mut self, token: &Option<Secret>, command: &Option<String>) -> io::Result<Secret> {
        if let Some(token) = token {
            return Ok(token.clone());
        }
        let command = command.as_deref().unwrap_or_default();
        if let Some(token) = self.tokens.get(command) {
            return Ok(token.clone());
        }
        let token = Secret((self.run)(command)?);
        self.tokens.insert(command.to_owned(), token.clone());
        Ok(token)
    }

    fn json(&mut self, request: Request) -> Result<serde_json::Value, u16> {
        let response = self.transport.get(&request).map_err(|_| 0u16)?;
        if response.status != 200 {
            return Err(response.status);
        }
        serde_json::from_str(&response.body).map_err(|_| 0)
    }

    /// How to ask about a project named `host/path`, or why that is not possible. `None` if
    /// it is not on a configured GitLab.
    fn project(&mut self, project: &str) -> Option<Result<Project, String>> {
        let (host, path) = project.split_once('/')?;
        let gitlab = self
            .config
            .gitlab
            .iter()
            .find(|g| g.host.eq_ignore_ascii_case(host))?
            .clone();
        Some(match self.secret(&gitlab.token, &gitlab.token_command) {
            Ok(token) => Ok(Project {
                api: format!("https://{}/api/v4/projects/{}", gitlab.host, encode(path)),
                host: gitlab.host,
                token,
            }),
            Err(e) => Err(format!("No token for {host}: {e}")),
        })
    }

    fn get(&mut self, project: &Project, rest: &str) -> Result<serde_json::Value, u16> {
        self.json(Request {
            url: format!("{}{rest}", project.api),
            bearer: Some(project.token.clone()),
            basic: None,
        })
    }

    /// Why the main request about something failed, for the card.
    fn refused(&mut self, host: &str, status: u16) -> String {
        if matches!(status, 401 | 403) {
            // A token from a command may have been rotated: ask again next time.
            self.tokens.clear();
        }
        if status == 0 {
            format!("Could not reach GitLab on {host}")
        } else {
            refusal("GitLab", host, status)
        }
    }

    /// A pipeline as GitLab describes it, with the jobs that failed so far. GitLab itself
    /// calls it running until the last job is over.
    fn pipeline(&mut self, project: &Project, value: &serde_json::Value) -> Option<Pipeline> {
        let mut pipeline = pipeline(value, &project.host)?;
        if !matches!(pipeline.phase(), Phase::Active | Phase::Failed) {
            return Some(pipeline);
        }
        // Bridges are the jobs that start child pipelines; GitLab lists them separately.
        for kind in ["jobs", "bridges"] {
            let rest = format!(
                "/pipelines/{}/{kind}?scope%5B%5D=failed&per_page=20",
                pipeline.id
            );
            let Ok(jobs) = self.get(project, &rest) else {
                continue;
            };
            for job in jobs.as_array().into_iter().flatten() {
                if job["allow_failure"].as_bool() != Some(true) {
                    pipeline.failed.push(Job {
                        name: text(job, "name", 80),
                        url: link(job, "web_url", &project.host),
                    });
                }
            }
        }
        Some(pipeline)
    }

    /// Fill in what a list of merge requests leaves out.
    fn complete(&mut self, project: &Project, mr: &mut MergeRequest, detail: &serde_json::Value) {
        mr.pipeline = self.pipeline(project, &detail["head_pipeline"]);
        if let Ok(value) = self.get(project, &format!("/merge_requests/{}/approvals", mr.iid)) {
            mr.approvals = approvals(&value);
        }
    }

    /// Look up what an agent linked. `None` if it is not on a configured GitLab.
    pub fn link(&mut self, link: &Link) -> Option<Linked> {
        let mut found = Linked {
            branch: Branch {
                repo: link.project.clone(),
                branch: String::new(),
            },
            state: BranchState::default(),
        };
        let project = match self.project(&link.project)? {
            Ok(project) => project,
            Err(error) => {
                found.state.error = Some(error);
                return Some(found);
            }
        };
        let resource = match link.kind {
            LinkKind::MergeRequest => "merge_requests",
            LinkKind::Pipeline => "pipelines",
        };
        let value = match self.get(&project, &format!("/{resource}/{}", link.id)) {
            Ok(value) => value,
            Err(status) => {
                found.state.error = Some(self.refused(&project.host, status));
                return Some(found);
            }
        };
        match link.kind {
            LinkKind::MergeRequest => {
                let mut mr = merge_request(&value, &project.host)?;
                found.branch.branch = mr.source.clone();
                if mr.open() {
                    self.complete(&project, &mut mr, &value);
                }
                found.state.merge_requests.push(mr);
            }
            LinkKind::Pipeline => {
                let pipeline = self.pipeline(&project, &value)?;
                found.branch.branch = pipeline.on.clone();
                found.state.pipeline = Some(pipeline);
            }
        }
        Some(found)
    }

    /// `None` if the branch's repository is not on a configured GitLab.
    pub fn branch(&mut self, branch: &Branch) -> Option<BranchState> {
        let project = match self.project(&branch.repo)? {
            Ok(project) => project,
            Err(error) => {
                return Some(BranchState {
                    error: Some(error),
                    ..Default::default()
                });
            }
        };
        let name = encode(&branch.branch);
        let list = format!(
            "/merge_requests?source_branch={name}&state=all&order_by=updated_at&sort=desc&per_page=10"
        );
        let listed = match self.get(&project, &list) {
            Ok(listed) => listed,
            Err(status) => {
                return Some(BranchState {
                    error: Some(self.refused(&project.host, status)),
                    ..Default::default()
                });
            }
        };
        let mut state = BranchState::default();
        for value in listed.as_array().into_iter().flatten() {
            if let Some(mr) = merge_request(value, &project.host) {
                state.merge_requests.push(mr);
            }
        }
        // Stable: within each group the service's newest-first order is kept.
        state
            .merge_requests
            .sort_by_key(|mr| match mr.state.as_str() {
                "opened" => 0,
                "merged" => 1,
                _ => 2,
            });
        state.merge_requests.truncate(4);
        let mut open = 0;
        for mr in state
            .merge_requests
            .iter_mut()
            .filter(|mr| mr.open())
            .take(3)
        {
            open += 1;
            // The list leaves the pipeline out; the single resource has it.
            let detail = self.get(&project, &format!("/merge_requests/{}", mr.iid));
            self.complete(&project, mr, &detail.unwrap_or_default());
        }
        if open == 0
            && let Ok(latest) = self.get(&project, &format!("/pipelines?ref={name}&per_page=1"))
        {
            state.pipeline = latest
                .as_array()
                .and_then(|list| list.first())
                .and_then(|value| self.pipeline(&project, value));
        }
        Some(state)
    }

    /// `None` if no configured JIRA site takes this project key.
    pub fn ticket(&mut self, key: &str) -> Option<TicketState> {
        let project = key.split_once('-')?.0;
        let sites: Vec<Jira> = self
            .config
            .jira
            .iter()
            .filter(|j| j.projects.is_empty() || j.projects.iter().any(|p| p == project))
            .cloned()
            .collect();
        let mut failure = None;
        for jira in &sites {
            let host = jira.url.trim_start_matches("https://");
            let host = host.split('/').next().unwrap_or_default();
            let token = match self.secret(&jira.token, &jira.token_command) {
                Ok(token) => token,
                Err(e) => {
                    failure = Some(format!("No token for {host}: {e}"));
                    continue;
                }
            };
            let (bearer, basic) = match &jira.email {
                Some(email) => (None, Some(Secret(format!("{email}:{}", token.0)))),
                None => (Some(token), None),
            };
            let request = Request {
                url: format!(
                    "{}/rest/api/2/issue/{}?fields=summary,status",
                    jira.url,
                    encode(key)
                ),
                bearer,
                basic,
            };
            match self.json(request) {
                Ok(issue) => {
                    let status = &issue["fields"]["status"];
                    return Some(TicketState {
                        summary: text(&issue["fields"], "summary", 200),
                        status: text(status, "name", 60),
                        done: status["statusCategory"]["key"] == "done",
                        url: format!("{}/browse/{}", jira.url, encode(key)),
                        error: None,
                    });
                }
                // Another configured site may be the one that has it.
                Err(404) => failure = failure.or(Some(refusal("JIRA", host, 404))),
                Err(status) => {
                    if matches!(status, 401 | 403) {
                        self.tokens.clear();
                    }
                    failure = Some(if status == 0 {
                        format!("Could not reach JIRA on {host}")
                    } else {
                        refusal("JIRA", host, status)
                    });
                }
            }
        }
        failure.map(|error| TicketState {
            error: Some(error),
            ..Default::default()
        })
    }
}

/// Run a `token_command` through the shell and take the first line it prints.
fn run_token_command(command: &str) -> io::Result<String> {
    let (shell, flag) = if cfg!(windows) {
        ("cmd", "/C")
    } else {
        ("sh", "-c")
    };
    let mut child = std::process::Command::new(shell)
        .args([flag, command])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    // A command that waits for a password prompt must not stall polling forever.
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("token_command timed out"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = child.wait_with_output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let token = text.lines().next().unwrap_or_default().trim();
    if !output.status.success() || token.is_empty() || token.chars().any(char::is_control) {
        return Err(io::Error::other("token_command printed no token"));
    }
    Ok(token.to_owned())
}

// ---- Keeping watch ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    Branch(Branch),
    Link(Link),
    Ticket(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    Branch(Branch, BranchState),
    Link(Link, Linked),
    Ticket(String, TicketState),
    /// The services file could not be used, or (`None`) can be again.
    Problem(Option<String>),
}

enum Signal {
    Targets,
    Refresh,
}

/// A background thread that keeps the state of the current targets fresh.
pub struct Watcher {
    targets: Arc<Mutex<Vec<(Target, bool)>>>,
    signal: mpsc::Sender<Signal>,
}

impl Watcher {
    /// Read the services file at `path` and report through `emit`. The thread ends when the
    /// watcher is dropped.
    pub fn spawn(path: PathBuf, emit: impl Fn(Update) + Send + 'static) -> Self {
        let targets = Arc::new(Mutex::new(Vec::new()));
        let (signal, signals) = mpsc::channel();
        let shared = targets.clone();
        std::thread::spawn(move || watch(path, shared, signals, emit));
        Self { targets, signal }
    }

    /// What to watch, each with whether its item has a live session. Unchanged lists are free.
    pub fn set_targets(&self, mut targets: Vec<(Target, bool)>) {
        targets.sort();
        targets.dedup_by(|later, first| {
            // One target in two items is live if either is.
            let same = later.0 == first.0;
            first.1 |= same && later.1;
            same
        });
        let mut current = self.targets.lock().unwrap();
        if *current != targets {
            *current = targets;
            let _ = self.signal.send(Signal::Targets);
        }
    }

    /// Fetch everything again now.
    pub fn refresh(&self) {
        let _ = self.signal.send(Signal::Refresh);
    }
}

fn watch(
    path: PathBuf,
    targets: Arc<Mutex<Vec<(Target, bool)>>>,
    signals: mpsc::Receiver<Signal>,
    emit: impl Fn(Update),
) {
    let mut poller = Poller::new(Curl::default(), Config::default());
    let mut stamp = None;
    let mut due: BTreeMap<Target, Instant> = BTreeMap::new();
    loop {
        match signals.recv_timeout(Duration::from_secs(5)) {
            Ok(Signal::Refresh) => due.clear(),
            Ok(Signal::Targets) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        // Pick up edits to the services file without a restart.
        let seen = std::fs::metadata(&path)
            .ok()
            .map(|m| (m.modified().ok(), m.len()));
        if stamp.as_ref() != Some(&seen) {
            stamp = Some(seen);
            let (config, problem) = match Config::load(&path) {
                Ok(config) => (config.unwrap_or_default(), None),
                Err(e) => (Config::default(), Some(format!("{}: {e}", path.display()))),
            };
            poller = Poller::new(Curl::default(), config);
            due.clear();
            emit(Update::Problem(problem));
        }
        if poller.config.is_empty() {
            continue;
        }
        let current = targets.lock().unwrap().clone();
        due.retain(|target, _| current.iter().any(|(t, _)| t == target));
        for (target, live) in current {
            if due.get(&target).is_some_and(|at| Instant::now() < *at) {
                continue;
            }
            let mut wait = if live { ACTIVE } else { IDLE };
            match &target {
                Target::Branch(branch) => {
                    if let Some(state) = poller.branch(branch) {
                        if state.pipelines().any(|p| p.phase() == Phase::Active) {
                            wait = RUNNING;
                        }
                        emit(Update::Branch(branch.clone(), state));
                    }
                }
                Target::Link(link) => {
                    if let Some(linked) = poller.link(link) {
                        // A pipeline that is over stays as it is, unless a job is retried.
                        wait = match (link.kind, &linked.state) {
                            (_, state) if state.pipelines().any(|p| p.phase() == Phase::Active) => {
                                RUNNING
                            }
                            (LinkKind::Pipeline, state) if state.error.is_none() => IDLE,
                            _ => wait,
                        };
                        emit(Update::Link(link.clone(), linked));
                    }
                }
                Target::Ticket(key) => {
                    if let Some(state) = poller.ticket(key) {
                        emit(Update::Ticket(key.clone(), state));
                    }
                }
            }
            due.insert(target, Instant::now() + wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Each request's address, bearer token and basic credentials.
    type Asked = Arc<Mutex<Vec<(String, Option<String>, Option<String>)>>>;

    /// Answers from a script and records what was asked, credentials included.
    struct Fake {
        answers: Mutex<Vec<(&'static str, u16, &'static str)>>,
        asked: Asked,
    }
    impl Transport for Fake {
        fn get(&self, request: &Request) -> io::Result<Response> {
            self.asked.lock().unwrap().push((
                request.url.clone(),
                request.bearer.as_ref().map(|s| s.0.clone()),
                request.basic.as_ref().map(|s| s.0.clone()),
            ));
            let mut answers = self.answers.lock().unwrap();
            let at = answers
                .iter()
                .position(|(part, ..)| request.url.contains(part))
                .unwrap_or_else(|| panic!("Unexpected request {}", request.url));
            let (_, status, body) = answers.remove(at);
            if status == 0 {
                return Err(io::Error::other("offline"));
            }
            Ok(Response {
                status,
                body: body.to_owned(),
            })
        }
    }
    fn scripted(
        config: &str,
        answers: Vec<(&'static str, u16, &'static str)>,
    ) -> (Poller<Fake>, Asked) {
        let mut config: Config = toml::from_str(config).unwrap();
        config.check().unwrap();
        let asked = Asked::default();
        let fake = Fake {
            answers: Mutex::new(answers),
            asked: asked.clone(),
        };
        (Poller::new(fake, config), asked)
    }
    const GITLAB: &str = "[[gitlab]]\nhost = \"GitLab.Example.com\"\ntoken = \"glpat-secret\"\n";
    fn branch(repo: &str, branch: &str) -> Branch {
        Branch {
            repo: repo.into(),
            branch: branch.into(),
        }
    }
    const LIST: &str = r#"[
        {"iid":470,"title":"Old attempt","state":"closed","draft":false,
         "web_url":"https://gitlab.example.com/group/sub/app/-/merge_requests/470"},
        {"iid":482,"title":"Add overview screen","state":"opened","draft":false,
         "has_conflicts":false,"blocking_discussions_resolved":false,
         "web_url":"https://gitlab.example.com/group/sub/app/-/merge_requests/482"},
        {"iid":475,"title":"First part","state":"merged","work_in_progress":false,
         "web_url":"https://evil.example.net/group/sub/app/-/merge_requests/475"}]"#;

    #[test]
    fn an_open_merge_request_is_read_with_its_pipeline_and_approvals() {
        let (mut poller, asked) = scripted(
            GITLAB,
            vec![
                ("/merge_requests?source_branch=", 200, LIST),
                (
                    "/merge_requests/482/approvals",
                    200,
                    r#"{"approved":false,"approvals_required":2,"approvals_left":1,
                        "approved_by":[{"user":{"name":"Reviewer"}}]}"#,
                ),
                (
                    "/merge_requests/482",
                    200,
                    r#"{"iid":482,"head_pipeline":{"id":48211,"status":"running",
                        "web_url":"https://gitlab.example.com/group/sub/app/-/pipelines/48211"}}"#,
                ),
                (
                    "/pipelines/48211/jobs?scope%5B%5D=failed",
                    200,
                    r#"[{"name":"lint","allow_failure":false,
                         "web_url":"https://gitlab.example.com/group/sub/app/-/jobs/9"},
                        {"name":"flaky","allow_failure":true}]"#,
                ),
                (
                    "/pipelines/48211/bridges?scope%5B%5D=failed",
                    200,
                    r#"[{"name":"deploy-child","allow_failure":false}]"#,
                ),
            ],
        );
        let target = branch("gitlab.example.com/group/sub/app", "feature/PTT-128 a&b");
        let state = poller.branch(&target).unwrap();
        assert_eq!(state.error, None);
        let iids: Vec<u64> = state.merge_requests.iter().map(|mr| mr.iid).collect();
        assert_eq!(
            iids,
            [482, 475, 470],
            "open first, then merged, then closed"
        );
        let open = &state.merge_requests[0];
        assert!(open.open() && !open.draft && !open.threads_resolved && !open.approved());
        // Still running, but already known to fail. A job that may fail does not count.
        let running = open.pipeline.as_ref().unwrap();
        assert_eq!(running.phase(), Phase::Active);
        assert!(running.failing() && running.label() == "pipeline failing");
        let failed: Vec<_> = running.failed.iter().map(|j| j.name.as_str()).collect();
        assert_eq!(failed, ["lint", "deploy-child"]);
        assert_eq!(
            running.failed[0].url,
            "https://gitlab.example.com/group/sub/app/-/jobs/9"
        );
        assert_eq!(
            open.approvals,
            Some(Approvals {
                given: 1,
                required: 2,
                left: 1
            })
        );
        assert_eq!(state.pipelines().count(), 1);
        assert_eq!(
            state.merge_requests[1].url, "",
            "a link to another host is not offered"
        );

        let asked = asked.lock().unwrap();
        assert_eq!(
            asked.len(),
            5,
            "no branch pipeline lookup while a merge request is open"
        );
        // The project path and branch cannot add path segments or parameters.
        assert_eq!(
            asked[0].0,
            "https://gitlab.example.com/api/v4/projects/group%2Fsub%2Fapp/merge_requests\
             ?source_branch=feature%2FPTT-128%20a%26b&state=all&order_by=updated_at&sort=desc&per_page=10"
        );
        assert!(asked.iter().all(|(url, bearer, basic)| {
            url.starts_with("https://gitlab.example.com/api/v4/")
                && bearer.as_deref() == Some("glpat-secret")
                && basic.is_none()
        }));
    }

    #[test]
    fn without_an_open_merge_request_the_branch_pipeline_is_used() {
        let (mut poller, _) = scripted(
            GITLAB,
            vec![
                ("/merge_requests?source_branch=", 200, "[]"),
                (
                    "/pipelines?ref=fix%2Freplay",
                    200,
                    r#"[{"id":7,"status":"failed","web_url":"https://gitlab.example.com/p/7"}]"#,
                ),
                // The jobs are extra: not getting them does not cost the pipeline's state.
                ("/pipelines/7/jobs", 500, "{}"),
                ("/pipelines/7/bridges", 0, ""),
            ],
        );
        let state = poller
            .branch(&branch("gitlab.example.com/group/app", "fix/replay"))
            .unwrap();
        assert!(state.merge_requests.is_empty());
        assert_eq!(state.pipelines().next().unwrap().phase(), Phase::Failed);
    }

    #[test]
    fn links_are_looked_up_whatever_branch_they_are_on() {
        let links = crate::agent::links(
            "Started https://gitlab.example.com/group/deploy/-/pipelines/31 for \
             https://gitlab.example.com/group/app/-/merge_requests/482, unlike \
             https://gitlab.com/other/app/-/pipelines/5",
        );
        let (mut poller, asked) = scripted(
            GITLAB,
            vec![
                (
                    "/projects/group%2Fdeploy/pipelines/31",
                    200,
                    r#"{"id":31,"status":"success","ref":"main",
                        "web_url":"https://gitlab.example.com/group/deploy/-/pipelines/31"}"#,
                ),
                (
                    "/merge_requests/482/approvals",
                    200,
                    r#"{"approved_by":[]}"#,
                ),
                (
                    "/projects/group%2Fapp/merge_requests/482",
                    200,
                    r#"{"iid":482,"title":"Add screen","state":"opened",
                        "source_branch":"feature/PTT-128",
                        "head_pipeline":{"id":30,"status":"success",
                                         "ref":"refs/merge-requests/482/head"}}"#,
                ),
                ("/pipelines/99", 404, "{}"),
            ],
        );
        let pipeline = poller.link(&links[0]).unwrap();
        assert_eq!(
            pipeline.branch,
            branch("gitlab.example.com/group/deploy", "main")
        );
        assert_eq!(
            pipeline.state.pipeline.as_ref().unwrap().phase(),
            Phase::Passed
        );
        let mr = poller.link(&links[1]).unwrap();
        assert_eq!(mr.branch.branch, "feature/PTT-128");
        assert!(mr.state.merge_requests[0].open());
        assert_eq!(mr.state.pipelines().next().unwrap().id, 30);
        let count = asked.lock().unwrap().len();
        assert_eq!(poller.link(&links[2]), None, "no token for that host");
        assert_eq!(asked.lock().unwrap().len(), count);
        // One that cannot be read says so.
        let mut gone = links[1].clone();
        (gone.kind, gone.id) = (LinkKind::Pipeline, 99);
        let gone = poller.link(&gone).unwrap().state.error.unwrap();
        assert!(gone.starts_with("Not found on gitlab.example.com"));

        // An item owns a merge request that carries its ticket, not any one mentioned.
        let item = |ticket: &str| Item {
            tickets: vec![ticket.into()],
            ..Item::default()
        };
        assert!(mr.concerns(&item("PTT-128")) && !mr.concerns(&item("PTT-1")));

        // What the branch shows already, or has a newer pipeline for, is not shown twice.
        let on = |on: &str, id: u64| Linked {
            branch: branch("GitLab.example.com/group/app", on),
            state: BranchState {
                pipeline: Some(Pipeline {
                    id,
                    on: on.into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        };
        let own = branch("gitlab.example.com/group/app", "feature/PTT-128");
        assert!(mr.covered_by(&own, &mr.state));
        for (linked, covered) in [
            (on("feature/PTT-128", 29), true),
            (on("refs/merge-requests/482/head", 30), true),
            (on("feature/PTT-128", 31), false),
            (on("main", 29), false),
        ] {
            assert_eq!(linked.covered_by(&own, &mr.state), covered, "{linked:?}");
        }
        let mut merged = mr.state.clone();
        merged.merge_requests[0].state = "merged".into();
        assert!(on("feature/PTT-128", 31).covered_by(&own, &merged));
        assert!(on("main", 29).covered_by(&branch(&own.repo, "main"), &on("main", 30).state));
        assert!(!on("main", 29).covered_by(&own, &on("main", 30).state));
    }

    #[test]
    fn only_configured_hosts_are_asked_and_failures_are_explained() {
        let (mut poller, asked) = scripted(GITLAB, vec![]);
        for repo in [
            "github.com/group/app",
            "laptop:/work/app",
            "gitlab.example.com",
        ] {
            assert_eq!(poller.branch(&branch(repo, "feature/x")), None, "{repo}");
        }
        assert!(poller.ticket("PTT-128").is_none(), "no JIRA configured");
        assert!(asked.lock().unwrap().is_empty());

        for (status, expected) in [
            (401, "GitLab refused the token for gitlab.example.com (401)"),
            (
                404,
                "Not found on gitlab.example.com, or not visible to the token",
            ),
            (502, "GitLab on gitlab.example.com answered 502"),
            (0, "Could not reach GitLab on gitlab.example.com"),
        ] {
            let (mut poller, _) = poller_with(status);
            let state = poller
                .branch(&branch("gitlab.example.com/group/app", "feature/x"))
                .unwrap();
            assert_eq!(state.error.as_deref(), Some(expected));
            assert!(state.merge_requests.is_empty());
        }
        fn poller_with(status: u16) -> (Poller<Fake>, Asked) {
            scripted(GITLAB, vec![("/merge_requests?", status, "{}")])
        }
    }

    #[test]
    fn tickets_are_read_from_the_site_that_has_their_project() {
        let config = r#"
            [[jira]]
            url = "https://jira.example.com/"
            token = "pat"
            projects = ["OPS"]
            [[jira]]
            url = "https://example.atlassian.net"
            email = "me@example.com"
            token = "api-token"
        "#;
        let issue = r#"{"key":"PTT-128","fields":{"summary":"New dashboard screen",
            "status":{"name":"In Review","statusCategory":{"key":"indeterminate"}}}}"#;
        let (mut poller, asked) = scripted(config, vec![("/rest/api/2/issue/PTT-128", 200, issue)]);
        let ticket = poller.ticket("PTT-128").unwrap();
        assert_eq!(
            (ticket.summary.as_str(), ticket.status.as_str(), ticket.done),
            ("New dashboard screen", "In Review", false)
        );
        assert_eq!(ticket.url, "https://example.atlassian.net/browse/PTT-128");
        {
            let asked = asked.lock().unwrap();
            assert_eq!(asked.len(), 1, "the site for other projects is not asked");
            assert_eq!(
                asked[0],
                (
                    "https://example.atlassian.net/rest/api/2/issue/PTT-128?fields=summary,status"
                        .to_owned(),
                    None,
                    Some("me@example.com:api-token".to_owned())
                )
            );
        }
        // A Data Center site takes the token as a bearer; a done status is recognised.
        let done = r#"{"fields":{"summary":"Rotate keys",
            "status":{"name":"Closed","statusCategory":{"key":"done"}}}}"#;
        let (mut poller, asked) = scripted(
            config,
            vec![("jira.example.com/rest/api/2/issue/OPS-7", 200, done)],
        );
        assert!(poller.ticket("OPS-7").unwrap().done);
        assert_eq!(asked.lock().unwrap()[0].1.as_deref(), Some("pat"));
        // Not on the first site that could have it: the next one is asked.
        let (mut poller, asked) = scripted(
            &config.replace("projects = [\"OPS\"]", ""),
            vec![
                ("jira.example.com/rest/api/2/issue/PTT-1", 404, "{}"),
                ("atlassian.net/rest/api/2/issue/PTT-1", 403, "{}"),
            ],
        );
        let ticket = poller.ticket("PTT-1").unwrap();
        assert_eq!(
            ticket.error.as_deref(),
            Some("JIRA refused the token for example.atlassian.net (403)")
        );
        assert_eq!(asked.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_token_command_runs_once_and_again_after_a_refusal() {
        static RUNS: Mutex<u32> = Mutex::new(0);
        fn run(command: &str) -> io::Result<String> {
            assert_eq!(command, "pass show gitlab");
            *RUNS.lock().unwrap() += 1;
            Ok("from-command".into())
        }
        let (mut poller, asked) = scripted(
            "[[gitlab]]\nhost = \"gitlab.example.com\"\ntoken_command = \"pass show gitlab\"\n",
            vec![
                ("/merge_requests?", 200, "[]"),
                ("/pipelines?", 200, "[]"),
                ("/merge_requests?", 401, "{}"),
                ("/merge_requests?", 200, "[]"),
                ("/pipelines?", 200, "[]"),
            ],
        );
        poller.run = run;
        let target = branch("gitlab.example.com/group/app", "feature/x");
        assert!(poller.branch(&target).unwrap().error.is_none());
        assert_eq!(*RUNS.lock().unwrap(), 1);
        assert!(poller.branch(&target).unwrap().error.is_some());
        assert!(poller.branch(&target).unwrap().error.is_none());
        assert_eq!(
            *RUNS.lock().unwrap(),
            2,
            "a refused token is fetched afresh"
        );
        assert!(
            asked
                .lock()
                .unwrap()
                .iter()
                .all(|(_, bearer, _)| bearer.as_deref() == Some("from-command"))
        );
        // The real runner takes the first line and gives up on a failing command.
        #[cfg(unix)]
        {
            assert_eq!(
                run_token_command("printf 'abc\\nsecond\\n'").unwrap(),
                "abc"
            );
            assert!(run_token_command("exit 3").is_err());
            assert!(run_token_command("true").is_err());
        }
    }

    #[test]
    fn the_stage_follows_merge_requests_unless_the_user_chose_one() {
        let mr = |state: &str, draft: bool| MergeRequest {
            iid: 1,
            title: String::new(),
            source: String::new(),
            state: state.into(),
            draft,
            url: String::new(),
            conflicts: false,
            threads_resolved: true,
            pipeline: None,
            approvals: None,
        };
        let observed = |mrs: Vec<MergeRequest>| BranchState {
            merge_requests: mrs,
            ..Default::default()
        };
        let mut item = Item::default();
        assert_eq!(stage(&item, []), Stage::Planned);
        item.members.push(crate::items::Member {
            id: crate::items::Session {
                host: "h".into(),
                tool: crate::notify::Tool::Claude,
                session: "s".into(),
            },
            title: String::new(),
        });
        for (mrs, expected) in [
            (vec![], Stage::InProgress),
            (vec![mr("opened", true)], Stage::InProgress),
            (vec![mr("closed", false)], Stage::InProgress),
            (vec![mr("opened", false)], Stage::InReview),
            (
                vec![mr("merged", false), mr("opened", false)],
                Stage::InReview,
            ),
            (vec![mr("merged", false)], Stage::Done),
            (
                vec![mr("merged", false), mr("opened", true)],
                Stage::InProgress,
            ),
        ] {
            assert_eq!(stage(&item, [&observed(mrs.clone())]), expected, "{mrs:?}");
        }
        // Merged with something left for the user is not done yet.
        let mut pending = item.clone();
        pending.todos.push(crate::items::Todo {
            id: "t".into(),
            text: "Check it on the production host".into(),
            done: false,
            from: None,
            created: 1,
        });
        let merged = observed(vec![mr("merged", false)]);
        assert_eq!(stage(&pending, [&merged]), Stage::Verifying);
        pending.todos[0].done = true;
        assert_eq!(stage(&pending, [&merged]), Stage::Done);
        // Two branches: one merged, the other still in review.
        let both = [
            &observed(vec![mr("merged", false)]),
            &observed(vec![mr("opened", false)]),
        ];
        assert_eq!(stage(&item, both), Stage::InReview);
        item.stage = Some(Stage::Planned);
        assert_eq!(
            stage(&item, [&observed(vec![mr("opened", false)])]),
            Stage::Planned
        );
        item.closed = true;
        assert_eq!(
            stage(&item, [&observed(vec![mr("opened", false)])]),
            Stage::Done
        );
    }

    #[test]
    fn the_services_file_is_private_strict_and_never_printed() {
        let dir = std::env::temp_dir().join(format!(
            "potty-services-{}-{}",
            std::process::id(),
            crate::agent::now()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("services.toml");
        assert_eq!(Config::load(&path).unwrap(), None);
        let write = |text: &str, mode: u32| {
            std::fs::write(&path, text).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            }
            let _ = mode;
            Config::load(&path)
        };
        let config = write(GITLAB, 0o600).unwrap().unwrap();
        assert_eq!(config.gitlab[0].host, "gitlab.example.com");
        assert!(!format!("{config:?}").contains("glpat-secret"));
        #[cfg(unix)]
        assert!(
            write(GITLAB, 0o644)
                .unwrap_err()
                .to_string()
                .contains("chmod 600")
        );
        for bad in [
            "[[gitlab]]\nhost = \"gitlab.example.com\"\n",
            "[[gitlab]]\nhost = \"gitlab.example.com\"\ntoken = \"a\"\ntoken_command = \"b\"\n",
            "[[gitlab]]\nhost = \"https://gitlab.example.com/\"\ntoken = \"a\"\n",
            "[[gitlab]]\nhost = \"gitlab.example.com\"\ntoken = \"a\"\ntokne = \"typo\"\n",
            "[[jira]]\nurl = \"http://jira.example.com\"\ntoken = \"a\"\n",
            "[[jira]]\nurl = \"https://jira.example.com/?x=1\"\ntoken = \"a\"\n",
        ] {
            let error = write(bad, 0o600).unwrap_err().to_string();
            assert!(!error.contains("\"a\""), "{error}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn curl_is_given_secrets_on_stdin_and_reports_the_status() {
        let request = Request {
            url: "https://h/x?a=\"b\"".into(),
            bearer: Some(Secret("to\\ken\"".into())),
            basic: Some(Secret("me@example.com:pw".into())),
        };
        assert_eq!(
            Curl::config(&request).unwrap(),
            "url = \"https://h/x?a=\\\"b\\\"\"\n\
             header = \"Authorization: Bearer to\\\\ken\\\"\"\n\
             user = \"me@example.com:pw\"\n"
        );
        let injected = Request {
            url: "https://h/x\nheader = \"X: y\"".into(),
            bearer: None,
            basic: None,
        };
        assert!(Curl::config(&injected).is_none());
        assert!(Curl::default().get(&injected).is_err());

        // A real curl against a local listener: plain HTTP is allowed for this test only.
        if std::process::Command::new("curl")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        use std::io::{BufRead, BufReader, Read};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for status in ["200 OK", "404 Not Found"] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    head.push_str(&line);
                }
                let body = "{\"ok\":true}\n";
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                let _ = stream.shutdown(std::net::Shutdown::Write);
                let _ = reader.read(&mut [0; 16]);
                seen.push(head);
            }
            seen
        });
        let curl = Curl { protocols: "=http" };
        let ask = |path: &str| {
            curl.get(&Request {
                url: format!("http://127.0.0.1:{port}{path}"),
                bearer: Some(Secret("glpat-secret".into())),
                basic: None,
            })
            .unwrap()
        };
        let ok = ask("/api/v4/projects/group%2Fapp/merge_requests?source_branch=a%2Fb");
        assert_eq!((ok.status, ok.body.as_str()), (200, "{\"ok\":true}\n"));
        assert_eq!(ask("/missing").status, 404);
        let seen = server.join().unwrap();
        assert!(seen[0].starts_with(
            "GET /api/v4/projects/group%2Fapp/merge_requests?source_branch=a%2Fb HTTP/1.1"
        ));
        assert!(seen[0].contains("Authorization: Bearer glpat-secret"));
        // The default refuses anything but HTTPS before sending a byte.
        assert!(
            Curl::default()
                .get(&Request {
                    url: format!("http://127.0.0.1:{port}/"),
                    bearer: Some(Secret("glpat-secret".into())),
                    basic: None,
                })
                .is_err()
        );
    }

    /// Needs the network: `cargo test --lib services::tests::live -- --ignored`.
    #[test]
    #[ignore = "talks to gitlab.com"]
    fn live_gitlab_refuses_a_bad_token_through_the_real_transport() {
        let mut config: Config =
            toml::from_str("[[gitlab]]\nhost = \"gitlab.com\"\ntoken = \"not-a-token\"\n").unwrap();
        config.check().unwrap();
        let mut poller = Poller::new(Curl::default(), config);
        let state = poller
            .branch(&branch("gitlab.com/gitlab-org/gitlab-runner", "main"))
            .unwrap();
        assert_eq!(
            state.error.as_deref(),
            Some("GitLab refused the token for gitlab.com (401)")
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_watcher_reports_an_unusable_services_file_and_its_repair() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "potty-watch-{}-{}",
            std::process::id(),
            crate::agent::now()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("services.toml");
        std::fs::write(&path, GITLAB).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (updates, received) = mpsc::channel();
        let watcher = Watcher::spawn(path.clone(), move |update| {
            let _ = updates.send(update);
        });
        watcher.refresh();
        let next = || received.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(next(), Update::Problem(Some(p)) if p.contains("chmod 600")));
        // Repaired while running: noticed on the next look, with no targets asked for.
        std::fs::remove_file(&path).unwrap();
        watcher.refresh();
        assert_eq!(next(), Update::Problem(None));
        drop(watcher);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_watcher_merges_duplicate_targets() {
        let watcher = Watcher::spawn(PathBuf::from("/nonexistent/services.toml"), |_| {});
        let a = Target::Ticket("PTT-1".into());
        let b = Target::Branch(branch("gitlab.example.com/g/a", "x"));
        watcher.set_targets(vec![
            (a.clone(), false),
            (b.clone(), false),
            (a.clone(), true),
        ]);
        assert_eq!(*watcher.targets.lock().unwrap(), [(b, false), (a, true)]);
    }
}
