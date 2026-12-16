//! Best-effort session telemetry. Independent clocks keep hook state and agent prose separate.
use crate::notify::Tool;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_WIRE: usize = 48 * 1024;
pub const MAX_RECORDS: usize = 128;

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .min(u64::MAX as u128) as u64
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Working,
    NeedsYou,
    ResponseReady,
    Ended,
    Unknown,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Briefing {
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub next: String,
    #[serde(default)]
    pub milestones: Vec<String>,
}

impl Briefing {
    pub fn valid(&self) -> bool {
        valid_text(&self.title, 120)
            && !self.title.trim().is_empty()
            && valid_text(&self.summary, 1200)
            && !self.summary.trim().is_empty()
            && valid_text(&self.next, 600)
            && self.milestones.len() <= 5
            && self.milestones.iter().all(|s| valid_text(s, 300))
    }
}

/// What a session waits for, in a form a program can act on.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WaitOn {
    Pipeline,
    Review,
    /// The user has to do or decide something.
    User,
    #[default]
    #[serde(other)]
    Other,
}

impl WaitOn {
    pub fn label(self) -> &'static str {
        match self {
            WaitOn::Pipeline => "a pipeline",
            WaitOn::Review => "review",
            WaitOn::User => "you",
            WaitOn::Other => "something else",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Wait {
    #[serde(default)]
    pub on: WaitOn,
    /// What exactly: preferably the pipeline's or merge request's address.
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub note: String,
}

/// The structured part of an agent's report. Like the briefing it is the agent's claim, not
/// an observation, and each report replaces the previous one.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Declared {
    #[serde(default)]
    pub waits: Vec<Wait>,
    /// Things only the user can do, such as testing a build by hand.
    #[serde(default)]
    pub todos: Vec<String>,
    /// Issue keys this session's work is for.
    #[serde(default)]
    pub tickets: Vec<String>,
}

impl Declared {
    pub fn valid(&self) -> bool {
        self.waits.len() <= 5
            && self
                .waits
                .iter()
                .all(|w| valid_text(&w.target, 512) && valid_text(&w.note, 300))
            && self.todos.len() <= 5
            && self
                .todos
                .iter()
                .all(|t| !t.is_empty() && valid_text(t, 300))
            && self.tickets.len() <= 8
            && self
                .tickets
                .iter()
                .all(|t| !t.is_empty() && valid_text(t, 64))
    }
}

/// One report as an agent writes it: the briefing plus the optional structured fields. The
/// briefing must be right; the extras are trimmed to what fits, because a report that is
/// rejected is lost, and losing the briefing over an oversized note helps nobody.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub next: String,
    #[serde(default)]
    pub milestones: Vec<String>,
    #[serde(default)]
    pub waits: Vec<Wait>,
    #[serde(default)]
    pub todos: Vec<String>,
    #[serde(default)]
    pub tickets: Vec<String>,
}

impl Report {
    pub fn split(self) -> (Briefing, Declared) {
        // Whole characters, at most `max` bytes, single line.
        let fit = |text: &str, max: usize| {
            let mut out = String::new();
            for c in text.trim().chars().filter(|c| !c.is_control()) {
                if out.len() + c.len_utf8() > max {
                    break;
                }
                out.push(c);
            }
            out
        };
        let declared = Declared {
            waits: self
                .waits
                .iter()
                .take(5)
                .map(|w| Wait {
                    on: w.on,
                    // A cut-off address points somewhere else; better none.
                    target: Some(w.target.trim())
                        .filter(|t| valid_text(t, 512))
                        .unwrap_or_default()
                        .to_owned(),
                    note: fit(&w.note, 300),
                })
                .collect(),
            todos: self
                .todos
                .iter()
                .map(|t| fit(t, 300))
                .filter(|t| !t.is_empty())
                .take(5)
                .collect(),
            tickets: self
                .tickets
                .iter()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty() && valid_text(t, 64))
                .take(8)
                .collect(),
        };
        let briefing = Briefing {
            title: self.title,
            summary: self.summary,
            next: self.next,
            milestones: self.milestones,
        };
        (briefing, declared)
    }
}

fn valid_text(s: &str, max: usize) -> bool {
    s.len() <= max && !s.chars().any(|c| c.is_control() && c != '\n' && c != '\t')
}

pub fn excerpt(s: &str, max: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .take(max)
        .collect()
}

/// How much of a prompt or response a record keeps, in characters.
const EXCERPT: usize = 1600;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    MergeRequest,
    Pipeline,
}

/// A GitLab merge request or pipeline an agent gave the address of. That it concerns the
/// agent's work is a claim; its state is asked of GitLab like any other.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Link {
    /// `host/path`, as in a repository's origin.
    pub project: String,
    pub kind: LinkKind,
    pub id: u64,
}

impl Link {
    /// Per report. An agent that lists more is describing a project, not its own work.
    pub const MAX: usize = 4;

    pub fn valid(&self) -> bool {
        let name = |s: &str| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        };
        self.id > 0
            && self.project.len() <= 512
            && self.project.contains('/')
            && self.project.split('/').all(name)
    }
}

/// The merge request and pipeline addresses in `text`, in order.
pub fn links(text: &str) -> Vec<Link> {
    const SCHEME: &str = "https://";
    let mut found = Vec::new();
    for (at, _) in text.match_indices(SCHEME) {
        let rest = &text[at + SCHEME.len()..];
        let end = rest
            .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '/' | '.' | '_' | '-'))
            .unwrap_or(rest.len());
        let Some((project, resource)) = rest[..end].split_once("/-/") else {
            continue;
        };
        let mut parts = resource.split('/');
        let kind = match parts.next() {
            Some("merge_requests") => LinkKind::MergeRequest,
            Some("pipelines") => LinkKind::Pipeline,
            _ => continue,
        };
        // The address may end a sentence.
        let id = parts.next().unwrap_or_default();
        let Ok(id) = id.trim_end_matches(['.', '_', '-']).parse() else {
            continue;
        };
        let Some((host, path)) = project.split_once('/') else {
            continue;
        };
        let link = Link {
            project: format!("{}/{path}", host.to_ascii_lowercase()),
            kind,
            id,
        };
        if link.valid() && !found.contains(&link) {
            found.push(link);
        }
    }
    found
}

/// A turn-end snapshot, not a process liveness check. No commands or task output are retained.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Background {
    pub tasks: u32,
    pub monitors: u32,
}

impl Background {
    fn from_hook(payload: &serde_json::Value) -> Option<Self> {
        let tasks = payload.get("background_tasks")?.as_array()?;
        if tasks.len() > 1024 {
            return None;
        }
        let mut ids = std::collections::HashSet::new();
        let mut snapshot = Self {
            tasks: 0,
            monitors: 0,
        };
        for task in tasks {
            let id = task.get("id")?.as_str()?;
            let kind = task.get("type")?.as_str()?;
            let status = task.get("status")?.as_str()?;
            if id.is_empty() {
                return None;
            }
            if matches!(status, "running" | "pending") && ids.insert(id) {
                snapshot.tasks += 1;
                snapshot.monitors += u32::from(kind == "monitor");
            }
        }
        Some(snapshot)
    }
}

/// Which process an agent session runs in, as seen by its hooks. Process IDs only mean something
/// on the agent's own host and transport, so lineages are compared within one origin and host.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Lineage {
    /// Ancestors of the hook helper, nearest first. Until `settled`, the front may still hold a
    /// per-invocation wrapper such as the `sh -c` an agent runs its hooks through.
    #[serde(default)]
    pub pids: Vec<u32>,
    /// Set by SessionStart only. A newer value is a new agent process and replaces `pids`.
    #[serde(default)]
    pub at: u64,
    /// Two hook reports agreed on `pids`, so only long-lived processes remain.
    #[serde(default)]
    pub settled: bool,
}

impl Lineage {
    const MAX: usize = 32;

    fn merge(&mut self, incoming: &Lineage) {
        if incoming.pids.is_empty() || (incoming.at != 0 && incoming.at < self.at) {
            return;
        }
        if self.pids.is_empty() || incoming.at > self.at || (incoming.settled && !self.settled) {
            let at = self.at.max(incoming.at);
            *self = incoming.clone();
            self.at = at;
            return;
        }
        let shared = self
            .pids
            .iter()
            .rev()
            .zip(incoming.pids.iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        if shared == 0 || (self.settled && shared < self.pids.len()) {
            // Same session ID from another process and no SessionStart: start over.
            self.pids = incoming.pids.clone();
            self.settled = incoming.settled;
        } else {
            self.pids.drain(..self.pids.len() - shared);
            self.settled = true;
        }
    }

    fn ends_with(&self, other: &Lineage) -> bool {
        self.pids.ends_with(&other.pids)
    }
}

/// The session that started this one. Scoped to the same origin and host as the child.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Parent {
    pub tool: Tool,
    pub session: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub origin: String,
    pub tool: Tool,
    pub session: String,
    pub host: String,
    pub cwd: String,
    /// Main worktree of the Git repository containing `cwd`; empty outside a repository.
    #[serde(default)]
    pub repo: String,
    /// Checked-out branch in `cwd`; empty outside a repository or on a detached HEAD.
    #[serde(default)]
    pub branch: String,
    /// The repository's `origin` as `host/path`, without scheme, credentials or `.git`; empty
    /// if it has none. Unlike `repo`, it names the same repository on every host.
    #[serde(default)]
    pub remote: String,
    #[serde(default)]
    pub lineage: Lineage,
    #[serde(default)]
    pub parent: Option<Parent>,
    /// When `parent` was decided, including the decision that there is none. Zero is undecided.
    #[serde(default)]
    pub parent_at: u64,
    pub pane: Option<u64>,
    pub state: State,
    pub state_at: u64,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub prompt_at: u64,
    #[serde(default)]
    pub response: String,
    #[serde(default)]
    pub response_at: u64,
    /// Found in the whole response, of which `response` may be only the beginning.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    pub briefing: Option<Briefing>,
    #[serde(default)]
    pub briefing_at: u64,
    /// Outside `briefing`, whose schema is closed: a build that predates this field still
    /// accepts the report and merely loses the extras.
    #[serde(default)]
    pub declared: Option<Declared>,
    #[serde(default)]
    pub declared_at: u64,
    #[serde(default)]
    pub background: Option<Background>,
    #[serde(default)]
    pub background_at: u64,
    #[serde(default)]
    pub dismissed: u64,
}

impl Record {
    pub fn key(&self) -> String {
        serde_json::to_string(&(&self.origin, &self.host, self.tool, &self.session)).unwrap()
    }
    pub fn revision(&self) -> u64 {
        self.state_at
            .max(self.prompt_at)
            .max(self.response_at)
            .max(self.briefing_at)
            .max(self.background_at)
    }
    pub fn visible(&self) -> bool {
        self.revision() > self.dismissed
    }
    /// Lifecycle-only records still help resolve process ancestry, but do not describe work
    /// to show in the overview. An approval request is actionable even without an excerpt.
    pub fn has_content(&self) -> bool {
        !self.prompt.trim().is_empty()
            || !self.response.trim().is_empty()
            || self.briefing.is_some()
            || self.state == State::NeedsYou
            || self.declared.as_ref().is_some_and(|d| {
                !d.waits.is_empty() || !d.todos.is_empty() || !d.tickets.is_empty()
            })
    }
    pub fn listed(&self) -> bool {
        self.visible() && self.has_content()
    }
    /// Whether it is still open if this session is a sub-agent. Saved contexts wait for the
    /// answer so a sub-agent's first hook cannot replace its parent as the pane's session.
    pub fn parent_pending(&self) -> bool {
        self.parent_at == 0 && !self.lineage.pids.is_empty()
    }
    /// The waits this session declared that still stand: not while it works again or has
    /// ended, and not once the user has prompted it since the report.
    pub fn standing_waits(&self) -> &[Wait] {
        match &self.declared {
            Some(declared)
                if !matches!(self.state, State::Working | State::Ended)
                    && self.declared_at >= self.prompt_at =>
            {
                &declared.waits
            }
            _ => &[],
        }
    }
    /// The merge requests and pipelines the agent last gave the address of, what it waits for
    /// first. `response` is searched too, for reports from a helper that predates `links`.
    pub fn mentioned(&self) -> Vec<Link> {
        let mut response = self.response.as_str();
        if response.chars().count() >= EXCERPT {
            // A number cut short names another pipeline.
            response = response
                .rsplit_once(char::is_whitespace)
                .map_or("", |(whole, _)| whole);
        }
        let waits = self.declared.iter().flat_map(|d| &d.waits);
        let briefing = self.briefing.iter().flat_map(|b| [&b.next, &b.summary]);
        let mut found = Vec::new();
        for link in waits
            .flat_map(|w| links(&w.target))
            .chain(self.links.iter().cloned())
            .chain(links(response))
            .chain(briefing.flat_map(|text| links(text)))
        {
            if found.len() < Link::MAX && !found.contains(&link) {
                found.push(link);
            }
        }
        found
    }
    pub fn parent_key(&self) -> Option<String> {
        let parent = self.parent.as_ref()?;
        Some(
            serde_json::to_string(&(&self.origin, &self.host, parent.tool, &parent.session))
                .unwrap(),
        )
    }
    pub fn valid(&self) -> bool {
        !self.origin.is_empty()
            && valid_text(&self.origin, 1024)
            && !self.session.is_empty()
            && valid_text(&self.session, 256)
            && valid_text(&self.host, 256)
            && valid_text(&self.cwd, 4096)
            && valid_text(&self.repo, 4096)
            && valid_text(&self.branch, 256)
            && valid_text(&self.remote, 512)
            && self.lineage.pids.len() <= Lineage::MAX
            && self
                .parent
                .as_ref()
                .is_none_or(|p| !p.session.is_empty() && valid_text(&p.session, 256))
            && valid_text(&self.prompt, 8192)
            && valid_text(&self.response, 8192)
            && self.links.len() <= Link::MAX
            && self.links.iter().all(Link::valid)
            && self.briefing.as_ref().is_none_or(Briefing::valid)
            && self.declared.as_ref().is_none_or(Declared::valid)
            && self
                .background
                .as_ref()
                .is_none_or(|b| b.monitors <= b.tasks && b.tasks <= 1024)
            && self.revision() > 0
    }
}

// Travels inside the existing opaque Notify frame. Old clients ignore this JSON payload.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "record")]
pub enum Message {
    #[serde(rename = "potty_session_overview_v1")]
    Record(Record),
}

impl Message {
    pub fn parse(json: &str) -> Option<Record> {
        if json.len() > MAX_WIRE {
            return None;
        }
        let Self::Record(record) = serde_json::from_str(json).ok()?;
        record.valid().then_some(record)
    }
    pub fn json(record: Record) -> String {
        serde_json::to_string(&Self::Record(record)).unwrap()
    }
}

#[derive(Default)]
pub struct Store {
    pub records: BTreeMap<String, Record>,
}

impl Store {
    pub fn merge(&mut self, incoming: Record) {
        if !incoming.valid() {
            return;
        }
        let key = incoming.key();
        if let Some(old) = self.records.get_mut(&key) {
            // A redelivered report is not a second observation of the process tree.
            if incoming.state_at > old.state_at
                || incoming.lineage.at > old.lineage.at
                || incoming.lineage.settled
            {
                old.lineage.merge(&incoming.lineage);
            }
            if incoming.parent_at > old.parent_at {
                old.parent = incoming.parent.clone();
                old.parent_at = incoming.parent_at;
            }
            if incoming.state_at > old.state_at {
                old.state = incoming.state;
                old.state_at = incoming.state_at;
                old.pane = incoming.pane;
                old.cwd = incoming.cwd.clone();
                old.repo = incoming.repo.clone();
                old.branch = incoming.branch.clone();
                old.remote = incoming.remote.clone();
                old.host = incoming.host.clone();
            }
            if incoming.prompt_at > old.prompt_at {
                old.prompt = incoming.prompt;
                old.prompt_at = incoming.prompt_at;
            }
            if incoming.response_at > old.response_at {
                old.response = incoming.response;
                old.links = incoming.links;
                old.response_at = incoming.response_at;
            }
            if incoming.briefing_at > old.briefing_at {
                old.briefing = incoming.briefing;
                old.briefing_at = incoming.briefing_at;
            }
            if incoming.declared_at > old.declared_at {
                old.declared = incoming.declared;
                old.declared_at = incoming.declared_at;
            }
            if incoming.background_at > old.background_at {
                old.background = incoming.background;
                old.background_at = incoming.background_at;
            }
            old.dismissed = old.dismissed.max(incoming.dismissed);
        } else {
            self.records.insert(key.clone(), incoming);
        }
        self.resolve_parent(&key);
        while self.records.len() > MAX_RECORDS {
            let key = self
                .records
                .iter()
                .min_by_key(|(_, r)| r.revision())
                .unwrap()
                .0
                .clone();
            self.records.remove(&key);
        }
    }
}

impl Store {
    /// Decide once, as soon as the session's lineage has settled, whether another live session
    /// started it. A session in a descendant process is a child whatever its parent is doing.
    /// One sharing the parent's process is a child only if the parent was mid-turn, which is
    /// what separates an in-process sub-agent from a fresh conversation in the same program.
    fn resolve_parent(&mut self, key: &str) {
        let Some(child) = self.records.get(key) else {
            return;
        };
        if child.parent_at != 0 || !child.lineage.settled {
            return;
        }
        let candidates = self.records.iter().filter(|(k, r)| {
            k.as_str() != key
                && r.origin == child.origin
                && r.host == child.host
                && r.state != State::Ended
                && r.lineage.settled
                && child.lineage.ends_with(&r.lineage)
        });
        let parent = candidates
            .filter(|(_, r)| {
                r.lineage.pids.len() < child.lineage.pids.len()
                    || (matches!(r.state, State::Working | State::NeedsYou)
                        && r.lineage.at != 0
                        && r.lineage.at < child.lineage.at)
            })
            // Nearest process first; within one process, the session that has been there longest.
            .max_by_key(|(_, r)| {
                let started = if r.lineage.at == 0 {
                    u64::MAX
                } else {
                    r.lineage.at
                };
                (r.lineage.pids.len(), std::cmp::Reverse(started))
            })
            .map(|(_, r)| Parent {
                tool: r.tool,
                session: r.session.clone(),
            });
        let child = self.records.get_mut(key).unwrap();
        child.parent = parent;
        child.parent_at = now();
    }

    /// Sessions whose parent is `key`, for display under it.
    pub fn children(&self, key: &str) -> impl Iterator<Item = &Record> {
        self.records
            .values()
            .filter(move |r| r.parent_key().as_deref() == Some(key))
    }
}

/// Ancestors of this process, nearest first. Empty where the platform offers no cheap answer.
pub fn ancestors() -> Vec<u32> {
    let mut pids = Vec::new();
    #[cfg(target_os = "linux")]
    {
        let mut pid = "self".to_owned();
        while pids.len() < Lineage::MAX {
            // The command name may contain spaces and parentheses; fields resume after the last.
            let Some(parent) = std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|s| {
                    s.rsplit_once(')')?
                        .1
                        .split_whitespace()
                        .nth(1)?
                        .parse::<u32>()
                        .ok()
                })
            else {
                break;
            };
            if parent <= 1 {
                break;
            }
            pids.push(parent);
            pid = parent.to_string();
        }
    }
    pids
}

/// What Git's own files say about a working directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Git {
    pub repo: String,
    pub branch: String,
    pub remote: String,
}

/// The main worktree, checked-out branch and `origin` for `cwd`, read without running Git.
pub fn git(cwd: &std::path::Path) -> Option<Git> {
    let read = |p: &std::path::Path, max: u64| {
        let meta = std::fs::metadata(p).ok()?;
        (meta.is_file() && meta.len() <= max)
            .then(|| std::fs::read_to_string(p).ok())
            .flatten()
    };
    let (dir, dot) = cwd
        .ancestors()
        .take(64)
        .map(|dir| (dir, dir.join(".git")))
        .find(|(_, dot)| dot.exists())?;
    // A linked worktree or submodule has a `.git` file pointing at its own Git directory.
    let git_dir = if dot.is_dir() {
        dot
    } else {
        dir.join(read(&dot, 4096)?.trim().strip_prefix("gitdir:")?.trim())
    };
    // Linked worktrees share the main repository's Git directory; name the item after that one.
    let (repo, common) = match read(&git_dir.join("commondir"), 4096) {
        Some(rel) => {
            let common = git_dir.join(rel.trim());
            let common = common.canonicalize().unwrap_or(common);
            match common.parent() {
                Some(parent) if common.file_name().is_some_and(|n| n == ".git") => {
                    (parent.to_path_buf(), common)
                }
                _ => (common.clone(), common),
            }
        }
        None => (dir.to_path_buf(), git_dir.clone()),
    };
    let head = read(&git_dir.join("HEAD"), 4096)?;
    let branch = head
        .trim()
        .strip_prefix("ref: refs/heads/")
        .unwrap_or_default();
    let repo = repo.to_string_lossy();
    let remote = read(&common.join("config"), 256 * 1024)
        .and_then(|config| origin(&config))
        .unwrap_or_default();
    (valid_text(&repo, 4096) && valid_text(branch, 256)).then(|| Git {
        repo: repo.into_owned(),
        branch: branch.to_owned(),
        remote,
    })
}

/// `remote.origin.url` from a Git config file, normalized. Includes are not followed.
fn origin(config: &str) -> Option<String> {
    let mut inside = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            let section: String = line.chars().filter(|c| !c.is_whitespace()).collect();
            inside = section.eq_ignore_ascii_case("[remote\"origin\"]");
        } else if inside
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            return remote(value.trim().trim_matches('"'));
        }
    }
    None
}

/// `host/path` for a remote URL in any of Git's spellings. Never keeps a user name, password
/// or token; a local path is not a remote and yields nothing.
pub fn remote(url: &str) -> Option<String> {
    let (authority, path) = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?,
        // The scp-like form `user@host:path`. A single letter is a Windows drive instead.
        None => url
            .split_once(':')
            .filter(|(host, _)| host.len() > 1 && !host.contains(['/', '\\']))?,
    };
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = host.split(':').next()?.to_ascii_lowercase();
    let path = path.trim_matches('/');
    let path = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/');
    let remote = format!("{host}/{path}");
    (!host.is_empty()
        && !path.is_empty()
        && valid_text(&remote, 512)
        && !remote.contains(char::is_whitespace))
    .then_some(remote)
}

/// Normalize only documented root-session events. Missing identities never create fake sessions.
pub fn hook(
    tool: Tool,
    payload: &serde_json::Value,
    origin: String,
    host: String,
    pane: Option<u64>,
) -> Option<Record> {
    if tool == Tool::Other || payload.get("agent_id").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let event = payload.get("hook_event_name")?.as_str()?;
    let state = match event {
        "SessionStart" => State::Unknown,
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" => State::Working,
        "PermissionRequest" => State::NeedsYou,
        "Stop" => State::ResponseReady,
        "SessionEnd" => State::Ended,
        "Interrupt" | "StopFailure" => State::Unknown,
        _ => return None,
    };
    let ts = now();
    let mut record = Record {
        origin,
        tool,
        session: payload.get("session_id")?.as_str()?.to_owned(),
        host,
        cwd: payload
            .get("cwd")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned(),
        repo: String::new(),
        branch: String::new(),
        remote: String::new(),
        lineage: Lineage::default(),
        parent: None,
        parent_at: 0,
        pane,
        state,
        state_at: ts,
        prompt: String::new(),
        prompt_at: 0,
        response: String::new(),
        response_at: 0,
        links: Vec::new(),
        briefing: None,
        briefing_at: 0,
        declared: None,
        declared_at: 0,
        background: None,
        background_at: 0,
        dismissed: 0,
    };
    if event == "UserPromptSubmit" {
        record.prompt = excerpt(
            payload
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or_default(),
            EXCERPT,
        );
        record.prompt_at = ts;
    }
    if event == "Stop" {
        let response = payload
            .get("last_assistant_message")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        record.response = excerpt(response, EXCERPT);
        record.links = links(response);
        record.links.truncate(Link::MAX);
        record.response_at = ts;
    }
    if tool == Tool::Claude && matches!(event, "Stop" | "SessionStart" | "SessionEnd") {
        record.background_at = ts;
        if event == "Stop" {
            record.background = Background::from_hook(payload);
        }
    }
    record.valid().then_some(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_snapshots_are_independent_and_missing_is_not_zero() {
        let stop = |extra: serde_json::Value| {
            let mut payload = serde_json::json!({"hook_event_name":"Stop", "session_id":"a"});
            payload
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            hook(
                Tool::Claude,
                &payload,
                "origin".into(),
                "host".into(),
                Some(1),
            )
            .unwrap()
        };
        let running = stop(serde_json::json!({"background_tasks":[
            {"id":"shell", "type":"shell", "status":"running", "command":"sensitive"},
            {"id":"watch", "type":"monitor", "status":"pending"},
            {"id":"watch", "type":"monitor", "status":"pending"},
            {"id":"done", "type":"shell", "status":"completed"}
        ]}));
        assert_eq!(running.state, State::ResponseReady);
        assert_eq!(
            running.background,
            Some(Background {
                tasks: 2,
                monitors: 1
            })
        );
        let wire = Message::json(running.clone());
        assert!(!wire.contains("sensitive"));
        assert_eq!(
            Message::parse(&wire).unwrap().background,
            running.background
        );
        let mut store = Store::default();
        store.merge(running.clone());
        let mut working = running.clone();
        working.state = State::Working;
        working.state_at += 1;
        working.background = None;
        working.background_at = 0;
        store.merge(working);
        assert_eq!(store.records[&running.key()].background, running.background);
        let empty = stop(serde_json::json!({"background_tasks":[]}));
        assert_eq!(
            empty.background,
            Some(Background {
                tasks: 0,
                monitors: 0
            })
        );
        store.merge(empty.clone());
        store.merge(running.clone());
        assert_eq!(store.records[&running.key()].background, empty.background);
        for extra in [
            serde_json::json!({}),
            serde_json::json!({"background_tasks":[{}]}),
        ] {
            let unknown = stop(extra);
            store.merge(unknown.clone());
            assert!(store.records[&unknown.key()].background.is_none());
            assert!(unknown.background_at > 0);
        }
        for event in ["SessionStart", "SessionEnd"] {
            let reset = hook(
                Tool::Claude,
                &serde_json::json!({"hook_event_name":event, "session_id":"a"}),
                "origin".into(),
                "host".into(),
                Some(1),
            )
            .unwrap();
            assert!(reset.background.is_none());
            assert!(reset.background_at > running.background_at);
        }
        let mut legacy = serde_json::to_value(running).unwrap();
        legacy.as_object_mut().unwrap().remove("background");
        legacy.as_object_mut().unwrap().remove("background_at");
        let legacy: Record = serde_json::from_value(legacy).unwrap();
        assert!(legacy.valid());
        assert!(legacy.background.is_none());
        assert_eq!(legacy.background_at, 0);
    }
    /// One hook report from a session whose helper saw `pids` above it, at logical time `at`.
    fn report(session: &str, event: &str, pids: &[u32], at: u64) -> Record {
        let payload = serde_json::json!({"hook_event_name":event, "session_id":session});
        let mut record = hook(Tool::Claude, &payload, "o".into(), "h".into(), Some(1)).unwrap();
        record.state_at = at;
        record.lineage = Lineage {
            pids: pids.to_vec(),
            at: if event == "SessionStart" { at } else { 0 },
            settled: false,
        };
        record
    }
    fn key(session: &str) -> String {
        report(session, "Stop", &[], 1).key()
    }
    /// A root agent in process 100, started from shell 10 under terminal 5, now mid-turn.
    fn root() -> Store {
        let mut store = Store::default();
        store.merge(report("root", "SessionStart", &[900, 100, 10, 5], 1));
        assert!(store.records[&key("root")].parent_pending());
        store.merge(report("root", "PreToolUse", &[901, 100, 10, 5], 2));
        let root = &store.records[&key("root")];
        assert_eq!(
            root.lineage.pids,
            [100, 10, 5],
            "the hook wrapper is dropped"
        );
        assert!(root.lineage.settled && root.parent.is_none() && !root.parent_pending());
        store
    }

    #[test]
    fn an_agent_started_by_another_agents_process_is_its_child() {
        let mut store = root();
        store.merge(report(
            "child",
            "SessionStart",
            &[950, 200, 150, 100, 10, 5],
            3,
        ));
        assert!(
            store.records[&key("child")].parent_pending(),
            "one report cannot tell a wrapper from the agent"
        );
        store.merge(report(
            "child",
            "PreToolUse",
            &[951, 200, 150, 100, 10, 5],
            4,
        ));
        let child = store.records[&key("child")].clone();
        assert_eq!(child.parent_key(), Some(key("root")));
        assert_eq!(store.children(&key("root")).count(), 1);
        // A grandchild belongs to the nearest agent, not to the root.
        store.merge(report(
            "grand",
            "SessionStart",
            &[960, 300, 200, 150, 100, 10, 5],
            5,
        ));
        store.merge(report(
            "grand",
            "Stop",
            &[961, 300, 200, 150, 100, 10, 5],
            6,
        ));
        assert_eq!(
            store.records[&key("grand")].parent_key(),
            Some(key("child"))
        );
        // The decision is kept when the parent later ends or the child reports again.
        store.merge(report("root", "SessionEnd", &[902, 100, 10, 5], 7));
        store.merge(report("child", "Stop", &[952, 200, 150, 100, 10, 5], 8));
        assert_eq!(store.records[&key("child")].parent, child.parent);
        // A client that receives the daemon's records adopts its decision without redoing it.
        let mut client = Store::default();
        client.merge(store.records[&key("child")].clone());
        assert_eq!(client.records[&key("child")].parent, child.parent);
        let wire = Message::json(child.clone());
        assert_eq!(Message::parse(&wire).unwrap().parent, child.parent);
    }

    #[test]
    fn a_later_session_from_the_same_shell_is_not_a_child() {
        // The first agent was killed without a SessionEnd, so it still reads as working.
        let mut store = root();
        store.merge(report("next", "SessionStart", &[910, 400, 10, 5], 3));
        store.merge(report("next", "PreToolUse", &[911, 400, 10, 5], 4));
        let next = &store.records[&key("next")];
        assert!(next.parent.is_none() && !next.parent_pending());
        // Sessions on another transport or host never relate, whatever their process IDs.
        for (origin, host) in [("other", "h"), ("o", "other")] {
            for (event, pids, at) in [
                ("SessionStart", [950, 200, 100, 10, 5], 5),
                ("PreToolUse", [951, 200, 100, 10, 5], 6),
            ] {
                let mut record = report("elsewhere", event, &pids, at);
                record.origin = origin.into();
                record.host = host.into();
                store.merge(record);
            }
        }
        assert!(store.records.values().all(|r| r.parent.is_none()));
    }

    #[test]
    fn a_session_sharing_the_process_is_a_child_only_while_its_parent_is_mid_turn() {
        let mut store = root();
        store.merge(report("sub", "SessionStart", &[920, 100, 10, 5], 3));
        store.merge(report("sub", "PreToolUse", &[921, 100, 10, 5], 4));
        assert_eq!(store.records[&key("sub")].parent_key(), Some(key("root")));
        // A second sub-agent attaches to the session that owns the process, not to its sibling.
        store.merge(report("sub2", "SessionStart", &[922, 100, 10, 5], 5));
        store.merge(report("sub2", "PreToolUse", &[923, 100, 10, 5], 6));
        assert_eq!(store.records[&key("sub2")].parent_key(), Some(key("root")));

        // The same program starting a fresh conversation after the turn ended is a new root.
        let mut store = root();
        store.merge(report("root", "Stop", &[902, 100, 10, 5], 3));
        store.merge(report("fresh", "SessionStart", &[930, 100, 10, 5], 4));
        store.merge(report("fresh", "UserPromptSubmit", &[931, 100, 10, 5], 5));
        assert!(store.records[&key("fresh")].parent.is_none());
        // So is one that replaced an ended session in that process.
        let mut store = root();
        store.merge(report("root", "SessionEnd", &[902, 100, 10, 5], 3));
        store.merge(report("cleared", "SessionStart", &[930, 100, 10, 5], 4));
        store.merge(report("cleared", "PreToolUse", &[931, 100, 10, 5], 5));
        assert!(store.records[&key("cleared")].parent.is_none());
    }

    #[test]
    fn lineage_ignores_redelivery_and_follows_a_session_into_a_new_process() {
        let mut store = Store::default();
        let start = report("a", "SessionStart", &[900, 100, 10, 5], 1);
        store.merge(start.clone());
        store.merge(start);
        assert!(
            !store.records[&key("a")].lineage.settled,
            "the same report twice is one observation"
        );
        store.merge(report("a", "PreToolUse", &[901, 100, 10, 5], 2));
        assert_eq!(store.records[&key("a")].lineage.pids, [100, 10, 5]);
        // Resumed elsewhere with no SessionStart: start over instead of keeping only the shell.
        store.merge(report("a", "PreToolUse", &[990, 400, 10, 5], 3));
        assert!(!store.records[&key("a")].lineage.settled);
        store.merge(report("a", "PreToolUse", &[991, 400, 10, 5], 4));
        assert_eq!(store.records[&key("a")].lineage.pids, [400, 10, 5]);
        // A SessionStart replaces the process outright, and a stale one is ignored.
        store.merge(report("a", "SessionStart", &[995, 500, 10, 5], 5));
        assert_eq!(store.records[&key("a")].lineage.pids, [995, 500, 10, 5]);
        let mut stale = report("a", "SessionStart", &[900, 100, 10, 5], 1);
        stale.state_at = 6;
        store.merge(stale);
        assert_eq!(store.records[&key("a")].lineage.pids, [995, 500, 10, 5]);
        // Reports without process information change nothing and leave nothing pending.
        let mut legacy = serde_json::to_value(report("old", "Stop", &[], 1)).unwrap();
        for field in ["lineage", "parent", "parent_at", "repo", "branch"] {
            legacy.as_object_mut().unwrap().remove(field);
        }
        let legacy: Record = serde_json::from_value(legacy).unwrap();
        assert!(legacy.valid() && !legacy.parent_pending());
        store.merge(legacy);
        assert!(store.records[&key("old")].parent.is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ancestors_start_at_the_parent_process() {
        let pids = ancestors();
        assert_eq!(pids.first(), Some(&std::os::unix::process::parent_id()));
        assert!(!pids.contains(&std::process::id()) && !pids.contains(&1));
    }

    #[test]
    fn git_reads_branch_and_main_worktree_without_running_git() {
        let base = std::env::temp_dir().join(format!("potty-git-{}-{}", std::process::id(), now()));
        let write = |path: std::path::PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let main = base.join("main");
        write(
            main.join(".git/HEAD"),
            "ref: refs/heads/feature/PTT-128-dashboard\n",
        );
        std::fs::create_dir_all(main.join("src/deep")).unwrap();
        let main = main.canonicalize().unwrap();
        let repo = main.to_string_lossy().into_owned();
        let found = |branch: &str, remote: &str| {
            Some(Git {
                repo: repo.clone(),
                branch: branch.into(),
                remote: remote.into(),
            })
        };
        assert_eq!(
            git(&main.join("src/deep")),
            found("feature/PTT-128-dashboard", "")
        );
        write(
            main.join(".git/config"),
            "[core]\n\turl = wrong\n[remote \"upstream\"]\n\turl = https://example.com/up/stream.git\n\
             [remote \"origin\"]\n\turl = https://user:secret@GitLab.example.com:8443/group/sub/app.git\n\
             \tfetch = +refs/heads/*:refs/remotes/origin/*\n",
        );
        let remote = "gitlab.example.com/group/sub/app";
        assert_eq!(git(&main), found("feature/PTT-128-dashboard", remote));
        // A linked worktree reports its own branch and the repository it belongs to.
        let linked = base.join("linked");
        let private = main.join(".git/worktrees/linked");
        write(private.join("HEAD"), "ref: refs/heads/fix/replay\n");
        write(private.join("commondir"), "../..\n");
        write(
            linked.join(".git"),
            &format!("gitdir: {}\n", private.display()),
        );
        assert_eq!(git(&linked), found("fix/replay", remote));
        // A detached HEAD has no branch; outside a repository there is nothing to report.
        write(
            main.join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        );
        assert_eq!(git(&main), found("", remote));
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        // The temporary directory itself may sit inside a checkout on a developer machine.
        if !base.ancestors().any(|dir| dir.join(".git").exists()) {
            assert_eq!(git(&outside), None);
        }
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn remotes_normalize_to_one_name_and_never_keep_credentials() {
        for url in [
            "git@gitlab.example.com:group/app.git",
            "ssh://git@gitlab.example.com:2222/group/app.git",
            "https://gitlab.example.com/group/app",
            "https://oauth2:glpat-secret@GitLab.Example.com/group/app.git/",
            "git://gitlab.example.com/group/app.git",
        ] {
            assert_eq!(
                remote(url).as_deref(),
                Some("gitlab.example.com/group/app"),
                "{url}"
            );
        }
        for url in [
            "/srv/git/app.git",
            "../app",
            "file:///srv/git/app.git",
            "C:\\repos\\app",
            "https://gitlab.example.com/",
            "",
        ] {
            assert_eq!(remote(url), None, "{url}");
        }
    }

    fn sample() -> Record {
        hook(Tool::Codex, &serde_json::json!({"hook_event_name":"UserPromptSubmit", "session_id":"a", "prompt":"Fix it"}), "origin".into(), "host".into(), Some(1)).unwrap()
    }
    #[test]
    fn replay_and_late_hooks_preserve_briefings_and_dismissals() {
        let mut store = Store::default();
        let original = sample();
        let mut report = original.clone();
        report.briefing = Some(Briefing {
            title: "Fix".into(),
            summary: "Testing".into(),
            ..Default::default()
        });
        report.briefing_at = original.state_at + 1;
        store.merge(report.clone());
        let mut dismissed = report.clone();
        dismissed.dismissed = dismissed.revision();
        store.merge(dismissed);
        store.merge(original.clone());
        store.merge(report);
        assert!(!store.records[&original.key()].visible());
        let mut next = original.clone();
        next.state_at += 2;
        store.merge(next);
        let result = &store.records[&original.key()];
        assert!(result.visible());
        assert!(result.briefing.is_some());
    }
    #[test]
    fn both_tools_stop_means_response_not_task_completion() {
        for tool in [Tool::Codex, Tool::Claude] {
            let payload = serde_json::json!({"session_id":"s", "hook_event_name":"Stop", "last_assistant_message":"Need your decision"});
            let record = hook(tool, &payload, "o".into(), "h".into(), None).unwrap();
            assert_eq!(record.state, State::ResponseReady);
            assert_eq!(record.response, "Need your decision");
            assert!(Message::parse(&Message::json(record)).is_some());
        }
        assert!(
            hook(
                Tool::Codex,
                &serde_json::json!({"hook_event_name":"Stop"}),
                "o".into(),
                "h".into(),
                None
            )
            .is_none()
        );
    }
    #[test]
    fn a_report_keeps_its_briefing_strict_and_trims_the_structured_extras() {
        let report: Report = serde_json::from_value(serde_json::json!({
            "title":"PTT-128: Dashboard", "summary":"Merge request opened.", "next":"Waiting for CI.",
            "waits":[
                {"on":"pipeline", "target":"https://gitlab.example.com/g/app/-/pipelines/7", "note":"e2e"},
                {"on":"a_kind_from_the_future", "note":"  spaced \n out  "},
                {"target":"x".repeat(600)},
                {}, {}, {"on":"user"}
            ],
            "todos":["  Test the build by hand  ", "", "é".repeat(200), "4", "5", "6", "7"],
            "tickets":["PTT-128", " ", "PTT-140"]
        }))
        .unwrap();
        let (briefing, declared) = report.split();
        assert!(briefing.valid() && declared.valid());
        assert_eq!(briefing.next, "Waiting for CI.");
        assert_eq!(declared.waits.len(), 5, "the sixth wait is dropped");
        assert_eq!(declared.waits[0].on, WaitOn::Pipeline);
        assert_eq!(
            (declared.waits[1].on, declared.waits[1].note.as_str()),
            (WaitOn::Other, "spaced  out")
        );
        assert_eq!(
            declared.waits[2].target, "",
            "an over-long address is dropped, not cut"
        );
        assert_eq!(declared.todos.len(), 5);
        assert_eq!(declared.todos[0], "Test the build by hand");
        assert_eq!(declared.todos[1].len(), 300, "cut at a character boundary");
        assert_eq!(declared.tickets, ["PTT-128", "PTT-140"]);
        // A misspelled field is still an error the agent sees, as before.
        assert!(
            serde_json::from_str::<Report>(r#"{"title":"t","summary":"s","todo":["x"]}"#).is_err()
        );

        // Reports replace each other, and a build without the field keeps the briefing.
        let mut store = Store::default();
        let mut first = sample();
        first.briefing = Some(briefing);
        first.briefing_at = first.state_at + 1;
        first.declared = Some(declared.clone());
        first.declared_at = first.briefing_at;
        store.merge(sample());
        store.merge(first.clone());
        assert_eq!(store.records[&first.key()].declared, Some(declared));
        let mut second = first.clone();
        second.declared = Some(Declared::default());
        second.declared_at += 1;
        store.merge(second);
        store.merge(first.clone());
        assert_eq!(
            store.records[&first.key()].declared,
            Some(Declared::default())
        );
        let mut old = serde_json::to_value(Message::Record(first)).unwrap();
        old["record"].as_object_mut().unwrap().remove("declared");
        old["record"].as_object_mut().unwrap().remove("declared_at");
        let old = Message::parse(&old.to_string()).unwrap();
        assert!(old.briefing.is_some() && old.declared.is_none());
    }

    #[test]
    fn merge_request_and_pipeline_addresses_are_found_in_what_agents_write() {
        let link = |project: &str, kind, id| Link {
            project: project.into(),
            kind,
            id,
        };
        use LinkKind::{MergeRequest, Pipeline};
        let app = "gitlab.example.com/group/sub.team/my_app";
        assert_eq!(
            links(
                "Pushed. See [!482](https://GitLab.example.com/group/sub.team/my_app/-/merge_requests/482/diffs#note_1) \
                 and **https://gitlab.example.com/group/sub.team/my_app/-/pipelines/48211**. Again: \
                 <https://gitlab.example.com/group/sub.team/my_app/-/pipelines/48211>, then \
                 https://gitlab.example.com/a/b/-/pipelines/7."
            ),
            [
                link(app, MergeRequest, 482),
                link(app, Pipeline, 48211),
                link("gitlab.example.com/a/b", Pipeline, 7)
            ]
        );
        for other in [
            "http://gitlab.example.com/a/b/-/pipelines/7",
            "https://gitlab.example.com/a/b/-/pipelines/new",
            "https://gitlab.example.com/a/b/-/pipelines",
            "https://gitlab.example.com/a/b/-/jobs/7",
            "https://gitlab.example.com/a/../b/-/pipelines/7",
            "https://gitlab.example.com/-/pipelines/7",
            "https://token@gitlab.example.com/a/b/-/pipelines/7",
            "https://gitlab.example.com/a/b/-/pipelines/0",
        ] {
            assert_eq!(links(other), [], "{other}");
        }

        // The link is past the part of the response that is kept; the hook still finds it.
        let address = "https://gitlab.example.com/a/b/-/pipelines/48211";
        let hook = |message: String| {
            let payload = serde_json::json!({"hook_event_name":"Stop", "session_id":"a",
                "last_assistant_message": message});
            hook(Tool::Claude, &payload, "o".into(), "h".into(), None).unwrap()
        };
        let long = hook(format!("{} {address}", "x".repeat(EXCERPT)));
        assert_eq!(long.mentioned(), links(address));
        // An older helper sends only the excerpt. A number cut short in it is not believed.
        let mut cut = hook(format!("{} {address}", "x".repeat(EXCERPT - 48)));
        assert!(cut.response.ends_with("/4821"));
        cut.links.clear();
        assert_eq!(cut.mentioned(), []);
        let mut short = hook(format!("Started {address}"));
        short.links.clear();
        assert_eq!(short.mentioned(), links(address));
        // A report with many is a listing: what the agent waits for, then the first few.
        let many: String = (1..30)
            .map(|n| format!("https://gitlab.example.com/a/b/-/pipelines/{n} "))
            .collect();
        let mut many = hook(many);
        assert!(many.valid());
        many.declared = Some(Declared {
            waits: vec![Wait {
                target: address.into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let ids: Vec<u64> = many.mentioned().iter().map(|l| l.id).collect();
        assert_eq!(ids, [48211, 1, 2, 3]);
    }

    #[test]
    fn rejects_malformed_briefings() {
        let mut r = sample();
        r.briefing = Some(Briefing {
            title: "\u{1b}[31m".into(),
            summary: "x".into(),
            ..Default::default()
        });
        assert!(Message::parse(&Message::json(r)).is_none());
    }

    #[test]
    fn identity_is_scoped_and_retention_bounded() {
        let record = sample();
        let mut other = record.clone();
        other.tool = Tool::Claude;
        assert_ne!(record.key(), other.key());
        other = record.clone();
        other.origin.push('2');
        assert_ne!(record.key(), other.key());
        other = record.clone();
        other.host.push('2');
        assert_ne!(record.key(), other.key());
        let mut store = Store::default();
        for i in 0..MAX_RECORDS + 10 {
            let mut r = record.clone();
            r.session = i.to_string();
            r.state_at += i as u64;
            store.merge(r);
        }
        assert_eq!(store.records.len(), MAX_RECORDS);
        assert!(!store.records.values().any(|r| r.session == "0"));
    }

    #[test]
    fn hooks_ignore_identified_subagents_and_map_lifecycle_conservatively() {
        for tool in [Tool::Claude, Tool::Codex] {
            for (event, state) in [
                ("PermissionRequest", State::NeedsYou),
                ("PreToolUse", State::Working),
                ("PostToolUse", State::Working),
                ("SessionEnd", State::Ended),
                ("Interrupt", State::Unknown),
                ("StopFailure", State::Unknown),
            ] {
                let mut payload = serde_json::json!({"hook_event_name":event, "session_id":"root"});
                let record = hook(tool, &payload, "o".into(), "h".into(), Some(1)).unwrap();
                assert_eq!(record.state, state);
                payload["agent_id"] = "child".into();
                assert!(hook(tool, &payload, "o".into(), "h".into(), Some(1)).is_none());
            }
        }
    }
}
