//! Work items: the user's unit of work, one layer above agent sessions. Kept on the workstation
//! only, because one item gathers sessions from several hosts and none of them owns it.
use crate::agent::{Link, Record};
use crate::notify::Tool;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::PathBuf,
};

const MAX_ITEMS: usize = 512;
const MAX_MEMBERS: usize = 64;
const MAX_BRANCHES: usize = 16;
const MAX_TICKETS: usize = 16;
const MAX_TODOS: usize = 32;
const MAX_REMOVED_TODOS: usize = 256;
const MAX_DETACHED: usize = 256;
const MAX_LINKS: usize = 8;
const MAX_HIDDEN_LINKS: usize = 64;
const MAX_FILE: u64 = 4 * 1024 * 1024;
/// Branches that many tasks pass through. Working on one says nothing about which item it is.
const SHARED_BRANCHES: &[&str] = &["main", "master", "develop", "trunk"];

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Planned,
    InProgress,
    InReview,
    Verifying,
    Done,
}

impl Stage {
    pub const ALL: [Stage; 5] = [
        Stage::Planned,
        Stage::InProgress,
        Stage::InReview,
        Stage::Verifying,
        Stage::Done,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Stage::Planned => "Planned",
            Stage::InProgress => "In progress",
            Stage::InReview => "In review",
            Stage::Verifying => "Verifying",
            Stage::Done => "Done",
        }
    }
}

/// An agent session, named the way saved contexts name one: the same on every transport.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Session {
    pub host: String,
    pub tool: Tool,
    pub session: String,
}

impl Session {
    pub fn of(record: &Record) -> Self {
        Self {
            host: record.host.clone(),
            tool: record.tool,
            session: record.session.clone(),
        }
    }
    fn valid(&self) -> bool {
        !self.session.is_empty() && text(&self.session, 256) && text(&self.host, 256)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Member {
    #[serde(flatten)]
    pub id: Session,
    /// Its last briefing title, so an item still says what it was after its sessions are gone.
    #[serde(default)]
    pub title: String,
}

/// A branch an item owns. `repo` is the origin as `host/path`, which is the same on every
/// host; a repository without one is named `host:path` and so stays local to that host.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Branch {
    pub repo: String,
    pub branch: String,
}

impl Branch {
    pub fn of(record: &Record) -> Option<Self> {
        if record.branch.is_empty() || (record.remote.is_empty() && record.repo.is_empty()) {
            return None;
        }
        Some(Self {
            repo: if record.remote.is_empty() {
                format!("{}:{}", record.host, record.repo)
            } else {
                record.remote.clone()
            },
            branch: record.branch.clone(),
        })
    }
    fn shared(&self) -> bool {
        SHARED_BRANCHES.contains(&self.branch.as_str())
    }
}

/// Something the user has to do for an item, such as testing a build by hand. It outlives the
/// session that asked for it, and only the user ticks it off or removes it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Todo {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub done: bool,
    /// The session that asked. `None` if the user wrote it.
    #[serde(default)]
    pub from: Option<Session>,
    pub created: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub id: String,
    /// The user's name for it. Empty until they give one; see `title`.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub tickets: Vec<String>,
    #[serde(default)]
    pub branches: Vec<Branch>,
    #[serde(default)]
    pub members: Vec<Member>,
    #[serde(default)]
    pub todos: Vec<Todo>,
    /// Texts the user removed, and finished ones dropped to make room, oldest first. Repeated
    /// agent declarations must not add them again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_todos: Vec<String>,
    /// Merge requests and pipelines its sessions gave the address of, oldest first. They need
    /// not be on one of its branches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    /// Links the user took off the item, and ones dropped to make room.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_links: Vec<Link>,
    /// The user's choice of stage. Without one it follows from what is known; see `stage`.
    #[serde(default)]
    pub stage: Option<Stage>,
    #[serde(default)]
    pub closed: bool,
    /// Kept in the panel's dock, with all its sessions, instead of in the list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub docked: bool,
    pub created: u64,
    pub updated: u64,
}

impl Item {
    pub fn title(&self) -> &str {
        [&self.name]
            .into_iter()
            .chain(self.members.iter().rev().map(|m| &m.title))
            .chain(self.branches.iter().map(|b| &b.branch))
            .find(|s| !s.trim().is_empty())
            .map_or("Work item", String::as_str)
    }
    pub fn stage(&self) -> Stage {
        if self.closed {
            Stage::Done
        } else if let Some(stage) = self.stage {
            stage
        } else if self.members.is_empty() {
            Stage::Planned
        } else {
            Stage::InProgress
        }
    }
    pub fn has(&self, session: &Session) -> bool {
        self.members.iter().any(|m| &m.id == session)
    }
    pub fn open_todos(&self) -> usize {
        self.todos.iter().filter(|t| !t.done).count()
    }
    /// Whether this to-do is new to the item. One that was already ticked off stays known, so
    /// an agent repeating it in every report cannot bring it back.
    fn lacks_todo(&self, text: &str) -> bool {
        let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
        !text.trim().is_empty()
            && !self.todos.iter().any(|t| same(&t.text, text))
            && !self.removed_todos.iter().any(|t| same(t, text))
    }
    /// Add a to-do if there is room, making some by dropping the oldest finished one.
    fn add_todo(&mut self, text: &str, from: Option<Session>, now: u64) -> bool {
        let text = text.trim();
        if text.is_empty()
            || self.todos.iter().any(|t| t.text.eq_ignore_ascii_case(text))
            || (from.is_some() && !self.lacks_todo(text))
            || text.len() > 300
            || text.chars().any(char::is_control)
        {
            return false;
        }
        if self.todos.len() >= MAX_TODOS {
            match self.todos.iter().position(|t| t.done) {
                Some(finished) => self.remove_todo(finished),
                None => return false,
            }
        }
        // An explicit user addition can restore a previously removed to-do.
        self.removed_todos.retain(|t| !t.eq_ignore_ascii_case(text));
        self.todos.push(Todo {
            id: unique_id(),
            text: text.to_owned(),
            done: false,
            from,
            created: now,
        });
        true
    }
    /// Take a to-do off the list but remember its text, forgetting the oldest such text if
    /// there are too many.
    fn remove_todo(&mut self, at: usize) {
        let text = self.todos.remove(at).text;
        self.removed_todos.push(text);
        let excess = self.removed_todos.len().saturating_sub(MAX_REMOVED_TODOS);
        self.removed_todos.drain(..excess);
    }
    fn lacks_link(&self, link: &Link) -> bool {
        link.valid() && !self.links.contains(link) && !self.hidden_links.contains(link)
    }
    fn add_link(&mut self, link: Link) {
        if !self.lacks_link(&link) {
            return;
        }
        if self.links.len() >= MAX_LINKS {
            self.hide_link(0);
        }
        self.links.push(link);
    }
    /// Take a link off but remember it: the session that gave it keeps reporting it.
    fn hide_link(&mut self, at: usize) {
        let link = self.links.remove(at);
        self.hidden_links.push(link);
        let excess = self.hidden_links.len().saturating_sub(MAX_HIDDEN_LINKS);
        self.hidden_links.drain(..excess);
    }
    fn valid(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= 128
            && text(&self.name, 120)
            && self.tickets.len() <= MAX_TICKETS
            && self.tickets.iter().all(|t| !t.is_empty() && text(t, 64))
            && self.branches.len() <= MAX_BRANCHES
            && self
                .branches
                .iter()
                .all(|b| text(&b.repo, 4400) && !b.branch.is_empty() && text(&b.branch, 256))
            && self.links.len() <= MAX_LINKS
            && self.hidden_links.len() <= MAX_HIDDEN_LINKS
            && self.links.iter().chain(&self.hidden_links).all(Link::valid)
            && self.todos.len() <= MAX_TODOS
            && self.removed_todos.len() <= MAX_REMOVED_TODOS
            && self
                .removed_todos
                .iter()
                .all(|t| !t.is_empty() && text(t, 300))
            && self.todos.iter().all(|t| {
                !t.id.is_empty()
                    && t.id.len() <= 64
                    && !t.text.is_empty()
                    && text(&t.text, 300)
                    && t.from.as_ref().is_none_or(Session::valid)
            })
            && self.members.len() <= MAX_MEMBERS
            && self
                .members
                .iter()
                .all(|m| m.id.valid() && text(&m.title, 120))
    }
    /// Ticket keys come from what the user controls: the name and the branch names.
    fn retag(&mut self) {
        let sources = [&self.name]
            .into_iter()
            .chain(self.branches.iter().map(|b| &b.branch));
        for key in sources.flat_map(|s| tickets(s)) {
            if !self.tickets.contains(&key) && self.tickets.len() < MAX_TICKETS {
                self.tickets.push(key);
            }
        }
    }
}

fn text(s: &str, max: usize) -> bool {
    s.len() <= max && !s.chars().any(char::is_control)
}

fn member_title(title: &str) -> String {
    let mut title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    while title.len() > 120 {
        title.pop();
    }
    title
}

/// The issue keys a session says its work is for, keeping only what looks like one.
fn declared_tickets(record: &Record) -> Vec<String> {
    let declared = record.declared.iter().flat_map(|d| &d.tickets);
    declared
        .filter(|key| tickets(key).first() == Some(key))
        .cloned()
        .collect()
}

fn declared_todos(record: &Record) -> &[String] {
    record.declared.as_ref().map_or(&[], |d| &d.todos)
}

/// Issue keys such as `PTT-128`: capitals and digits, a dash, digits.
pub fn tickets(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for word in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-') {
        let mut parts = word.split('-');
        while let (Some(project), Some(number)) = (parts.next(), parts.clone().next()) {
            let key = format!("{project}-{number}");
            if (2..=10).contains(&project.len())
                && project.starts_with(|c: char| c.is_ascii_uppercase())
                && project
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                && (1..=7).contains(&number.len())
                && number.chars().all(|c| c.is_ascii_digit())
                && !found.contains(&key)
            {
                found.push(key);
            }
        }
    }
    found
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub version: u32,
    pub items: BTreeMap<String, Item>,
    /// Sessions the user took out of every item. The automatic rules leave them alone.
    #[serde(default)]
    pub detached: Vec<Session>,
    /// Detached sessions whose older, per-session dock marks should be ignored. Cleared when
    /// the user explicitly docks the session again, without changing its detached membership.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undocked_sessions: Vec<Session>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            version: 1,
            items: BTreeMap::new(),
            detached: Vec::new(),
            undocked_sessions: Vec::new(),
        }
    }
}

/// What a session report does to the items. Decided on a snapshot, applied to the newest one.
#[derive(Debug, PartialEq)]
enum Change {
    /// Already a member: remember a new title, and adopt a branch it moved to.
    Touch {
        item: String,
    },
    Join {
        item: String,
    },
    Create,
}

impl Snapshot {
    fn valid(&self) -> bool {
        self.version == 1
            && self.items.len() <= MAX_ITEMS
            && self
                .items
                .iter()
                .all(|(id, item)| id == &item.id && item.valid())
            && self.detached.len() <= MAX_DETACHED
            && self.detached.iter().all(Session::valid)
            && self.undocked_sessions.len() <= MAX_DETACHED
            && self
                .undocked_sessions
                .iter()
                .all(|s| self.detached.contains(s))
    }
    pub fn item_of(&self, session: &Session) -> Option<&Item> {
        self.items.values().find(|item| item.has(session))
    }
    fn owner(&self, branch: &Branch) -> Option<&Item> {
        // An open item wins over a closed one that used the branch before it.
        self.items
            .values()
            .filter(|item| item.branches.contains(branch))
            .min_by_key(|item| (item.closed, std::cmp::Reverse(item.updated)))
    }

    fn decide(&self, record: &Record) -> Option<Change> {
        // A sub-agent is shown with its parent; it is never a member in its own right.
        if !record.valid()
            || !record.has_content()
            || record.parent.is_some()
            || record.parent_pending()
        {
            return None;
        }
        let session = Session::of(record);
        let title = record
            .briefing
            .as_ref()
            .map_or_else(String::new, |b| member_title(&b.title));
        let branch = Branch::of(record).filter(|b| !b.shared());
        if let Some(item) = self.item_of(&session) {
            let member = item.members.iter().find(|m| m.id == session)?;
            let retitled = !title.is_empty() && member.title != title;
            let moved = branch.as_ref().is_some_and(|b| {
                !item.branches.contains(b)
                    && item.branches.len() < MAX_BRANCHES
                    && self.owner(b).is_none()
            });
            let declares = (item.tickets.len() < MAX_TICKETS
                && declared_tickets(record)
                    .iter()
                    .any(|t| !item.tickets.contains(t)))
                || declared_todos(record).iter().any(|t| {
                    item.lacks_todo(t)
                        && (item.todos.len() < MAX_TODOS || item.todos.iter().any(|t| t.done))
                })
                || record.mentioned().iter().any(|link| item.lacks_link(link));
            return (retitled || moved || declares).then(|| Change::Touch {
                item: item.id.clone(),
            });
        }
        if self.detached.contains(&session) {
            return None;
        }
        // The branch decides first: it is a fact, and what an agent declares is a claim.
        if let Some(item) = branch.as_ref().and_then(|b| self.owner(b)) {
            return Some(Change::Join {
                item: item.id.clone(),
            });
        }
        // Then the tickets the session says it works on, if they point at one open item.
        let declared = declared_tickets(record);
        let mut ticketed = self
            .items
            .values()
            .filter(|item| !item.closed && declared.iter().any(|t| item.tickets.contains(t)));
        if let (Some(item), None) = (ticketed.next(), ticketed.next()) {
            return Some(Change::Join {
                item: item.id.clone(),
            });
        }
        (branch.is_some() || !declared.is_empty()).then_some(Change::Create)
    }

    fn commit(&mut self, change: Change, record: &Record) {
        let now = crate::agent::now();
        let member = Member {
            id: Session::of(record),
            title: record
                .briefing
                .as_ref()
                .map(|b| member_title(&b.title))
                .unwrap_or_default(),
        };
        let branch = Branch::of(record).filter(|b| !b.shared());
        let id = match change {
            Change::Touch { item } | Change::Join { item } => item,
            Change::Create => {
                let id = unique_id();
                self.items.insert(
                    id.clone(),
                    Item {
                        id: id.clone(),
                        created: now,
                        ..Item::default()
                    },
                );
                id
            }
        };
        let free = branch
            .as_ref()
            .is_some_and(|b| self.owner(b).is_none_or(|owner| owner.id == id));
        let Some(item) = self.items.get_mut(&id) else {
            return;
        };
        match item.members.iter_mut().find(|m| m.id == member.id) {
            Some(old) if !member.title.is_empty() => old.title = member.title,
            Some(_) => {}
            None => {
                // New work on a closed item's branch means it was not finished after all.
                item.closed = false;
                if item.stage == Some(Stage::Done) {
                    item.stage = None;
                }
                item.members.push(member);
                let extra = item.members.len().saturating_sub(MAX_MEMBERS);
                item.members.drain(..extra);
            }
        }
        if let Some(branch) = branch
            && free
            && !item.branches.contains(&branch)
            && item.branches.len() < MAX_BRANCHES
        {
            item.branches.push(branch);
        }
        item.retag();
        for ticket in declared_tickets(record) {
            if !item.tickets.contains(&ticket) && item.tickets.len() < MAX_TICKETS {
                item.tickets.push(ticket);
            }
        }
        for todo in declared_todos(record) {
            item.add_todo(todo, Some(Session::of(record)), now);
        }
        for link in record.mentioned() {
            item.add_link(link);
        }
        item.updated = now;
        self.evict();
    }

    fn evict(&mut self) {
        while self.items.len() > MAX_ITEMS {
            let oldest = self
                .items
                .values()
                .min_by_key(|item| (!item.closed, item.updated))
                .map(|item| item.id.clone())
                .unwrap();
            self.items.remove(&oldest);
        }
    }

    fn remove_member(&mut self, session: &Session) -> Option<Member> {
        self.detached.retain(|s| s != session);
        self.undocked_sessions.retain(|s| s != session);
        self.items.values_mut().find_map(|item| {
            let at = item.members.iter().position(|m| &m.id == session)?;
            Some(item.members.remove(at))
        })
    }
}

/// A change the user makes from the panel.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    /// A new, empty item to assign sessions to.
    Create {
        name: String,
    },
    /// Put a session in an item (`None`: a new one of its own).
    Assign {
        session: Session,
        title: String,
        item: Option<String>,
    },
    /// Take a session out of its item and keep the automatic rules from putting it back.
    Detach {
        session: Session,
    },
    /// The user explicitly docks a detached session again, so its own dock mark counts.
    ClearSessionDockOverride {
        session: Session,
    },
    Rename {
        id: String,
        name: String,
    },
    /// A to-do the user wrote themselves.
    AddTodo {
        id: String,
        text: String,
    },
    /// Tick a to-do off, or untick it.
    Todo {
        id: String,
        todo: String,
        done: bool,
    },
    RemoveTodo {
        id: String,
        todo: String,
    },
    Stage {
        id: String,
        stage: Option<Stage>,
    },
    Close {
        id: String,
        closed: bool,
    },
    /// Take a merge request or pipeline an agent linked off an item, for good.
    HideLink {
        id: String,
        link: Link,
    },
    /// Move an item into the dock or back to the list.
    Dock {
        id: String,
        docked: bool,
    },
}

pub struct Repository {
    path: PathBuf,
    pub snapshot: Snapshot,
}

impl Repository {
    pub fn open_default() -> io::Result<Self> {
        let base = std::env::var_os("XDG_DATA_HOME")
            .filter(|p| PathBuf::from(p).is_absolute())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .ok_or_else(|| io::Error::other("No home directory for work items"))?;
        Self::open(base.join("potty/items.json"))
    }

    pub fn open(path: PathBuf) -> io::Result<Self> {
        let mut repo = Self {
            path,
            snapshot: Snapshot::default(),
        };
        repo.transaction(|_| Ok(()))?;
        Ok(repo)
    }

    /// Pick up changes another Potty window made.
    pub fn refresh(&mut self) -> io::Result<()> {
        if let Some(snapshot) = self.read()? {
            self.snapshot = snapshot;
        }
        Ok(())
    }

    fn read(&self) -> io::Result<Option<Snapshot>> {
        let file = match options().read(true).open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if file.metadata()?.len() > MAX_FILE {
            return Err(io::Error::other("Work item file is too large"));
        }
        let mut data = String::new();
        file.take(MAX_FILE + 1).read_to_string(&mut data)?;
        let snapshot: Snapshot = serde_json::from_str(&data).map_err(io::Error::other)?;
        if !snapshot.valid() {
            return Err(io::Error::other("Invalid work item file"));
        }
        Ok(Some(snapshot))
    }

    /// Change the newest stored state under a cross-process lock and replace the file atomically.
    fn transaction(
        &mut self,
        change: impl FnOnce(&mut Snapshot) -> io::Result<()>,
    ) -> io::Result<()> {
        let dir = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("Invalid work item path"))?;
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::symlink_metadata(dir)?;
            if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
                return Err(io::Error::other("Unsafe work item directory"));
            }
        }
        let lock = options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_extension("lock"))?;
        lock.lock()?;
        let mut snapshot = self.read()?.unwrap_or_else(|| self.snapshot.clone());
        change(&mut snapshot)?;
        if !snapshot.valid() {
            return Err(io::Error::other("Work item limits reached"));
        }
        let data = serde_json::to_vec(&snapshot).map_err(io::Error::other)?;
        if data.len() as u64 > MAX_FILE {
            return Err(io::Error::other("Work item storage limit reached"));
        }
        let temp = self.path.with_extension(format!("{}.tmp", unique_id()));
        let result = (|| {
            let mut file = options().write(true).create_new(true).open(&temp)?;
            file.write_all(&data)?;
            file.sync_all()?;
            std::fs::rename(&temp, &self.path)?;
            #[cfg(unix)]
            File::open(dir)?.sync_all()?;
            Ok::<_, io::Error>(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temp);
        }
        result?;
        self.snapshot = snapshot;
        Ok(())
    }

    /// Apply the automatic rules to a session report. `Ok(true)` if the items changed. Most
    /// reports change nothing and touch no file.
    pub fn observe(&mut self, record: &Record) -> io::Result<bool> {
        if self.snapshot.decide(record).is_none() {
            return Ok(false);
        }
        let mut changed = false;
        self.transaction(|snapshot| {
            // Another window may have dealt with this session already.
            if let Some(change) = snapshot.decide(record) {
                snapshot.commit(change, record);
                changed = true;
            }
            Ok(())
        })?;
        Ok(changed)
    }

    pub fn apply(&mut self, edit: &Edit) -> io::Result<()> {
        let now = crate::agent::now();
        let missing = || io::Error::other("That work item no longer exists");
        self.transaction(|snapshot| {
            match edit {
                Edit::Create { name } => {
                    let id = unique_id();
                    let mut item = Item {
                        id: id.clone(),
                        name: name.trim().to_owned(),
                        created: now,
                        updated: now,
                        ..Item::default()
                    };
                    item.retag();
                    snapshot.items.insert(id, item);
                    snapshot.evict();
                }
                Edit::Assign {
                    session,
                    title,
                    item,
                } => {
                    if let Some(id) = item
                        && !snapshot.items.contains_key(id)
                    {
                        return Err(missing());
                    }
                    let member = snapshot.remove_member(session).unwrap_or(Member {
                        id: session.clone(),
                        title: member_title(title),
                    });
                    let id = item.clone().unwrap_or_else(unique_id);
                    let item = snapshot.items.entry(id.clone()).or_insert_with(|| Item {
                        id,
                        created: now,
                        ..Item::default()
                    });
                    item.members.push(member);
                    let extra = item.members.len().saturating_sub(MAX_MEMBERS);
                    item.members.drain(..extra);
                    item.updated = now;
                    snapshot.evict();
                }
                Edit::Detach { session } => {
                    snapshot.remove_member(session);
                    snapshot.detached.push(session.clone());
                    snapshot.undocked_sessions.push(session.clone());
                    let extra = snapshot.detached.len().saturating_sub(MAX_DETACHED);
                    snapshot.detached.drain(..extra);
                    snapshot
                        .undocked_sessions
                        .retain(|s| snapshot.detached.contains(s));
                }
                Edit::ClearSessionDockOverride { session } => {
                    snapshot.undocked_sessions.retain(|s| s != session);
                }
                Edit::Rename { id, name } => {
                    let item = snapshot.items.get_mut(id).ok_or_else(missing)?;
                    item.name = name.trim().to_owned();
                    item.retag();
                    item.updated = now;
                }
                Edit::AddTodo { id, text } => {
                    let item = snapshot.items.get_mut(id).ok_or_else(missing)?;
                    if !item.add_todo(text, None, now) {
                        return Err(io::Error::other(
                            "That to-do is empty, already listed, or the item has too many",
                        ));
                    }
                    item.updated = now;
                }
                Edit::Todo { id, todo, done } => {
                    let item = snapshot.items.get_mut(id).ok_or_else(missing)?;
                    let entry = item.todos.iter_mut().find(|t| &t.id == todo);
                    entry.ok_or_else(missing)?.done = *done;
                    item.updated = now;
                }
                Edit::RemoveTodo { id, todo } => {
                    let item = snapshot.items.get_mut(id).ok_or_else(missing)?;
                    if let Some(at) = item.todos.iter().position(|t| &t.id == todo) {
                        item.remove_todo(at);
                    }
                    item.updated = now;
                }
                Edit::Stage { id, stage } => {
                    let item = snapshot.items.get_mut(id).ok_or_else(missing)?;
                    item.closed = *stage == Some(Stage::Done);
                    item.stage = stage.filter(|s| *s != Stage::Done);
                    item.updated = now;
                }
                Edit::Close { id, closed } => {
                    let item = snapshot.items.get_mut(id).ok_or_else(missing)?;
                    item.closed = *closed;
                    item.updated = now;
                }
                Edit::HideLink { id, link } => {
                    let item = snapshot.items.get_mut(id).ok_or_else(missing)?;
                    if let Some(at) = item.links.iter().position(|l| l == link) {
                        item.hide_link(at);
                    }
                }
                // Not a change to the work, so it does not count for the order of the list.
                Edit::Dock { id, docked } => {
                    let item = snapshot.items.get_mut(id).ok_or_else(missing)?;
                    item.docked = *docked;
                }
            }
            Ok(())
        })
    }
}

fn unique_id() -> String {
    let mut bytes = [0u8; 12];
    if getrandom::fill(&mut bytes).is_err() {
        bytes[..8].copy_from_slice(&crate::agent::now().to_le_bytes());
        bytes[8..].copy_from_slice(&std::process::id().to_le_bytes());
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{self, Briefing, Parent};

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("potty-items-{}", unique_id()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn repo(&self) -> Repository {
            Repository::open(self.0.join("items.json")).unwrap()
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A root session on `host`, working in a checkout of the shared origin on `branch`.
    fn session(name: &str, host: &str, branch: &str) -> Record {
        let payload = serde_json::json!({"hook_event_name":"UserPromptSubmit", "session_id":name,
            "prompt":"Do the work", "cwd":"/work/app"});
        let mut record = agent::hook(
            Tool::Claude,
            &payload,
            "socket".into(),
            host.into(),
            Some(1),
        )
        .unwrap();
        record.repo = "/work/app".into();
        record.remote = "gitlab.example.com/group/app".into();
        record.branch = branch.into();
        record
    }
    fn titled(mut record: Record, title: &str) -> Record {
        record.briefing = Some(Briefing {
            title: title.into(),
            summary: "Working".into(),
            ..Default::default()
        });
        record.briefing_at = record.state_at;
        record
    }
    fn only(repo: &Repository) -> &Item {
        assert_eq!(repo.snapshot.items.len(), 1);
        repo.snapshot.items.values().next().unwrap()
    }

    #[test]
    fn accepted_multiline_titles_are_normalized_and_repeated_hooks_do_not_write() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        let record = titled(
            session("a", "laptop", "feature/review"),
            "Révision\n\t des changements",
        );
        assert!(record.valid());
        assert!(repo.observe(&record).unwrap());
        assert_eq!(only(&repo).title(), "Révision des changements");
        assert!(!repo.observe(&record).unwrap());
        assert_eq!(temp.repo().snapshot, repo.snapshot);
        // The same normalization applies to a session the user assigns before it has an item.
        repo.apply(&Edit::Assign {
            session: Session::of(&session("b", "laptop", "main")),
            title: format!("{}\nfin", "é".repeat(80)),
            item: None,
        })
        .unwrap();
        let item = repo
            .snapshot
            .item_of(&Session::of(&session("b", "laptop", "main")))
            .unwrap();
        assert_eq!(item.title(), "é".repeat(60));
        assert_eq!(temp.repo().snapshot, repo.snapshot);
    }

    #[test]
    fn lifecycle_only_sessions_do_not_create_empty_items() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        let mut record = session("empty", "laptop", "feature/empty");
        record.prompt.clear();
        for state in [
            agent::State::Unknown,
            agent::State::Working,
            agent::State::ResponseReady,
            agent::State::Ended,
        ] {
            record.state = state;
            assert!(!repo.observe(&record).unwrap());
        }
        assert!(repo.snapshot.items.is_empty());
        record.state = agent::State::Working;
        record.prompt = "Review the changes".into();
        assert!(repo.observe(&record).unwrap());
    }

    #[test]
    fn a_feature_branch_gathers_its_sessions_from_every_host() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        let first = session("a", "laptop", "feature/PTT-128-dashboard");
        assert!(repo.observe(&first).unwrap());
        assert!(
            !repo.observe(&first).unwrap(),
            "nothing new, nothing written"
        );
        let item = only(&repo);
        assert_eq!(item.title(), "feature/PTT-128-dashboard");
        assert_eq!(item.tickets, ["PTT-128"]);
        assert_eq!(item.stage(), Stage::InProgress);

        // Another agent on another host, in a different checkout of the same origin.
        let mut second = session("b", "build-host", "feature/PTT-128-dashboard");
        second.tool = Tool::Codex;
        second.repo = "/srv/checkouts/app".into();
        assert!(repo.observe(&second).unwrap());
        assert_eq!(only(&repo).members.len(), 2);
        // A briefing names the item until the user does.
        assert!(
            repo.observe(&titled(first.clone(), "PTT-128: New dashboard"))
                .unwrap()
        );
        assert_eq!(only(&repo).title(), "PTT-128: New dashboard");
        let id = only(&repo).id.clone();
        repo.apply(&Edit::Rename {
            id: id.clone(),
            name: "Dashboard, also covers PTT-140".into(),
        })
        .unwrap();
        assert_eq!(only(&repo).title(), "Dashboard, also covers PTT-140");
        assert_eq!(only(&repo).tickets, ["PTT-128", "PTT-140"]);

        // A different branch, or the same branch name in another repository, is other work.
        assert!(repo.observe(&session("c", "laptop", "fix/replay")).unwrap());
        let mut elsewhere = session("d", "laptop", "feature/PTT-128-dashboard");
        elsewhere.remote = "gitlab.example.com/group/other".into();
        assert!(repo.observe(&elsewhere).unwrap());
        assert_eq!(repo.snapshot.items.len(), 3);
        // Without an origin, a repository is only itself on its own host.
        let mut local = session("e", "laptop", "spike");
        local.remote.clear();
        let mut same = session("f", "laptop", "spike");
        same.remote.clear();
        let mut other_host = session("g", "build-host", "spike");
        other_host.remote.clear();
        for record in [&local, &same, &other_host] {
            repo.observe(record).unwrap();
        }
        assert_eq!(repo.snapshot.items.len(), 5);
        assert_eq!(
            repo.snapshot
                .item_of(&Session::of(&same))
                .unwrap()
                .members
                .len(),
            2
        );

        // Everything survives a restart.
        assert_eq!(temp.repo().snapshot, repo.snapshot);
    }

    #[test]
    fn shared_branches_sub_agents_and_bare_directories_create_nothing() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        for branch in ["main", "master", "develop", "trunk", ""] {
            assert!(!repo.observe(&session("a", "laptop", branch)).unwrap());
        }
        let mut outside = session("b", "laptop", "feature/x");
        outside.repo.clear();
        outside.remote.clear();
        assert!(!repo.observe(&outside).unwrap());
        let mut child = session("c", "laptop", "feature/x");
        child.parent = Some(Parent {
            tool: Tool::Claude,
            session: "a".into(),
        });
        child.parent_at = 1;
        assert!(!repo.observe(&child).unwrap());
        let mut undecided = session("d", "laptop", "feature/x");
        undecided.lineage.pids = vec![100];
        assert!(!repo.observe(&undecided).unwrap());
        assert!(repo.snapshot.items.is_empty());

        // A session that starts on main and then branches off gets its item at that point.
        assert!(
            repo.observe(&session("a", "laptop", "feature/PTT-7-late"))
                .unwrap()
        );
        // It stays there when it returns to main, and takes a second branch with it.
        assert!(!repo.observe(&session("a", "laptop", "main")).unwrap());
        assert!(
            repo.observe(&session("a", "laptop", "feature/PTT-8-followup"))
                .unwrap()
        );
        let item = only(&repo);
        assert_eq!(item.branches.len(), 2);
        assert_eq!(item.tickets, ["PTT-7", "PTT-8"]);
        // But not a branch that another item already owns.
        assert!(repo.observe(&session("z", "laptop", "fix/other")).unwrap());
        assert!(!repo.observe(&session("a", "laptop", "fix/other")).unwrap());
        assert_eq!(repo.snapshot.items.len(), 2);
    }

    #[test]
    fn the_users_assignments_outrank_the_automatic_rules() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        let a = session("a", "laptop", "feature/one");
        let b = session("b", "laptop", "feature/two");
        repo.observe(&a).unwrap();
        repo.observe(&b).unwrap();
        let one = repo.snapshot.item_of(&Session::of(&a)).unwrap().id.clone();
        let two = repo.snapshot.item_of(&Session::of(&b)).unwrap().id.clone();

        // Moved by hand, a session stays where it was put however often it reports.
        repo.apply(&Edit::Assign {
            session: Session::of(&b),
            title: String::new(),
            item: Some(one.clone()),
        })
        .unwrap();
        assert!(!repo.observe(&b).unwrap());
        assert_eq!(repo.snapshot.items[&one].members.len(), 2);
        assert!(repo.snapshot.items[&two].members.is_empty());
        assert_eq!(repo.snapshot.items[&two].stage(), Stage::Planned);

        // Taken out of every item, it is not put back, here or after a restart.
        repo.apply(&Edit::Detach {
            session: Session::of(&b),
        })
        .unwrap();
        assert!(!repo.observe(&b).unwrap());
        assert!(temp.repo().snapshot.item_of(&Session::of(&b)).is_none());
        // Until the user gives it an item of its own, or an existing one.
        repo.apply(&Edit::Assign {
            session: Session::of(&b),
            title: "Spike".into(),
            item: None,
        })
        .unwrap();
        let own = repo.snapshot.item_of(&Session::of(&b)).unwrap();
        assert_eq!((own.title(), own.members.len()), ("Spike", 1));
        assert!(repo.snapshot.detached.is_empty());
        // A session on main has no item until it is given one; that does not claim main.
        let main = session("m", "laptop", "main");
        repo.apply(&Edit::Create {
            name: "Release notes".into(),
        })
        .unwrap();
        let notes = repo
            .snapshot
            .items
            .values()
            .find(|i| i.name == "Release notes")
            .unwrap()
            .id
            .clone();
        assert_eq!(repo.snapshot.items[&notes].stage(), Stage::Planned);
        repo.apply(&Edit::Assign {
            session: Session::of(&main),
            title: String::new(),
            item: Some(notes.clone()),
        })
        .unwrap();
        repo.observe(&main).unwrap();
        assert!(repo.snapshot.items[&notes].branches.is_empty());
        assert!(!repo.observe(&session("n", "laptop", "main")).unwrap());

        let gone = Edit::Assign {
            session: Session::of(&a),
            title: String::new(),
            item: Some("missing".into()),
        };
        assert!(repo.apply(&gone).is_err());
        assert_eq!(repo.snapshot.item_of(&Session::of(&a)).unwrap().id, one);
    }

    fn declaring(mut record: Record, tickets: &[&str], todos: &[&str]) -> Record {
        record.declared = Some(agent::Declared {
            waits: Vec::new(),
            todos: todos.iter().map(|s| s.to_string()).collect(),
            tickets: tickets.iter().map(|s| s.to_string()).collect(),
        });
        record.declared_at = record.state_at;
        record
    }

    #[test]
    fn to_dos_outlive_their_session_and_only_the_user_ticks_them_off() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        let a = session("a", "laptop", "feature/PTT-128-dashboard");
        let test = "Test the build by hand on the staging box";
        assert!(repo.observe(&declaring(a.clone(), &[], &[test])).unwrap());
        let (id, todo) = {
            let item = only(&repo);
            assert_eq!(item.open_todos(), 1);
            assert_eq!(item.todos[0].from, Some(Session::of(&a)));
            (item.id.clone(), item.todos[0].id.clone())
        };
        // Repeating it in the next report, even respelled, adds nothing.
        assert!(!repo.observe(&declaring(a.clone(), &[], &[test])).unwrap());
        let shouted = test.to_uppercase();
        assert!(
            !repo
                .observe(&declaring(a.clone(), &[], &[&shouted]))
                .unwrap()
        );
        // Leaving it out does not withdraw it: an agent that forgets must not lose it for you.
        assert!(!repo.observe(&declaring(a.clone(), &[], &[])).unwrap());
        assert_eq!(only(&repo).open_todos(), 1);

        repo.apply(&Edit::Todo {
            id: id.clone(),
            todo: todo.clone(),
            done: true,
        })
        .unwrap();
        assert_eq!(only(&repo).open_todos(), 0);
        // Once ticked off, the agent repeating it does not bring it back.
        assert!(!repo.observe(&declaring(a.clone(), &[], &[test])).unwrap());
        assert_eq!((only(&repo).todos.len(), only(&repo).open_todos()), (1, 0));

        // The user adds their own, and cannot add the same one twice.
        let own = Edit::AddTodo {
            id: id.clone(),
            text: "  Tell the reviewer about the tab order ".into(),
        };
        repo.apply(&own).unwrap();
        assert!(repo.apply(&own).is_err());
        let item = only(&repo);
        assert_eq!(item.todos[1].text, "Tell the reviewer about the tab order");
        assert_eq!((item.todos[1].from.as_ref(), item.open_todos()), (None, 1));
        repo.apply(&Edit::RemoveTodo {
            id: id.clone(),
            todo,
        })
        .unwrap();
        assert_eq!(only(&repo).todos.len(), 1);
        assert_eq!(temp.repo().snapshot, repo.snapshot);

        // A full list makes room by dropping a finished to-do, never an open one.
        for n in 0..MAX_TODOS + 3 {
            let text = format!("Step {n}");
            repo.observe(&declaring(a.clone(), &[], &[&text])).unwrap();
        }
        assert_eq!(only(&repo).todos.len(), MAX_TODOS);
        assert_eq!(only(&repo).open_todos(), MAX_TODOS);
        assert!(
            !repo
                .observe(&declaring(a.clone(), &[], &["One more"]))
                .unwrap()
        );
        // A sub-agent's report does not reach the item.
        let mut child = declaring(
            session("c", "laptop", "feature/PTT-128-dashboard"),
            &[],
            &["x"],
        );
        child.parent = Some(Parent {
            tool: Tool::Claude,
            session: "a".into(),
        });
        child.parent_at = 1;
        assert!(!repo.observe(&child).unwrap());
    }

    #[test]
    fn removed_to_dos_stay_removed_across_reports_and_restarts() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        let mut record = declaring(
            session("a", "laptop", "feature/review"),
            &[],
            &["Test the build"],
        );
        repo.observe(&record).unwrap();
        let id = only(&repo).id.clone();
        repo.apply(&Edit::RemoveTodo {
            id: id.clone(),
            todo: only(&repo).todos[0].id.clone(),
        })
        .unwrap();
        assert!(
            !repo.observe(&record).unwrap(),
            "unchanged hook cannot resurrect the to-do"
        );
        let mut restarted = temp.repo();
        record.declared_at += 1;
        record.declared.as_mut().unwrap().todos[0] = "  TEST THE BUILD  ".into();
        assert!(
            !restarted.observe(&record).unwrap(),
            "a later report also respects removal"
        );
        assert!(only(&restarted).todos.is_empty());
        // Removing the field entirely from a report also changes nothing.
        record.declared.as_mut().unwrap().todos.clear();
        assert!(!restarted.observe(&record).unwrap());
        // A user can deliberately restore the text through Add to-do.
        restarted
            .apply(&Edit::AddTodo {
                id,
                text: "Test the build".into(),
            })
            .unwrap();
        assert_eq!(only(&restarted).open_todos(), 1);
        assert!(only(&restarted).removed_todos.is_empty());
        assert_eq!(temp.repo().snapshot, restarted.snapshot);
    }

    #[test]
    fn to_dos_dropped_for_room_stay_gone_and_removing_never_runs_out() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        let record = declaring(
            session("a", "laptop", "feature/review"),
            &[],
            &["Test the build"],
        );
        repo.observe(&record).unwrap();
        let id = only(&repo).id.clone();
        let add = |repo: &mut Repository, text: String| {
            let id = id.clone();
            repo.apply(&Edit::AddTodo { id, text }).unwrap();
        };
        let first = |repo: &Repository| only(repo).todos[0].id.clone();
        let todo = first(&repo);
        repo.apply(&Edit::Todo {
            id: id.clone(),
            todo,
            done: true,
        })
        .unwrap();
        // A full list drops the finished to-do; the agent repeating it must not reopen it.
        for n in 0..MAX_TODOS {
            add(&mut repo, format!("to-do {n}"));
        }
        let listed =
            |repo: &Repository| only(repo).todos.iter().any(|t| t.text == "Test the build");
        assert!(!listed(&repo));
        for n in 0..MAX_REMOVED_TODOS + 10 {
            let todo = first(&repo);
            repo.apply(&Edit::RemoveTodo {
                id: id.clone(),
                todo,
            })
            .unwrap();
            if n == 0 {
                assert!(!repo.observe(&record).unwrap() && !listed(&repo));
            }
            add(&mut repo, format!("more {n}"));
        }
        assert_eq!(only(&repo).removed_todos.len(), MAX_REMOVED_TODOS);
        assert_eq!(temp.repo().snapshot, repo.snapshot);
    }

    #[test]
    fn declared_tickets_place_sessions_that_no_branch_places() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        // On main, nothing but the declared ticket says what this session is for.
        let first = declaring(
            session("a", "laptop", "main"),
            &["PTT-200", "not a key"],
            &[],
        );
        assert!(repo.observe(&first).unwrap());
        let item = only(&repo);
        assert_eq!(
            (item.tickets.clone(), item.branches.len()),
            (vec!["PTT-200".to_owned()], 0)
        );
        // A second session declaring it joins, wherever it runs.
        let second = declaring(session("b", "build-host", "main"), &["PTT-200"], &[]);
        assert!(repo.observe(&second).unwrap());
        assert_eq!(only(&repo).members.len(), 2);
        // A member declaring a further ticket adds it to the item.
        let both = declaring(session("a", "laptop", "main"), &["PTT-200", "PTT-201"], &[]);
        assert!(repo.observe(&both).unwrap());
        assert_eq!(only(&repo).tickets, ["PTT-200", "PTT-201"]);
        assert!(!repo.observe(&both).unwrap());

        // The branch outranks the declaration: this session is on another item's branch.
        repo.observe(&session("c", "laptop", "feature/other"))
            .unwrap();
        let claims = declaring(session("d", "laptop", "feature/other"), &["PTT-200"], &[]);
        repo.observe(&claims).unwrap();
        let other = repo.snapshot.item_of(&Session::of(&claims)).unwrap();
        assert_eq!(other.members.len(), 2);
        // Having joined by branch, its declared ticket is now on both open items, so a later
        // session declaring only that ticket is ambiguous and gets an item of its own.
        assert_eq!(other.tickets, ["PTT-200"]);
        let late = declaring(session("e", "laptop", "main"), &["PTT-200"], &[]);
        assert!(repo.observe(&late).unwrap());
        assert_eq!(repo.snapshot.items.len(), 3);
        // Without a branch or a usable ticket there is still no item.
        assert!(
            !repo
                .observe(&declaring(session("f", "laptop", "main"), &["nope"], &[]))
                .unwrap()
        );
    }

    #[test]
    fn stages_follow_the_user_and_new_work_reopens_a_closed_item() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        let a = session("a", "laptop", "feature/one");
        repo.observe(&a).unwrap();
        let id = only(&repo).id.clone();
        let stage = |repo: &mut Repository, stage| {
            repo.apply(&Edit::Stage {
                id: id.clone(),
                stage,
            })
            .unwrap();
            only(repo).stage()
        };
        assert_eq!(stage(&mut repo, Some(Stage::InReview)), Stage::InReview);
        assert_eq!(stage(&mut repo, None), Stage::InProgress);
        assert_eq!(stage(&mut repo, Some(Stage::Done)), Stage::Done);
        assert!(only(&repo).closed);
        // The session that was already there finishing its turn does not reopen it.
        assert!(!repo.observe(&a).unwrap());
        assert!(only(&repo).closed);
        // A new session on its branch does.
        assert!(
            repo.observe(&session("b", "laptop", "feature/one"))
                .unwrap()
        );
        assert_eq!(
            (only(&repo).closed, only(&repo).stage()),
            (false, Stage::InProgress)
        );
        repo.apply(&Edit::Close {
            id: id.clone(),
            closed: true,
        })
        .unwrap();
        assert_eq!(only(&repo).stage(), Stage::Done);
    }

    #[test]
    fn a_docked_item_stays_docked_until_restored() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        repo.observe(&session("a", "laptop", "feature/one"))
            .unwrap();
        let (id, updated) = (only(&repo).id.clone(), only(&repo).updated);
        let dock = |repo: &mut Repository, docked| {
            let id = id.clone();
            repo.apply(&Edit::Dock { id, docked }).unwrap();
        };
        dock(&mut repo, true);
        assert!(only(&temp.repo()).docked, "it survives a restart");
        assert_eq!(only(&repo).updated, updated);
        // Another session joining is no reason to leave the dock.
        repo.observe(&session("b", "laptop", "feature/one"))
            .unwrap();
        assert!(only(&repo).docked && only(&repo).members.len() == 2);
        dock(&mut repo, false);
        assert!(!only(&repo).docked);
        // A finished item can be docked like any other, and closing a docked one leaves it.
        let close = |repo: &mut Repository, closed| {
            let id = id.clone();
            repo.apply(&Edit::Close { id, closed }).unwrap();
        };
        close(&mut repo, true);
        dock(&mut repo, true);
        assert!(only(&temp.repo()).docked && only(&repo).closed);
        close(&mut repo, false);
        close(&mut repo, true);
        assert!(only(&repo).docked);
    }

    #[test]
    fn links_agents_give_stay_on_the_item_until_the_user_takes_them_off() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        // Work on a shared branch, placed by its ticket: only the links say where its CI is.
        let mut record = declaring(session("a", "laptop", "main"), &["PTT-128"], &[]);
        let address = |id: u64| format!("https://gitlab.example.com/group/app/-/pipelines/{id}");
        record.response = format!("I started the pipeline: {}", address(1));
        assert!(repo.observe(&record).unwrap());
        assert!(only(&repo).branches.is_empty());
        assert_eq!(only(&repo).links, agent::links(&address(1)));
        assert!(!repo.observe(&record).unwrap(), "nothing new to store");
        // A later answer without the address does not take it away.
        record.response = "Still running.".into();
        assert!(!repo.observe(&record).unwrap());
        assert_eq!(only(&temp.repo()).links.len(), 1);
        // The user does, and repeating it does not bring it back.
        repo.apply(&Edit::HideLink {
            id: only(&repo).id.clone(),
            link: only(&repo).links[0].clone(),
        })
        .unwrap();
        record.response = address(1);
        assert!(!repo.observe(&record).unwrap());
        assert!(only(&repo).links.is_empty());
        // Beyond the limit the oldest makes room, for good: two sessions cannot take turns
        // pushing each other's out.
        for id in 2..=MAX_LINKS as u64 + 2 {
            record.response = address(id);
            assert!(repo.observe(&record).unwrap());
        }
        assert_eq!(only(&repo).links.len(), MAX_LINKS);
        record.response = address(2);
        assert!(!repo.observe(&record).unwrap());
    }

    #[test]
    fn detaching_persists_an_undock_until_the_user_docks_again() {
        let temp = Temp::new();
        let mut repo = temp.repo();
        let record = session("a", "remote", "feature/review");
        let session = Session::of(&record);
        repo.observe(&record).unwrap();
        repo.apply(&Edit::Detach {
            session: session.clone(),
        })
        .unwrap();
        assert_eq!(
            repo.snapshot.undocked_sessions.as_slice(),
            std::slice::from_ref(&session)
        );
        assert!(repo.snapshot.item_of(&session).is_none());

        let mut reopened = temp.repo();
        assert_eq!(reopened.snapshot, repo.snapshot);
        assert!(!reopened.observe(&record).unwrap());
        reopened
            .apply(&Edit::ClearSessionDockOverride {
                session: session.clone(),
            })
            .unwrap();
        assert!(reopened.snapshot.undocked_sessions.is_empty());
        assert!(reopened.snapshot.detached.contains(&session));
        assert!(
            !reopened.observe(&record).unwrap(),
            "docking does not reassign the session"
        );

        reopened
            .apply(&Edit::Detach {
                session: session.clone(),
            })
            .unwrap();
        reopened
            .apply(&Edit::Assign {
                session,
                title: String::new(),
                item: None,
            })
            .unwrap();
        assert!(reopened.snapshot.undocked_sessions.is_empty());
        assert!(reopened.snapshot.detached.is_empty());

        // Stores written before the override field remain readable.
        let legacy: Snapshot =
            serde_json::from_str(r#"{"version":1,"items":{},"detached":[]}"#).unwrap();
        assert!(legacy.valid() && legacy.undocked_sessions.is_empty());
    }

    #[test]
    fn windows_share_one_file_and_bad_files_are_refused() {
        let temp = Temp::new();
        let (mut first, mut second) = (temp.repo(), temp.repo());
        first
            .observe(&session("a", "laptop", "feature/one"))
            .unwrap();
        // The second window has not looked yet, but its write builds on the first one's.
        second
            .observe(&session("b", "laptop", "feature/one"))
            .unwrap();
        assert_eq!(only(&second).members.len(), 2);
        second
            .observe(&session("c", "laptop", "feature/two"))
            .unwrap();
        first.refresh().unwrap();
        assert_eq!(first.snapshot, second.snapshot);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(temp.0.join("items.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(temp.0.join("items.json"), r#"{"version":2,"items":{}}"#).unwrap();
        assert!(first.refresh().is_err());
        assert!(
            first
                .observe(&session("d", "laptop", "feature/three"))
                .is_err()
        );
        assert_eq!(
            first.snapshot, second.snapshot,
            "the last good state is kept"
        );
    }

    #[test]
    fn ticket_keys_are_recognised_conservatively() {
        assert_eq!(tickets("feature/PTT-128-dashboard"), ["PTT-128"]);
        assert_eq!(
            tickets("PTT-131_and_AB2-9: fix (PTT-131)"),
            ["PTT-131", "AB2-9"]
        );
        for none in [
            "fix/gnome-clipboard",
            "utf-8",
            "ptt-128",
            "A-1",
            "PTT-",
            "PTT-12x",
            "v1-2",
        ] {
            assert!(tickets(none).is_empty(), "{none}");
        }
    }
}
