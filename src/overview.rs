//! Session overview. Demo fixtures never enter the live session registry.

use crate::{
    chrome_accent, chrome_bg, chrome_error, chrome_hover, chrome_magenta, chrome_muted,
    chrome_stroke, chrome_surface_2, chrome_text, chrome_warn, icon_button,
};

const MIN_TERMINAL_WIDTH: f32 = 440.0;
const MIN_PANEL_WIDTH: f32 = 340.0;
const SUBAGENT_INDENT: f32 = 14.0;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum View {
    Items,
    #[default]
    Current,
    Saved,
    Recent,
}

struct Editor {
    owner: String,
    id: String,
    expected: u64,
    annotation: potty::contexts::Annotation,
    links: String,
    pending: bool,
    pending_since: Option<std::time::Instant>,
}

struct PendingDock {
    expected: u64,
    docked: bool,
    started: std::time::Instant,
}

struct DockEntry {
    key: String,
    title: String,
    state: WorkState,
    /// For a work item: its ID, and who has to act next.
    item: Option<(String, &'static str, egui::Color32)>,
    /// The sessions behind the entry, the one to switch to first.
    sessions: Vec<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum DisplayMode {
    #[default]
    Docked,
    Floating,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PanelSide {
    Left,
    #[default]
    Right,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    NeedsYou,
    Finished,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkState {
    Working,
    NeedsYou,
    Finished,
    Unknown,
    ResponseReady,
    Ended,
    Saved,
}

impl WorkState {
    fn from_live(state: potty::agent::State) -> Self {
        match state {
            potty::agent::State::Working => Self::Working,
            potty::agent::State::NeedsYou => Self::NeedsYou,
            potty::agent::State::ResponseReady => Self::ResponseReady,
            potty::agent::State::Ended => Self::Ended,
            potty::agent::State::Unknown => Self::Unknown,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::NeedsYou => "Needs you",
            Self::Finished => "Finished",
            Self::Unknown => "Unknown",
            Self::ResponseReady => "Response ready",
            Self::Ended => "Ended",
            Self::Saved => "Saved context",
        }
    }

    fn color(self) -> egui::Color32 {
        match self {
            Self::Working => chrome_accent(),
            Self::NeedsYou => chrome_warn(),
            Self::Finished | Self::ResponseReady => egui::Color32::from_rgb(126, 216, 161),
            Self::Unknown | Self::Ended | Self::Saved => chrome_muted(),
        }
    }
}

/// Where a session's row is, which decides how much it shows.
#[derive(Clone, Copy, Default, PartialEq)]
enum Place {
    /// A list of nothing but sessions: every row in full.
    #[default]
    List,
    /// In the Items view: two lines, and more only for the focused or expanded session.
    /// `last` is the one at the bottom of its item's box.
    Items { last: bool },
}

/// What only a live session's row has, beyond the briefing every row shows.
#[derive(Clone, Copy, Default)]
struct RowExtras<'a> {
    /// Background tasks reported at the last turn end, and when.
    background_tasks: Option<(&'a potty::agent::Background, u64)>,
    /// Sub-agents that have not ended, and how many of them are busy.
    subagents: (usize, usize),
    /// Waits and to-dos the session declared, as display lines.
    declared: &'a [String],
    subagent: bool,
    place: Place,
}

struct SampleSession<'a> {
    id: &'a str,
    title: &'a str,
    tool: &'a str,
    host: &'a str,
    cwd: &'a str,
    state: WorkState,
    availability: Option<&'a str>,
    summary: &'a str,
    newer_prompt: Option<&'a str>,
    next: &'a str,
    age: &'a str,
    milestones: &'a [&'a str],
}

const SAMPLES: &[SampleSession<'static>] = &[
    SampleSession {
        id: "clipboard",
        title: "Ubuntu clipboard support",
        tool: "Codex",
        host: "build-server",
        cwd: "/work/potty",
        state: WorkState::NeedsYou,
        availability: None,
        summary: "X11 backend implemented; selection tests pass.",
        newer_prompt: None,
        next: "Approve the integration test on Ubuntu.",
        age: "4m ago",
        milestones: &[
            "Found the Wayland-only clipboard assumption.",
            "Added X11 clipboard and primary-selection support.",
            "Local tests passed; Ubuntu validation needs approval.",
        ],
    },
    SampleSession {
        id: "replay",
        title: "Remote session replay",
        tool: "Claude",
        host: "devbox",
        cwd: "/home/alice/projects/potty",
        state: WorkState::Working,
        availability: None,
        summary: "Checking escape-sequence boundaries after reattach.",
        newer_prompt: None,
        next: "Run repeated detach and replay cycles.",
        age: "1m ago",
        milestones: &[
            "Reproduced stray bytes after restoring a busy pane.",
            "Added a regression case for partial escape sequences.",
            "Testing the replay boundary fix.",
        ],
    },
    SampleSession {
        id: "packaging",
        title: "macOS package signing and distribution",
        tool: "Codex",
        host: "mac-builder",
        cwd: "/Users/alice/work/potty/packaging/macos",
        state: WorkState::NeedsYou,
        availability: None,
        summary: "Unsigned package builds; signing identity is missing.",
        newer_prompt: None,
        next: "Choose whether to ship an unsigned preview.",
        age: "12m ago",
        milestones: &[
            "Verified the application bundle and installer layout.",
            "Built the arm64 package successfully.",
            "Signing is blocked on a distribution decision.",
        ],
    },
    SampleSession {
        id: "idle",
        title: "Idle CPU regression",
        tool: "Claude",
        host: "localhost",
        cwd: "/work/potty",
        state: WorkState::Finished,
        availability: None,
        summary: "Redraw loop fixed; idle measurements are clean.",
        newer_prompt: None,
        next: "Review the patch and test results.",
        age: "23m ago",
        milestones: &[
            "Traced idle CPU usage to repeated redraw requests.",
            "Scheduled UI repaints only when needed.",
            "X11 and Wayland regression checks passed.",
        ],
    },
    SampleSession {
        id: "benchmark",
        title: "Renderer benchmark",
        tool: "Codex",
        host: "gpu-lab",
        cwd: "/srv/benchmarks/potty-renderer",
        state: WorkState::Working,
        availability: Some("Disconnected"),
        summary: "Last report: measuring large scrollback workloads.",
        newer_prompt: None,
        next: "Check results after reconnecting.",
        age: "2h ago",
        milestones: &[
            "Captured baseline frame timings.",
            "Started the large-scrollback benchmark remotely.",
            "Connection lost; current execution state is unverified.",
        ],
    },
    SampleSession {
        id: "migration",
        title: "Connection profile migration",
        tool: "Claude",
        host: "localhost",
        cwd: "/work/potty",
        state: WorkState::Unknown,
        availability: Some("Pane closed"),
        summary: "Drafted migration notes; no completion was reported.",
        newer_prompt: None,
        next: "Review the saved notes or dismiss this entry.",
        age: "Yesterday",
        milestones: &[
            "Compared existing profile fields with the proposed format.",
            "Drafted migration notes.",
            "The pane closed without a final agent report.",
        ],
    },
];

#[derive(Default)]
pub struct Overview {
    pub enabled: bool,
    pub open: bool,
    /// A narrow window replaces the terminal view; input must not reach the hidden shell.
    pub covers_terminal: bool,
    pub pointer_over: bool,
    mode: DisplayMode,
    side: PanelSide,
    panel_rect: Option<egui::Rect>,
    filter: Filter,
    expanded: Option<String>,
    dismissed: std::collections::HashSet<String>,
    demo: bool,
    show_ended: bool,
    focused_pane: Option<u64>,
    reveal_focus: bool,
    was_open: bool,
    pub store: potty::agent::Store,
    pub locations: std::collections::HashMap<String, u64>,
    pub actions: Vec<OverviewAction>,
    view: View,
    search: String,
    search_focused: bool,
    editor: Option<Editor>,
    editor_visible: bool,
    forget: Option<(String, String)>,
    pub context_error: Option<String>,
    pub snapshots: std::collections::BTreeMap<String, potty::contexts::Snapshot>,
    pub context_refs: std::collections::HashMap<String, (String, String)>,
    pub writable_owners: std::collections::HashSet<String>,
    contexts_enabled: bool,
    temporary_dock: std::collections::HashSet<String>,
    pending_docks: std::collections::HashMap<(String, String), PendingDock>,
    reveal_item: Option<String>,
    /// A work item to scroll to, by ID.
    reveal_work_item: Option<String>,
    /// Work items as last stored; `None` while the feature is off.
    items: Option<potty::items::Snapshot>,
    collapsed_items: std::collections::HashSet<String>,
    /// What GitLab and JIRA last said about the items' branches and tickets.
    observed_branches:
        std::collections::BTreeMap<potty::items::Branch, potty::services::BranchState>,
    observed_links: std::collections::BTreeMap<potty::agent::Link, potty::services::Linked>,
    observed_tickets: std::collections::BTreeMap<String, potty::services::TicketState>,
    /// Finished pipelines that idle sessions wait for, offered to the user to pass on.
    pub nudges: Vec<potty::nudge::Nudge>,
    /// The item with an open text field, the draft, and whether it is a new to-do (else the
    /// item's name).
    item_editor: Option<(String, String, bool)>,
    /// The item the user asked to delete and has yet to confirm.
    item_delete: Option<String>,
    item_editor_visible: bool,
}

pub enum OverviewAction {
    Open(String),
    Dismiss(Box<potty::agent::Record>),
    EditContext(potty::contexts::Message),
    OpenContext {
        owner: String,
        id: String,
    },
    RefreshContexts,
    Item(potty::items::Edit),
    RefreshItems,
    /// Ask GitLab and JIRA again now instead of waiting for the next poll.
    RefreshObserved,
    /// The user answered an offered nudge: type it into the session's pane, or drop it.
    Nudge {
        nudge: potty::nudge::Nudge,
        send: bool,
    },
}

impl Overview {
    pub fn demo() -> Self {
        Self {
            demo: true,
            enabled: true,
            open: true,
            ..Self::default()
        }
    }

    pub fn live() -> Self {
        Self {
            enabled: true,
            contexts_enabled: true,
            ..Self::default()
        }
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
        if self.open && self.contexts_enabled {
            self.actions.push(OverviewAction::RefreshContexts);
        }
        if self.open && self.items.is_some() {
            self.actions.push(OverviewAction::RefreshItems);
        }
    }

    /// Show the stored work items, or turn the feature off with `None`. The panel opens on
    /// them from the moment they first become available.
    pub fn set_items(&mut self, items: Option<potty::items::Snapshot>) {
        if items.is_some() && self.items.is_none() && self.view == View::Current {
            self.view = View::Items;
        }
        if items.is_none() {
            if self.view == View::Items {
                self.view = View::Current;
            }
            self.item_editor = None;
            self.item_delete = None;
            self.nudges.clear();
            self.collapsed_items.clear();
            self.actions.retain(|a| {
                !matches!(
                    a,
                    OverviewAction::Item(_)
                        | OverviewAction::RefreshItems
                        | OverviewAction::RefreshObserved
                )
            });
        }
        // Forget what was observed about branches and tickets no item has any more.
        let (branches, tickets): (Vec<_>, Vec<_>) = items
            .iter()
            .flat_map(|snapshot| snapshot.items.values())
            .map(|item| (&item.branches, &item.tickets))
            .unzip();
        self.observed_branches
            .retain(|branch, _| branches.iter().any(|owned| owned.contains(branch)));
        self.observed_links.retain(|link, _| {
            let mut all = items.iter().flat_map(|snapshot| snapshot.items.values());
            all.any(|item| item.links.contains(link))
        });
        self.observed_tickets
            .retain(|ticket, _| tickets.iter().any(|owned| owned.contains(ticket)));
        self.items = items;
    }

    /// What is observed for an item: its branches, then whatever else its agents linked that
    /// the branches and newer links do not cover already.
    fn observed_for(&self, item: &potty::items::Item) -> Vec<Observed> {
        let mut found: Vec<Observed> = item
            .branches
            .iter()
            .filter_map(|branch| self.observed_branches.get_key_value(branch))
            .map(|(branch, state)| Observed {
                branch: branch.clone(),
                state: state.clone(),
                link: None,
                certain: true,
            })
            .collect();
        for link in item.links.iter().rev() {
            let Some((link, linked)) = self.observed_links.get_key_value(link) else {
                continue;
            };
            if found
                .iter()
                .any(|known| linked.covered_by(&known.branch, &known.state))
            {
                continue;
            }
            // Links come in no particular order: this one may cover an earlier one.
            found.retain(|known| {
                known.link.as_ref().is_none_or(|link| {
                    !self.observed_links[link].covered_by(&linked.branch, &linked.state)
                })
            });
            found.push(Observed {
                branch: linked.branch.clone(),
                state: linked.state.clone(),
                link: Some(link.clone()),
                certain: linked.concerns(item),
            });
        }
        found
    }

    /// Everything an item's agents linked, whether or not it is still current.
    pub fn observed_links_for(
        &self,
        item: &potty::items::Item,
    ) -> Vec<(&potty::items::Branch, &potty::services::BranchState)> {
        item.links
            .iter()
            .filter_map(|link| self.observed_links.get(link))
            .map(|linked| (&linked.branch, &linked.state))
            .collect()
    }

    pub fn observed_branches_for<'a>(
        &'a self,
        item: &'a potty::items::Item,
    ) -> Vec<(&'a potty::items::Branch, &'a potty::services::BranchState)> {
        item.branches
            .iter()
            .filter_map(|branch| Some((branch, self.observed_branches.get(branch)?)))
            .collect()
    }

    /// An old conversation can share both the process and pane with its successor. Use hook
    /// state, not briefing times, to decide who owns input. Keep ended successors in this
    /// comparison so their exit cannot give an old idle conversation the pane back.
    pub fn session_owns_pane(&self, key: &str) -> bool {
        let Some(record) = self.store.records.get(key) else {
            return false;
        };
        record.parent.is_none()
            && !record.parent_pending()
            && self.locations.contains_key(key)
            && !self.session_replaced(key, record)
    }

    /// Losing a route is temporary; a newer conversation taking over the same pane is not.
    fn session_replaced(&self, key: &str, record: &potty::agent::Record) -> bool {
        let pane = self.locations.get(key);
        self.store.records.iter().any(|(other_key, other)| {
            other_key != key
                && other.parent.is_none()
                && other.state_at >= record.state_at
                && ((pane.is_some() && self.locations.get(other_key) == pane)
                    || (other.origin == record.origin
                        && other.host == record.host
                        && record.pane.is_some()
                        && other.pane == record.pane))
        })
    }

    /// Drop offers that can no longer be acted on: the session moved on by itself, or a newer
    /// conversation took over its pane.
    pub fn lapse_nudges(&mut self) {
        let mut nudges = std::mem::take(&mut self.nudges);
        nudges.retain(|nudge| {
            let record = self.store.records.get(&nudge.session);
            record.is_some_and(|record| {
                potty::nudge::Tracker::stands(nudge, record)
                    && !self.session_replaced(&nudge.session, record)
            })
        });
        self.nudges = nudges;
    }

    /// Take in what the background watcher fetched.
    pub fn observed(&mut self, update: potty::services::Update) {
        use potty::services::Update;
        const PREFIX: &str = "Services: ";
        match update {
            Update::Branch(branch, state) => {
                self.observed_branches.insert(branch, state);
            }
            Update::Link(link, linked) => {
                self.observed_links.insert(link, linked);
            }
            Update::Ticket(ticket, state) => {
                self.observed_tickets.insert(ticket, state);
            }
            Update::Problem(Some(problem)) => {
                self.context_error = Some(format!("{PREFIX}{problem}"));
            }
            // Fixed: clear that message, but not some other error shown meanwhile.
            Update::Problem(None) => {
                if self
                    .context_error
                    .as_ref()
                    .is_some_and(|e| e.starts_with(PREFIX))
                {
                    self.context_error = None;
                }
            }
        }
    }

    /// The views that list live sessions, as opposed to saved history.
    fn live_view(&self) -> bool {
        matches!(self.view, View::Items | View::Current)
    }

    pub fn set_contexts_enabled(&mut self, enabled: bool) {
        self.contexts_enabled = enabled;
        if !enabled {
            if !self.live_view() {
                self.view = View::Current;
            }
            self.search.clear();
            self.search_focused = false;
            self.editor = None;
            self.editor_visible = false;
            self.forget = None;
            self.context_error = None;
            self.snapshots.clear();
            self.context_refs.clear();
            self.writable_owners.clear();
            self.pending_docks.clear();
            self.reveal_item = None;
            self.actions.retain(|a| {
                !matches!(
                    a,
                    OverviewAction::EditContext(_)
                        | OverviewAction::OpenContext { .. }
                        | OverviewAction::RefreshContexts
                )
            });
        }
    }

    pub fn text_input_active(&self) -> bool {
        self.open && (self.editor_visible || self.search_focused || self.item_editor_visible)
    }

    pub fn receive_snapshot(&mut self, snapshot: potty::contexts::Snapshot) {
        if !self.contexts_enabled {
            return;
        }
        self.pending_docks.retain(|(owner, id), pending| {
            owner != &snapshot.owner
                || snapshot
                    .contexts
                    .get(id)
                    .is_some_and(|c| c.edited <= pending.expected || c.docked != pending.docked)
        });
        if self
            .editor
            .as_ref()
            .is_some_and(|e| e.owner == snapshot.owner && !snapshot.contexts.contains_key(&e.id))
        {
            self.editor = None;
        }
        if let Some(editor) = &self.editor
            && editor.pending
            && editor.owner == snapshot.owner
            && snapshot
                .contexts
                .get(&editor.id)
                .is_some_and(|c| c.edited > editor.expected && c.annotation == editor.annotation)
        {
            self.editor = None;
        }
        self.snapshots.insert(snapshot.owner.clone(), snapshot);
    }

    pub fn context_failed(&mut self, error: String) {
        self.context_error = Some(error);
        self.pending_docks.clear();
        if let Some(editor) = &mut self.editor {
            editor.pending = false;
            editor.pending_since = None;
        }
    }

    pub fn sync_focus(&mut self, pane: u64) {
        if self.focused_pane != Some(pane) {
            self.focused_pane = Some(pane);
            self.reveal_focus = true;
        }
    }

    /// Live navigation targets, independent of search, filters, and docking. Stored contexts
    /// and original remote pane numbers are not evidence that a pane is represented here.
    pub fn represented_panes(&self) -> std::collections::HashSet<u64> {
        if !self.enabled || !self.open || self.demo {
            return std::collections::HashSet::new();
        }
        self.store
            .records
            .values()
            .filter(|r| r.listed() && r.state != potty::agent::State::Ended)
            .filter_map(|r| self.locations.get(&r.key()).copied())
            .collect()
    }

    pub fn button_visible(&self) -> bool {
        self.enabled
            && (self.open
                || if self.demo {
                    SAMPLES.iter().any(|session| {
                        session.state != WorkState::Ended && !self.dismissed.contains(session.id)
                    })
                } else {
                    self.snapshots
                        .values()
                        .flat_map(|s| s.contexts.values())
                        .any(|c| c.annotation.kept || self.context_docked(c))
                        || self
                            .items
                            .as_ref()
                            .is_some_and(|s| s.items.values().any(|item| item.docked))
                        || self.store.records.values().any(|record| {
                            record.listed()
                                && (record.state != potty::agent::State::Ended
                                    || self.temporary_dock.contains(&record.key()))
                        })
                })
    }

    pub fn closes_on_escape(&self) -> bool {
        self.open && (self.covers_terminal || self.mode == DisplayMode::Floating)
    }

    pub fn blocks_pointer(&self, pos: egui::Pos2) -> bool {
        self.panel_rect.is_some_and(|rect| rect.contains(pos))
    }

    /// Returns true when this frame uses the central area instead of showing terminal panes.
    #[allow(deprecated)]
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        self.covers_terminal = false;
        self.pointer_over = false;
        self.editor_visible = false;
        self.item_editor_visible = false;
        self.panel_rect = None;
        if self.open && !self.was_open {
            self.reveal_focus = true;
        }
        self.was_open = self.open;
        if !self.enabled || !self.open {
            return false;
        }

        let available = ctx.available_rect();
        let width = available.width();
        let frame = egui::Frame::new()
            .fill(chrome_bg())
            .inner_margin(egui::Margin::symmetric(12, 10));
        let full_width = width < MIN_TERMINAL_WIDTH + MIN_PANEL_WIDTH;
        let side = self.side;
        let floating = self.mode == DisplayMode::Floating && !full_width;
        let response = if full_width {
            egui::CentralPanel::default()
                .frame(frame)
                .show(ctx, |ui| self.contents(ui))
                .response
        } else if floating {
            let bounds = available.shrink(8.0);
            let size = egui::vec2(420.0_f32.min(bounds.width()), bounds.height());
            let pos = match side {
                PanelSide::Left => bounds.left_top(),
                PanelSide::Right => bounds.right_top() - egui::vec2(size.x, 0.0),
            };
            egui::Area::new(egui::Id::new("session-overview-floating"))
                .order(egui::Order::Middle)
                .fixed_pos(pos)
                .default_size(size)
                .constrain_to(bounds)
                .show(ctx, |ui| {
                    frame
                        .stroke(chrome_stroke())
                        .corner_radius(6)
                        .shadow(crate::chrome_shadow())
                        .show(ui, |ui| {
                            let inner = size - egui::vec2(26.0, 22.0);
                            ui.set_min_size(inner);
                            ui.set_max_size(inner);
                            self.contents(ui);
                        });
                })
                .response
        } else {
            let panel = match side {
                PanelSide::Left => egui::SidePanel::left("session-overview-left"),
                PanelSide::Right => egui::SidePanel::right("session-overview"),
            };
            panel
                .default_width(420.0)
                .width_range(MIN_PANEL_WIDTH..=(width - MIN_TERMINAL_WIDTH).min(560.0))
                .resizable(true)
                .frame(frame)
                .show(ctx, |ui| self.contents(ui))
                .response
        };
        self.covers_terminal = full_width;
        self.panel_rect = Some(if floating || full_width {
            response.rect
        } else {
            response.rect.expand(5.0)
        });
        self.pointer_over = ctx
            .pointer_interact_pos()
            .is_some_and(|pos| self.blocks_pointer(pos));
        if !floating {
            let edge = match side {
                PanelSide::Left => [response.rect.right_top(), response.rect.right_bottom()],
                PanelSide::Right => [response.rect.left_top(), response.rect.left_bottom()],
            };
            ctx.layer_painter(response.layer_id)
                .line_segment(edge, chrome_stroke());
        }
        full_width
    }

    fn contents(&mut self, ui: &mut egui::Ui) {
        let timeout = std::time::Duration::from_secs(15);
        if self.pending_docks.iter().any(|((owner, _), p)| {
            p.started.elapsed() >= timeout || !self.writable_owners.contains(owner)
        }) {
            self.context_failed(
                "Dock update not confirmed. Reconnect or refresh before retrying.".into(),
            );
        }
        for pending in self.pending_docks.values() {
            ui.ctx()
                .request_repaint_after(timeout.saturating_sub(pending.started.elapsed()));
        }
        if !self.demo {
            self.temporary_dock
                .retain(|key| self.store.records.contains_key(key));
        }
        if self.editor.as_ref().is_some_and(|e| !e.pending)
            && ui.input(|i| i.key_pressed(egui::Key::Escape))
        {
            self.editor = None;
        }
        if let Some(started) = self.editor.as_ref().and_then(|e| e.pending_since) {
            let timeout = std::time::Duration::from_secs(15);
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                self.context_failed(
                    "Save confirmation not received. Refresh before retrying.".into(),
                );
            } else {
                ui.ctx().request_repaint_after(timeout - elapsed);
            }
        }
        ui.style_mut().interaction.selectable_labels = false;
        let small_size = (egui::TextStyle::Body.resolve(ui.style()).size - 1.0).max(11.0);
        ui.style_mut().text_styles.insert(
            egui::TextStyle::Small,
            egui::FontId::proportional(small_size),
        );
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.horizontal(|ui| {
            let title_width = (ui.available_width() - 60.0).max(80.0);
            ui.allocate_ui_with_layout(
                egui::vec2(title_width, 24.0),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.spacing_mut().button_padding.x = 4.0;
                    ui.label(
                        egui::RichText::new("Sessions")
                            .strong()
                            .color(chrome_text()),
                    );
                    if self.demo {
                        ui.label(
                            egui::RichText::new("Sample data")
                                .small()
                                .color(chrome_magenta()),
                        );
                    } else if self.contexts_enabled || self.items.is_some() {
                        ui.add_space(12.0);
                        for (view, label) in [
                            (View::Items, "Items"),
                            (View::Current, "Current"),
                            (View::Saved, "Saved"),
                            (View::Recent, "Recent"),
                        ] {
                            let offered = match view {
                                View::Items => self.items.is_some(),
                                View::Current => true,
                                View::Saved | View::Recent => self.contexts_enabled,
                            };
                            if offered
                                && ui
                                    .selectable_value(
                                        &mut self.view,
                                        view,
                                        egui::RichText::new(label).small(),
                                    )
                                    .clicked()
                            {
                                if self.contexts_enabled {
                                    self.actions.push(OverviewAction::RefreshContexts);
                                }
                                if self.items.is_some() {
                                    self.actions.push(OverviewAction::RefreshItems);
                                }
                            }
                        }
                    }
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(ui, "x", "Close session overview").clicked() {
                    self.open = false;
                }
                ui.menu_button("...", |ui| {
                    ui.label(egui::RichText::new("Display").small().color(chrome_muted()));
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.mode, DisplayMode::Docked, "Docked");
                        ui.selectable_value(&mut self.mode, DisplayMode::Floating, "Floating");
                    });
                    ui.label(egui::RichText::new("Side").small().color(chrome_muted()));
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.side, PanelSide::Left, "Left");
                        ui.selectable_value(&mut self.side, PanelSide::Right, "Right");
                    });
                    ui.separator();
                    if !self.demo {
                        ui.checkbox(&mut self.show_ended, "Show ended sessions");
                    }
                    if self.items.is_some()
                        && !(self.observed_branches.is_empty()
                            && self.observed_links.is_empty()
                            && self.observed_tickets.is_empty())
                        && ui.button("Refresh GitLab and JIRA").clicked()
                    {
                        self.actions.push(OverviewAction::RefreshObserved);
                        ui.close();
                    }
                    if self.demo && ui.button("Reset sample sessions").clicked() {
                        self.dismissed.clear();
                        self.temporary_dock.clear();
                        self.expanded = None;
                        self.filter = Filter::All;
                        ui.close();
                    }
                });
            });
        });
        ui.add_space(6.0);
        if !self.demo {
            if !self.live_view() {
                self.search_focused = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Search contexts")
                            .desired_width(f32::INFINITY),
                    )
                    .has_focus();
            } else {
                self.search_focused = false;
            }
        }
        if let Some(error) = self.context_error.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(error).small().color(chrome_error()));
                if icon_button(ui, "x", "Dismiss storage error").clicked() {
                    self.context_error = None;
                }
            });
        }
        if self
            .editor
            .as_ref()
            .is_some_and(|e| e.pending && !self.writable_owners.contains(&e.owner))
        {
            self.context_failed("Connection lost before the save was confirmed".into());
        }
        if self.live_view() {
            ui.horizontal_wrapped(|ui| {
                for (filter, label) in [
                    (Filter::All, "All"),
                    (Filter::NeedsYou, "Needs you"),
                    (
                        Filter::Finished,
                        if self.demo { "Finished" } else { "Ready" },
                    ),
                ] {
                    let count = if self.demo {
                        SAMPLES
                            .iter()
                            .filter(|s| self.matches(s, filter) && !self.is_docked(s.id))
                            .count()
                    } else {
                        self.store
                            .records
                            .values()
                            .filter(|r| self.matches_live(r, filter) && !self.is_docked(&r.key()))
                            .count()
                    };
                    ui.selectable_value(&mut self.filter, filter, format!("{label} {count}"));
                }
                if self.view == View::Items && self.items.is_some() {
                    let label = "New item";
                    align_right(ui, label);
                    if ui
                        .button(label)
                        .on_hover_text("Create an empty work item to assign sessions to")
                        .clicked()
                    {
                        self.actions
                            .push(OverviewAction::Item(potty::items::Edit::Create {
                                name: String::new(),
                            }));
                    }
                }
            });
        }
        ui.add_space(6.0);
        ui.separator();
        let dock = self.dock_entries();
        let reveal_dock = self.reveal_focus
            && self.focused_pane.is_some()
            && dock
                .iter()
                .flat_map(|e| &e.sessions)
                .any(|key| self.locations.get(key).copied() == self.focused_pane);
        let dock_height = if dock.is_empty() {
            0.0
        } else {
            let line = ui.text_style_height(&egui::TextStyle::Body).max(24.0) + 4.0;
            (28.0 + dock.len() as f32 * line).min(ui.available_height() * 0.35)
        };
        let list_height =
            (ui.available_height() - dock_height - if dock.is_empty() { 0.0 } else { 8.0 })
                .max(0.0);
        egui::ScrollArea::vertical()
            .id_salt("session-overview-list")
            .max_height(list_height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if !self.demo {
                    if self.view == View::Items {
                        self.item_rows(ui);
                    } else if self.view == View::Current {
                        self.live_rows(ui);
                    } else {
                        self.saved_rows(ui);
                    }
                    return;
                }
                if !SAMPLES
                    .iter()
                    .any(|s| self.matches(s, self.filter) && !self.is_docked(s.id))
                {
                    ui.add_space(20.0);
                    ui.label(egui::RichText::new("No sessions").color(chrome_muted()));
                }
                for session in SAMPLES {
                    if self.matches(session, self.filter) && !self.is_docked(session.id) {
                        ui.push_id(session.id, |ui| {
                            self.row(ui, session, "Agent briefing", false, RowExtras::default())
                        });
                    }
                }
            });
        if !dock.is_empty() {
            self.reveal_focus = reveal_dock;
            ui.separator();
            ui.label(egui::RichText::new("Dock").small().color(chrome_muted()));
            egui::ScrollArea::vertical()
                .id_salt("session-overview-dock")
                .max_height((dock_height - 28.0).max(0.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for entry in dock {
                        ui.push_id(("dock", &entry.key), |ui| self.dock_row(ui, &entry));
                    }
                });
            self.reveal_focus = false;
        }
    }

    /// Whether a session is in the dock. One that belongs to a work item is docked with the
    /// item, and only with it: a session on its own in the dock would be missing from its item.
    fn is_docked(&self, key: &str) -> bool {
        match self.store.records.get(key).and_then(|r| self.item_of(r)) {
            Some(item) => item.docked,
            None => self.docked_alone(key),
        }
    }

    /// Whether a saved context is in the dock as an entry of its own.
    fn context_docked(&self, context: &potty::contexts::Context) -> bool {
        context.docked
            && context
                .sessions
                .last()
                .is_none_or(|r| self.item_of(r).is_none() && !self.session_dock_overridden(r))
    }

    fn session_dock_overridden(&self, record: &potty::agent::Record) -> bool {
        self.items.as_ref().is_some_and(|items| {
            items
                .undocked_sessions
                .contains(&potty::items::Session::of(record))
        })
    }

    fn dock_record(&self, key: &str) -> Option<&potty::agent::Record> {
        self.store.records.get(key).or_else(|| {
            let (owner, id) = self.context_refs.get(key)?;
            self.snapshots.get(owner)?.contexts.get(id)?.sessions.last()
        })
    }

    /// The session's own dock mark, which does not count while it belongs to a work item.
    fn docked_alone(&self, key: &str) -> bool {
        if self
            .dock_record(key)
            .is_some_and(|record| self.session_dock_overridden(record))
        {
            return false;
        }
        self.temporary_dock.contains(key)
            || self.context_refs.get(key).is_some_and(|(owner, id)| {
                self.snapshots
                    .get(owner)
                    .and_then(|s| s.contexts.get(id))
                    .is_some_and(|c| c.docked)
            })
    }

    fn dock_entries(&mut self) -> Vec<DockEntry> {
        if self.demo {
            return SAMPLES
                .iter()
                .filter(|s| self.is_docked(s.id) && !self.dismissed.contains(s.id))
                .map(|s| DockEntry {
                    key: s.id.into(),
                    title: s.title.into(),
                    state: s.state,
                    item: None,
                    sessions: vec![s.id.into()],
                })
                .collect();
        }
        let mut entries = Vec::new();
        let mut represented = std::collections::HashSet::new();
        for (key, record) in &self.store.records {
            if !record.listed() || self.item_of(record).is_some() || !self.is_docked(key) {
                continue;
            }
            let context = self.context_refs.get(key).and_then(|(owner, id)| {
                represented.insert((owner.clone(), id.clone()));
                self.snapshots.get(owner)?.contexts.get(id)
            });
            let title = context.map(|c| c.title().to_owned()).unwrap_or_else(|| {
                record
                    .briefing
                    .as_ref()
                    .map(|b| b.title.clone())
                    .unwrap_or_else(|| {
                        let prompt = record.prompt.lines().next().unwrap_or("");
                        if prompt.is_empty() {
                            "Agent session".into()
                        } else {
                            potty::agent::excerpt(prompt, 120)
                        }
                    })
            });
            entries.push(DockEntry {
                key: key.clone(),
                title,
                state: WorkState::from_live(record.state),
                item: None,
                sessions: vec![key.clone()],
            });
        }
        let docked = self.items.iter().flat_map(|s| s.items.values());
        for item in docked.filter(|item| item.docked) {
            let mut live: Vec<_> = self
                .store
                .records
                .values()
                .filter(|r| r.listed() && r.state != potty::agent::State::Ended)
                .filter(|r| self.item_of(r).is_some_and(|i| i.id == item.id))
                .collect();
            // The one that needs the user first, then one that has answered, then the latest.
            live.sort_by_key(|r| {
                let rank = match r.state {
                    potty::agent::State::NeedsYou => 0,
                    potty::agent::State::ResponseReady => 1,
                    _ => 2,
                };
                (rank, std::cmp::Reverse(r.state_at))
            });
            let (label, color) = self.ball(item, &live);
            entries.push(DockEntry {
                key: format!("item:{}", item.id),
                title: item.title().to_owned(),
                state: WorkState::Saved,
                item: Some((item.id.clone(), label, color)),
                sessions: live.iter().map(|r| r.key()).collect(),
            });
        }
        // A docked context remains reachable even after its pane or daemon has gone away.
        for (owner, snapshot) in &self.snapshots {
            for (id, context) in &snapshot.contexts {
                if !self.context_docked(context)
                    || represented.contains(&(owner.clone(), id.clone()))
                {
                    continue;
                }
                let key = format!("context:{owner}:{id}");
                self.context_refs
                    .insert(key.clone(), (owner.clone(), id.clone()));
                entries.push(DockEntry {
                    sessions: vec![key.clone()],
                    key,
                    title: context.title().into(),
                    state: WorkState::Saved,
                    item: None,
                });
            }
        }
        entries.sort_by(|a, b| a.title.cmp(&b.title).then(a.key.cmp(&b.key)));
        entries
    }

    /// The saved context that remembers on its host whether this session is docked.
    fn dock_context(&self, key: &str) -> Option<(String, String, potty::contexts::Context)> {
        self.context_refs
            .get(key)
            .filter(|_| !self.temporary_dock.contains(key))
            .and_then(|(owner, id)| {
                let snapshot = self.snapshots.get(owner)?;
                snapshot.supports_docking.then(|| {
                    (
                        owner.clone(),
                        id.clone(),
                        snapshot.contexts.get(id).cloned(),
                    )
                })
            })
            .and_then(|(owner, id, context)| context.map(|c| (owner, id, c)))
    }

    fn dock_button(&mut self, ui: &mut egui::Ui, key: &str, docked: bool) {
        let persistent = self.dock_context(key);
        let enabled = persistent.as_ref().is_none_or(|(owner, id, _)| {
            self.writable_owners.contains(owner)
                && !self
                    .pending_docks
                    .contains_key(&(owner.clone(), id.clone()))
        });
        let tooltip = if !enabled {
            "Waiting for the owning host; reconnect or refresh to update the dock"
        } else if !docked {
            "Restore session from dock"
        } else if persistent.is_some() {
            "Dock session (saved on its host)"
        } else {
            "Dock session for this window only; persistence requires saved contexts and an updated remote daemon"
        };
        if ui
            .add_enabled_ui(enabled, |ui| {
                dock_icon_button(ui, docked, "session", 24.0).on_hover_text(tooltip)
            })
            .inner
            .on_disabled_hover_text(tooltip)
            .clicked()
        {
            self.request_dock(key, docked);
            if docked {
                self.expanded = None;
            } else {
                self.view = if key.starts_with("context:") {
                    View::Recent
                } else if self.view == View::Items {
                    View::Items
                } else {
                    View::Current
                };
                self.search.clear();
                self.filter = Filter::All;
                if self
                    .store
                    .records
                    .get(key)
                    .is_some_and(|r| r.state == potty::agent::State::Ended)
                {
                    self.show_ended = true;
                }
                self.expanded = Some(key.into());
                self.reveal_item = Some(key.into());
            }
        }
    }

    /// Ask the owning host to dock or undock a session, or do it for this window only where
    /// that is not possible.
    fn request_dock(&mut self, key: &str, docked: bool) {
        if docked
            && let Some(record) = self.dock_record(key)
            && self.session_dock_overridden(record)
        {
            self.actions.push(OverviewAction::Item(
                potty::items::Edit::ClearSessionDockOverride {
                    session: potty::items::Session::of(record),
                },
            ));
        }
        let persistent = self.dock_context(key);
        if let Some((owner, id, context)) = persistent {
            self.pending_docks.insert(
                (owner.clone(), id.clone()),
                PendingDock {
                    expected: context.edited,
                    docked,
                    started: std::time::Instant::now(),
                },
            );
            self.actions.push(OverviewAction::EditContext(
                potty::contexts::Message::Dock {
                    owner,
                    id,
                    expected: context.edited,
                    docked,
                },
            ));
        } else if docked {
            self.temporary_dock.insert(key.into());
        } else {
            self.temporary_dock.remove(key);
        }
    }

    /// Clear a session's own dock mark where that can be done now. The mark on its host covers
    /// the saved context, so left there it would dock the pane's next conversation.
    fn clear_dock_mark(&mut self, key: &str) {
        self.temporary_dock.remove(key);
        let clearable = self.dock_context(key).is_some_and(|(owner, id, context)| {
            context.docked
                && self.writable_owners.contains(&owner)
                && !self.pending_docks.contains_key(&(owner, id))
        });
        if clearable {
            self.request_dock(key, false);
        }
    }

    /// The dock entry's control that puts a work item back in the list.
    fn restore_item_button(&mut self, ui: &mut egui::Ui, id: &str) {
        if !dock_icon_button(ui, false, "work item", 24.0)
            .on_hover_text("Restore work item from dock")
            .clicked()
        {
            return;
        }
        self.actions
            .push(OverviewAction::Item(potty::items::Edit::Dock {
                id: id.to_owned(),
                docked: false,
            }));
        self.view = View::Items;
        self.search.clear();
        self.filter = Filter::All;
        self.collapsed_items.remove(id);
        self.reveal_work_item = Some(id.to_owned());
    }

    fn dock_row(&mut self, ui: &mut egui::Ui, entry: &DockEntry) {
        let target = entry
            .sessions
            .iter()
            .find(|key| self.locations.contains_key(*key));
        let linked = target.is_some();
        let focused = self.focused_pane.is_some()
            && entry
                .sessions
                .iter()
                .any(|key| self.locations.get(key).copied() == self.focused_pane);
        let (status, color) = match &entry.item {
            Some((_, label, color)) => ((*label).to_owned(), *color),
            None if entry.state == WorkState::Saved => ("Saved".to_owned(), entry.state.color()),
            None if !linked && !self.demo => (
                format!("Last: {}", entry.state.label().to_lowercase()),
                entry.state.color(),
            ),
            None => (entry.state.label().to_owned(), entry.state.color()),
        };
        let background = ui.painter().add(egui::Shape::Noop);
        let response = ui
            .scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.set_min_height(24.0);
                    match &entry.item {
                        Some((id, ..)) => self.restore_item_button(ui, id),
                        None => self.dock_button(ui, &entry.key, false),
                    }
                    let status_width = ui.fonts_mut(|fonts| {
                        fonts
                            .layout_no_wrap(
                                status.clone(),
                                egui::TextStyle::Small.resolve(ui.style()),
                                color,
                            )
                            .size()
                            .x
                    });
                    let width =
                        (ui.available_width() - status_width - ui.spacing().item_spacing.x - 8.0)
                            .max(0.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 24.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(width);
                            ui.add(egui::Label::new(&entry.title).truncate())
                                .on_hover_text(&entry.title);
                        },
                    );
                    ui.label(egui::RichText::new(status).small().color(color));
                });
            })
            .response;
        if response.hovered() || focused {
            ui.painter().set(
                background,
                egui::Shape::rect_filled(response.rect, 0, chrome_hover()),
            );
        }
        if focused {
            ui.painter().rect_stroke(
                response.rect,
                0,
                active_item_stroke(),
                egui::StrokeKind::Inside,
            );
            if self.reveal_focus {
                response.scroll_to_me(None);
            }
        }
        if response.clicked()
            && let Some(key) = target
        {
            self.actions.push(OverviewAction::Open(key.clone()));
        }
        response.on_hover_text(if linked {
            "Switch to pane"
        } else if entry.item.is_some() {
            "No open pane; restore the work item to view its details"
        } else {
            "Pane unavailable; restore the item to view its details"
        });
    }

    fn matches(&self, session: &SampleSession, filter: Filter) -> bool {
        !self.dismissed.contains(session.id)
            && match filter {
                Filter::All => true,
                Filter::NeedsYou => session.state == WorkState::NeedsYou,
                Filter::Finished => matches!(
                    session.state,
                    WorkState::Finished | WorkState::ResponseReady
                ),
            }
    }

    fn saved_rows(&mut self, ui: &mut egui::Ui) {
        let query = self.search.to_lowercase();
        let mut contexts: Vec<_> = self
            .snapshots
            .iter()
            .flat_map(|(owner, s)| s.contexts.values().map(move |c| (owner.clone(), c.clone())))
            .filter(|(_, c)| !self.context_docked(c))
            .filter(|(_, c)| self.view != View::Saved || c.annotation.kept)
            .filter(|(_, c)| {
                query.is_empty()
                    || format!(
                        "{} {} {} {}",
                        c.title(),
                        c.annotation.notes,
                        c.annotation.links.join(" "),
                        c.sessions
                            .iter()
                            .map(|r| format!(
                                "{} {} {} {}",
                                r.host,
                                r.cwd,
                                r.session,
                                r.briefing.as_ref().map_or("", |b| b.summary.as_str())
                            ))
                            .collect::<Vec<_>>()
                            .join(" ")
                    )
                    .to_lowercase()
                    .contains(&query)
            })
            .collect();
        contexts.sort_by_key(|(_, c)| std::cmp::Reverse(c.updated));
        if contexts.is_empty() {
            ui.add_space(20.0);
            ui.label(
                egui::RichText::new(if self.search.is_empty() {
                    if self.view == View::Saved {
                        "No saved contexts"
                    } else {
                        "No recent contexts"
                    }
                } else {
                    "No matching contexts"
                })
                .color(chrome_muted()),
            );
        }
        for (owner, context) in contexts {
            let key = format!("context:{owner}:{}", context.id);
            let live = self.context_refs.iter().find_map(|(key, (o, id))| {
                (o == &owner && id == &context.id)
                    .then(|| self.locations.get(key).copied())
                    .flatten()
            });
            if let Some(pane) = live {
                self.locations.insert(key.clone(), pane);
            }
            self.context_refs
                .insert(key.clone(), (owner.clone(), context.id.clone()));
            let r = context.sessions.last().unwrap();
            let briefing = r.briefing.as_ref();
            let age = format!(
                "{}m ago",
                potty::agent::now().saturating_sub(context.updated) / 60_000_000_000
            );
            let milestones: Vec<_> = briefing
                .map(|b| b.milestones.iter().map(String::as_str).collect())
                .unwrap_or_default();
            let row = SampleSession {
                id: &key,
                title: context.title(),
                tool: match r.tool {
                    potty::notify::Tool::Claude => "Claude",
                    potty::notify::Tool::Codex => "Codex",
                    _ => "Agent",
                },
                host: &r.host,
                cwd: &r.cwd,
                state: WorkState::Saved,
                availability: None,
                summary: briefing.map_or(r.prompt.as_str(), |b| b.summary.as_str()),
                newer_prompt: None,
                next: briefing.map_or("", |b| b.next.as_str()),
                age: &age,
                milestones: &milestones,
            };
            let response = ui.push_id(&key, |ui| {
                self.row(
                    ui,
                    &row,
                    "Last recorded briefing",
                    briefing.is_none(),
                    RowExtras::default(),
                )
            });
            if self.reveal_item.as_deref() == Some(&key)
                || (self.reveal_focus
                    && self.focused_pane.is_some()
                    && self.locations.get(&key).copied() == self.focused_pane)
            {
                response.inner.scroll_to_me(None);
                self.reveal_focus = false;
                self.reveal_item = None;
            }
        }
        self.reveal_focus = false;
    }

    fn context_details(&mut self, ui: &mut egui::Ui, key: &str) {
        if !self.contexts_enabled {
            return;
        }
        let Some((owner, id)) = self.context_refs.get(key).cloned() else {
            return;
        };
        let Some(context) = self
            .snapshots
            .get(&owner)
            .and_then(|s| s.contexts.get(&id))
            .cloned()
        else {
            return;
        };
        ui.separator();
        if self
            .editor
            .as_ref()
            .is_some_and(|e| e.owner == owner && e.id == id)
        {
            self.context_editor(ui, key, owner, id);
            return;
        }
        if !context.annotation.notes.is_empty() {
            ui.label(
                egui::RichText::new("Notes")
                    .small()
                    .strong()
                    .color(chrome_muted()),
            );
            egui::ScrollArea::vertical()
                .id_salt(("notes", key))
                .max_height(120.0)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(&context.annotation.notes).wrap());
                });
        }
        for link in &context.annotation.links {
            // Only HTTP(S) links accepted by the store. No shell commands or file URLs.
            let mut label = egui::text::LayoutJob::simple(
                link.clone(),
                egui::TextStyle::Body.resolve(ui.style()),
                chrome_accent(),
                ui.available_width(),
            );
            label.wrap.max_rows = 1;
            label.wrap.break_anywhere = true;
            ui.add(egui::Hyperlink::from_label_and_url(label, link))
                .on_hover_text(link);
        }
        if let Some(record) = context.sessions.last() {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("Agent session")
                    .small()
                    .color(chrome_muted()),
            );
            ui.horizontal(|ui| {
                if ui
                    .small_button("Copy ID")
                    .on_hover_text("Copy agent session ID")
                    .clicked()
                {
                    ui.ctx().copy_text(record.session.clone());
                }
                ui.add(
                    egui::Label::new(format!("{:?}: {}", record.tool, record.session)).truncate(),
                )
                .on_hover_text(&record.session);
            });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !record.cwd.is_empty(),
                        egui::Button::new("Copy path").small(),
                    )
                    .on_hover_text("Copy recorded working directory")
                    .clicked()
                {
                    ui.ctx().copy_text(record.cwd.clone());
                }
                ui.add(egui::Label::new(&record.cwd).truncate())
                    .on_hover_text(&record.cwd);
            });
            ui.add_space(6.0);
        }
    }

    fn item_actions(&mut self, ui: &mut egui::Ui, key: &str) {
        let context = self.context_refs.get(key).and_then(|(owner, id)| {
            Some((
                owner.clone(),
                id.clone(),
                self.snapshots.get(owner)?.contexts.get(id)?.clone(),
            ))
        });
        if self
            .editor
            .as_ref()
            .is_some_and(|e| self.context_refs.get(key) == Some(&(e.owner.clone(), e.id.clone())))
        {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().button_padding.x = 4.0;
            if let Some((owner, id, context)) = &context {
                let writable = self.writable_owners.contains(owner)
                    && !self
                        .pending_docks
                        .contains_key(&(owner.clone(), id.clone()));
                if !self.live_view()
                    && !self.locations.contains_key(key)
                    && ui
                        .add_enabled(writable, egui::Button::new("Open shell").small())
                        .on_hover_text("Open a new shell in the recorded directory")
                        .clicked()
                {
                    self.actions.push(OverviewAction::OpenContext {
                        owner: owner.clone(),
                        id: id.clone(),
                    });
                }
                if !context.annotation.kept
                    && ui
                        .add_enabled(writable, egui::Button::new("Keep").small())
                        .clicked()
                {
                    let mut annotation = context.annotation.clone();
                    annotation.kept = true;
                    self.actions.push(OverviewAction::EditContext(
                        potty::contexts::Message::Edit {
                            owner: owner.clone(),
                            id: id.clone(),
                            expected: context.edited,
                            annotation,
                        },
                    ));
                }
                if ui
                    .add_enabled(writable, egui::Button::new("Edit notes").small())
                    .clicked()
                {
                    self.editor = Some(Editor {
                        owner: owner.clone(),
                        id: id.clone(),
                        expected: context.edited,
                        annotation: context.annotation.clone(),
                        links: context.annotation.links.join("\n"),
                        pending: false,
                        pending_since: None,
                    });
                    self.editor_visible = true;
                    self.context_error = None;
                }
                if !self.live_view()
                    && ui
                        .add_enabled(writable, egui::Button::new("Forget...").small())
                        .clicked()
                {
                    self.forget = Some((owner.clone(), id.clone()));
                }
            }
            if self.live_view() {
                self.item_menu(ui, key);
                // A session in a work item is docked with the item, from the item's card.
                let record = self.store.records.get(key);
                if record.and_then(|r| self.item_of(r)).is_none() {
                    self.dock_button(ui, key, true);
                }
            }
            if self.demo || self.live_view() {
                align_right(ui, "Dismiss");
                if ui.small_button("Dismiss").clicked() {
                    if self.demo {
                        self.dismissed.insert(key.to_owned());
                    } else if let Some(record) = self.store.records.get_mut(key) {
                        record.dismissed = record.revision();
                        self.actions
                            .push(OverviewAction::Dismiss(Box::new(record.clone())));
                    }
                    self.expanded = None;
                }
            }
        });
        let Some((owner, id, context)) = context else {
            return;
        };
        if self.forget.as_ref() == Some(&(owner.clone(), id.clone())) {
            ui.label(
                egui::RichText::new("Forget this context and its notes?")
                    .small()
                    .color(chrome_warn()),
            );
            ui.horizontal(|ui| {
                if ui.button("Forget").clicked() {
                    self.actions.push(OverviewAction::EditContext(
                        potty::contexts::Message::Forget {
                            owner: owner.clone(),
                            id: id.clone(),
                            expected: context.edited,
                        },
                    ));
                    self.forget = None;
                }
                if ui.button("Cancel").clicked() {
                    self.forget = None;
                }
            });
        }
    }

    fn context_editor(&mut self, ui: &mut egui::Ui, key: &str, owner: String, id: String) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        if editor.owner != owner || editor.id != id {
            return;
        }
        self.editor_visible = true;
        ui.add_space(6.0);
        let mut cancel = false;
        ui.add_enabled_ui(!editor.pending, |ui| {
            ui.label(egui::RichText::new("Name").small().color(chrome_muted()));
            ui.add(
                egui::TextEdit::singleline(&mut editor.annotation.name)
                    .desired_width(f32::INFINITY)
                    .char_limit(120),
            );
            ui.label(egui::RichText::new("Notes").small().color(chrome_muted()));
            egui::ScrollArea::vertical()
                .id_salt(("edit-notes", key))
                .max_height(110.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut editor.annotation.notes)
                            .desired_rows(4)
                            .desired_width(f32::INFINITY)
                            .char_limit(8192),
                    );
                });
            ui.label(egui::RichText::new("Links").small().color(chrome_muted()));
            egui::ScrollArea::vertical()
                .id_salt(("edit-links", key))
                .max_height(65.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut editor.links)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY)
                            .char_limit(32768),
                    );
                });
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    editor.annotation.links = editor
                        .links
                        .lines()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect();
                    editor.annotation.normalize();
                    editor.annotation.kept = true;
                    if editor.annotation.valid() {
                        editor.pending = true;
                        editor.pending_since = Some(std::time::Instant::now());
                        self.actions.push(OverviewAction::EditContext(
                            potty::contexts::Message::Edit {
                                owner,
                                id,
                                expected: editor.expected,
                                annotation: editor.annotation.clone(),
                            },
                        ));
                    } else {
                        self.context_error = Some(
                            "Use a short name, notes up to 8 KB, and up to 16 HTTP(S) links."
                                .into(),
                        );
                    }
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if editor.pending {
            ui.label(
                egui::RichText::new("Saving...")
                    .small()
                    .color(chrome_muted()),
            );
        }
        if cancel {
            self.editor = None;
        }
    }

    fn sorted_records(&self) -> Vec<potty::agent::Record> {
        let mut records: Vec<_> = self
            .store
            .records
            .values()
            .filter(|r| self.matches_live(r, self.filter))
            .filter(|r| !self.is_docked(&r.key()))
            .cloned()
            .collect();
        // Resolved panes group local and remote sessions alike. Detached sessions use their
        // original transport identity so equal remote pane IDs never group unrelated hosts.
        records.sort_by_cached_key(|r| {
            let key = r.key();
            match self.locations.get(&key) {
                Some(pane) => (0, *pane, String::new(), String::new(), None, key),
                None => (1, 0, r.origin.clone(), r.host.clone(), r.pane, key),
            }
        });
        // A sub-agent follows the session that started it. One whose parent is not listed
        // (filtered out, docked, dismissed) keeps its own place.
        let listed: std::collections::HashSet<String> = records.iter().map(|r| r.key()).collect();
        let nested = |r: &potty::agent::Record| r.parent_key().filter(|key| listed.contains(key));
        let (mut pending, roots): (Vec<_>, Vec<_>) =
            records.into_iter().partition(|r| nested(r).is_some());
        let mut records = Vec::with_capacity(listed.len());
        for root in roots {
            let mut family = vec![root];
            let mut next = 0;
            while next < family.len() {
                let key = family[next].key();
                let (children, rest) = pending
                    .into_iter()
                    .partition(|r| nested(r).as_deref() == Some(key.as_str()));
                pending = rest;
                let at = next + 1;
                family.splice(at..at, children);
                next += 1;
            }
            records.extend(family);
        }
        // Only a parent cycle could strand a row here; show it rather than lose it.
        records.extend(pending);
        records
    }

    /// How deep `record` sits under listed ancestors, for indentation.
    fn depth(&self, record: &potty::agent::Record, listed: &[potty::agent::Record]) -> usize {
        let mut depth = 0;
        let mut key = record.parent_key();
        while let Some(parent) = key
            .as_ref()
            .and_then(|key| listed.iter().find(|r| &r.key() == key))
        {
            depth += 1;
            if depth >= 4 {
                break;
            }
            key = parent.parent_key();
        }
        depth
    }

    fn live_rows(&mut self, ui: &mut egui::Ui) {
        let records = self.sorted_records();
        let reveal = self.reveal_target(&records);
        if records.is_empty() {
            ui.add_space(20.0);
            ui.label(egui::RichText::new("No sessions").color(chrome_muted()));
        }
        for r in &records {
            self.live_row(ui, r, &records, reveal.as_deref(), Place::List);
        }
        // Do not keep pulling the scroll position toward a filtered-out or missing session.
        self.reveal_focus = false;
    }

    /// The first listed session in the focused pane, when the panel should scroll to it.
    fn reveal_target(&self, records: &[potty::agent::Record]) -> Option<String> {
        if !self.reveal_focus {
            return None;
        }
        records.iter().find_map(|r| {
            let key = r.key();
            self.locations
                .get(&key)
                .copied()
                .filter(|pane| Some(*pane) == self.focused_pane)
                .map(|_| key)
        })
    }

    fn live_row(
        &mut self,
        ui: &mut egui::Ui,
        r: &potty::agent::Record,
        records: &[potty::agent::Record],
        reveal: Option<&str>,
        place: Place,
    ) {
        use potty::agent::State;
        let key = r.key();
        let depth = self.depth(r, records);
        let custom_title = self
            .context_refs
            .get(&key)
            .and_then(|(owner, id)| self.snapshots.get(owner)?.contexts.get(id))
            .map(|c| c.annotation.name.clone())
            .filter(|s| !s.is_empty());
        let has_briefing = r.briefing.is_some();
        let prompt_only = !has_briefing && (r.response_at <= r.prompt_at || r.response.is_empty());
        let source = if has_briefing {
            if r.prompt_at > r.briefing_at {
                "Agent briefing (older than prompt)"
            } else {
                "Agent briefing"
            }
        } else {
            if r.response_at > r.prompt_at && !r.response.is_empty() {
                "Latest response (no briefing)"
            } else {
                "Latest prompt (no briefing)"
            }
        };
        let ts = if has_briefing {
            r.briefing_at
        } else if r.response_at > r.prompt_at && !r.response.is_empty() {
            r.response_at
        } else if !r.prompt.is_empty() {
            r.prompt_at
        } else {
            r.state_at
        };
        let age = match potty::agent::now().saturating_sub(ts) / 60_000_000_000 {
            minutes @ ..120 => format!("{minutes}m ago"),
            minutes @ ..2880 => format!("{}h ago", minutes / 60),
            minutes => format!("{}d ago", minutes / 1440),
        };
        let fallback_title = if r.prompt.is_empty() {
            "Agent session".to_owned()
        } else {
            potty::agent::excerpt(
                r.prompt.trim().lines().next().unwrap_or("Agent session"),
                120,
            )
        };
        let summary = r
            .briefing
            .as_ref()
            .map(|b| b.summary.as_str())
            .unwrap_or_else(|| {
                if r.response_at > r.prompt_at && !r.response.is_empty() {
                    &r.response
                } else {
                    &r.prompt
                }
            });
        let next = if r.state == State::NeedsYou {
            "Approval requested in the agent"
        } else {
            r.briefing
                .as_ref()
                .map(|b| b.next.as_str())
                .unwrap_or(match r.state {
                    State::NeedsYou => "Approval requested",
                    State::ResponseReady => "Review the response",
                    State::Ended => "Session ended",
                    _ => "No next step reported",
                })
        };
        let milestones: Vec<&str> = r
            .briefing
            .as_ref()
            .map(|b| b.milestones.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let location = if r.branch.is_empty() {
            r.cwd.clone()
        } else {
            format!("{} | {}", r.branch, r.cwd)
        };
        let subagents = self
            .store
            .children(&key)
            .filter(|c| c.listed() && c.state != State::Ended)
            .fold((0, 0), |(all, busy), c| {
                let busy = busy + usize::from(matches!(c.state, State::Working | State::NeedsYou));
                (all + 1, busy)
            });
        let row = SampleSession {
            id: &key,
            title: custom_title.as_deref().unwrap_or_else(|| {
                r.briefing
                    .as_ref()
                    .map(|b| b.title.as_str())
                    .unwrap_or(&fallback_title)
            }),
            tool: match (r.tool, r.parent.is_some()) {
                (potty::notify::Tool::Codex, false) => "Codex",
                (potty::notify::Tool::Claude, false) => "Claude",
                (_, false) => "Agent",
                (potty::notify::Tool::Codex, true) => "Sub-agent | Codex",
                (potty::notify::Tool::Claude, true) => "Sub-agent | Claude",
                (_, true) => "Sub-agent",
            },
            host: &r.host,
            cwd: &location,
            state: WorkState::from_live(r.state),
            availability: (r.state != State::Ended && !self.locations.contains_key(&key))
                .then_some("Pane unavailable"),
            summary,
            newer_prompt: (has_briefing && r.prompt_at > r.briefing_at).then_some(&r.prompt),
            next,
            age: &age,
            milestones: &milestones,
        };
        let background = r
            .background
            .as_ref()
            .filter(|b| b.tasks > 0 && r.state != State::Ended)
            .map(|b| (b, r.background_at));
        // What the session itself declared. Its to-dos are on its item's card, if it has one.
        let mut declared: Vec<String> =
            r.standing_waits().iter().map(|w| wait_line(r, w)).collect();
        if self.item_of(r).is_none() {
            let todos = r.declared.iter().flat_map(|d| &d.todos);
            declared.extend(todos.map(|todo| format!("For you: {todo}")));
        }
        let response = ui.push_id(&key, |ui| {
            let mut draw = |ui: &mut egui::Ui| {
                self.row(
                    ui,
                    &row,
                    source,
                    prompt_only,
                    RowExtras {
                        background_tasks: background,
                        subagents,
                        declared: &declared,
                        subagent: r.parent.is_some(),
                        place,
                    },
                )
            };
            if depth == 0 {
                return draw(ui);
            }
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add_space(SUBAGENT_INDENT * depth as f32);
                ui.vertical(draw).inner
            })
            .inner
        });
        if reveal == Some(key.as_str()) || self.reveal_item.as_deref() == Some(&key) {
            response.inner.scroll_to_me(None);
            self.reveal_focus = false;
            self.reveal_item = None;
        }
    }

    /// The work item a session belongs to: its own, or that of the session that started it.
    fn item_of(&self, record: &potty::agent::Record) -> Option<&potty::items::Item> {
        let mut record = record;
        for _ in 0..8 {
            match record
                .parent_key()
                .and_then(|key| self.store.records.get(&key))
            {
                Some(parent) => record = parent,
                None => break,
            }
        }
        if record.parent.is_some() {
            return None;
        }
        self.items
            .as_ref()?
            .item_of(&potty::items::Session::of(record))
    }

    /// Live sessions grouped under their work items, then the ones that have none.
    fn item_rows(&mut self, ui: &mut egui::Ui) {
        let Some(snapshot) = self.items.clone() else {
            return;
        };
        let records = self.sorted_records();
        let reveal = self.reveal_target(&records);
        let mut groups: std::collections::HashMap<&str, Vec<usize>> = Default::default();
        let mut unassigned = Vec::new();
        for (index, record) in records.iter().enumerate() {
            match self.item_of(record).and_then(|i| snapshot.items.get(&i.id)) {
                Some(item) => groups.entry(item.id.as_str()).or_default().push(index),
                None => unassigned.push(index),
            }
        }
        // Folding is the user's choice, so a pane taking focus does not undo it: the folded
        // card is scrolled to and outlined in place of the session.
        if let Some(index) = reveal
            .as_ref()
            .and_then(|key| records.iter().position(|r| &r.key() == key))
            && let Some((id, _)) = groups.iter().find(|(_, rows)| rows.contains(&index))
            && self.collapsed_items.contains(*id)
        {
            self.reveal_work_item = Some((*id).to_owned());
        }
        // Items with live sessions keep the session order; the rest follow, newest first.
        let mut order: Vec<&potty::items::Item> = snapshot
            .items
            .values()
            .filter(|item| {
                !item.docked
                    && (groups.contains_key(item.id.as_str()) || self.filter == Filter::All)
            })
            .collect();
        order.sort_by_key(|item| match groups.get(item.id.as_str()) {
            Some(rows) => (0, rows[0] as u64),
            None => (1, u64::MAX - item.updated),
        });
        if order.is_empty() && unassigned.is_empty() {
            let text = if snapshot.items.values().any(|item| item.docked) {
                "Nothing to list. Docked work items are below."
            } else {
                "No work items. Use New item, or expand a session and choose Item."
            };
            ui.add_space(20.0);
            ui.add(egui::Label::new(egui::RichText::new(text).color(chrome_muted())).wrap());
        }
        for item in order {
            let live: Vec<&potty::agent::Record> = groups
                .get(item.id.as_str())
                .into_iter()
                .flatten()
                .map(|index| &records[*index])
                .collect();
            let open = !self.collapsed_items.contains(&item.id);
            // One frame holds the item and its sessions, so it is plain where an item ends. A
            // folded one is outlined the same way only while one of its sessions has the focus.
            let focused = self.focused_pane.is_some()
                && live
                    .iter()
                    .any(|r| self.locations.get(&r.key()).copied() == self.focused_pane);
            let stroke = if open || focused {
                item_box_stroke()
            } else {
                chrome_stroke()
            };
            let whole = ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.push_id(("item", &item.id), |ui| self.item_header(ui, item, &live));
                if !open {
                    return;
                }
                for (index, record) in live.iter().enumerate() {
                    let inset = if index == 0 { 0.0 } else { 9.0 };
                    let x = ui.max_rect().x_range().shrink(inset);
                    let line = if index == 0 { stroke } else { chrome_stroke() };
                    let line = egui::Shape::hline(x, ui.cursor().top(), line);
                    let last = index + 1 == live.len();
                    let place = Place::Items { last };
                    self.live_row(ui, record, &records, reveal.as_deref(), place);
                    // Over the highlight of the rows it separates.
                    ui.painter().add(line);
                }
            });
            ui.painter().rect_stroke(
                whole.response.rect,
                ITEM_CORNER,
                stroke,
                egui::StrokeKind::Inside,
            );
            ui.add_space(6.0);
        }
        if !unassigned.is_empty() {
            ui.label(
                egui::RichText::new("Unassigned")
                    .small()
                    .strong()
                    .color(chrome_muted()),
            )
            .on_hover_text("Sessions in no work item. Expand one and use Item to assign it.");
            for index in unassigned {
                let place = Place::Items { last: true };
                self.live_row(ui, &records[index], &records, reveal.as_deref(), place);
            }
        }
        self.reveal_focus = false;
    }

    /// Who has to act next on an item, given its listed sessions.
    fn ball(
        &self,
        item: &potty::items::Item,
        live: &[&potty::agent::Record],
    ) -> (&'static str, egui::Color32) {
        use potty::agent::{State, WaitOn};
        use potty::nudge::Outcome;
        let has = |state: State| live.iter().any(|r| r.state == state);
        let waits = |on: Option<WaitOn>| {
            live.iter()
                .flat_map(|r| r.standing_waits())
                .any(|w| on.is_none_or(|on| w.on == on))
        };
        let blue = crate::chrome_blue();
        // Who has to act next, as far as the sessions (sub-agents included) can tell.
        let observed = self.observed_for(item);
        // Set to Done by hand, an item asks for nothing more, whatever is still open on it.
        let done = item.stage == Some(potty::items::Stage::Done);
        let waiting = if done {
            None
        } else {
            let states: Vec<_> = observed.iter().map(|o| &o.state).collect();
            waiting_on(&states)
        };
        let offers = |outcome| {
            live.iter().any(|record| {
                self.nudges.iter().any(|nudge| {
                    nudge.outcome == outcome
                        && potty::nudge::Tracker::stands(nudge, record)
                        && !self.session_replaced(&nudge.session, record)
                })
            })
        };
        // With several results to pass on, the worst one names them.
        let offered = [
            (Outcome::Failed, "CI failed", chrome_error()),
            (Outcome::Canceled, "Pipeline canceled", chrome_warn()),
            (Outcome::Passed, "Pipeline passed", chrome_warn()),
        ]
        .into_iter()
        .find(|(outcome, ..)| !done && offers(*outcome));
        if has(State::NeedsYou) || (!done && item.open_todos() > 0) || waits(Some(WaitOn::User)) {
            // Something only the user can do is open, whatever the agents are up to.
            ("Needs you", chrome_warn())
        } else if let Some((_, label, color)) = offered {
            (label, color)
        } else if has(State::Working) {
            ("Agent working", chrome_accent())
        } else if done {
            ("Done", WorkState::Finished.color())
        } else if let Some(waiting) = waiting {
            // With no agent busy, what the services show says more than "response ready".
            waiting
        } else if waits(Some(WaitOn::Pipeline)) {
            // Nothing observed: fall back on what the agents say they wait for.
            ("Waiting on CI", blue)
        } else if waits(Some(WaitOn::Review)) {
            ("Waiting on reviewer", blue)
        } else if waits(None) {
            ("Waiting", blue)
        } else if has(State::ResponseReady) {
            ("Response ready", WorkState::ResponseReady.color())
        } else if live.is_empty() {
            ("No live session", chrome_muted())
        } else {
            ("Idle", chrome_muted())
        }
    }

    /// The top of one work item's box, or all of it while folded: then always two lines.
    fn item_header(
        &mut self,
        ui: &mut egui::Ui,
        item: &potty::items::Item,
        live: &[&potty::agent::Record],
    ) {
        use potty::items::{Edit, Stage};
        let collapsed = self.collapsed_items.contains(&item.id);
        let observed = self.observed_for(item);
        let (ball, ball_color) = self.ball(item, live);
        // A merge request an agent only mentioned can be somebody else's, so it does not finish
        // the item by being merged.
        let stage = potty::services::stage(
            item,
            observed
                .iter()
                .filter(|o| o.certain || o.state.merge_requests.iter().any(|mr| mr.open()))
                .map(|o| &o.state),
        );
        let focused = collapsed
            && self.focused_pane.is_some()
            && live
                .iter()
                .any(|r| self.locations.get(&r.key()).copied() == self.focused_pane);
        let sessions = live.iter().filter(|r| r.parent.is_none()).count();
        let mut editor = self
            .item_editor
            .take_if(|(id, ..)| id == &item.id && !collapsed);
        let mut edit = None;
        let mut answered = None;
        let mut stop_editing = false;
        let fill = ui.painter().add(egui::Shape::Noop);
        let builder = egui::UiBuilder::new().sense(egui::Sense::click());
        let card = ui.scope_builder(builder, |ui| {
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(9, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.spacing_mut().interact_size.y = ui.text_style_height(&egui::TextStyle::Body);
                    ui.horizontal(|ui| {
                        let ball_width = ui.fonts_mut(|fonts| {
                            fonts
                                .layout_no_wrap(
                                    ball.to_owned(),
                                    egui::TextStyle::Small.resolve(ui.style()),
                                    ball_color,
                                )
                                .size()
                                .x
                        });
                        fold_arrow(ui, !collapsed);
                        let title_width = (ui.available_width() - ball_width - 12.0).max(30.0);
                        // Heavier than a session's title: the two are told apart at a glance.
                        let mut font = egui::TextStyle::Body.resolve(ui.style());
                        font.family = crate::title_family();
                        let height = ui.fonts_mut(|fonts| fonts.row_height(&font));
                        ui.allocate_ui_with_layout(
                            egui::vec2(title_width, height),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                let title = egui::RichText::new(item.title()).font(font).strong();
                                ui.add(egui::Label::new(title).truncate())
                            },
                        )
                        .inner
                        .on_hover_text(item.title());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(egui::RichText::new(ball).small().color(ball_color));
                        });
                    });
                    let mut about = format!(
                        "{} | {}",
                        stage.label(),
                        match sessions {
                            0 => "no live session".to_owned(),
                            1 => "1 session".to_owned(),
                            n => format!("{n} sessions"),
                        }
                    );
                    if collapsed {
                        match item.open_todos() {
                            0 => {}
                            1 => about.push_str(" | 1 to-do"),
                            n => about.push_str(&format!(" | {n} to-dos")),
                        }
                        ui.horizontal(|ui| {
                            ui.add_space(FOLD_ARROW + ui.spacing().item_spacing.x);
                            stage_rail(ui, stage, 56.0);
                            if let Some(ticket) = item.tickets.first() {
                                self.ticket_name(ui, ticket);
                            }
                            if item.tickets.len() > 1 {
                                let more = format!("+{}", item.tickets.len() - 1);
                                ui.label(egui::RichText::new(more).small().color(chrome_muted()))
                                    .on_hover_text(item.tickets[1..].join(", "));
                            }
                            let about = egui::RichText::new(about).small().color(chrome_muted());
                            ui.add(egui::Label::new(about).truncate());
                        });
                        return;
                    }
                    stage_rail(ui, stage, ui.available_width()).on_hover_text(about);
                    if !item.tickets.is_empty() || !item.branches.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            for ticket in &item.tickets {
                                let state = self
                                    .observed_tickets
                                    .get(ticket)
                                    .filter(|state| state.error.is_none());
                                let mut width = small_width(ui, ticket);
                                if let Some(state) = state {
                                    width += CHIP_GAP + small_width(ui, &state.status);
                                }
                                let remove = format!("Remove {ticket} from this item");
                                let removed = chip(ui, width, &remove, |ui| {
                                    self.ticket_name(ui, ticket);
                                    let Some(state) = state else {
                                        return;
                                    };
                                    ui.label(egui::RichText::new(&state.status).small().color(
                                        if state.done {
                                            WorkState::Finished.color()
                                        } else {
                                            chrome_muted()
                                        },
                                    ));
                                });
                                if removed {
                                    edit = Some(Edit::RemoveTicket {
                                        id: item.id.clone(),
                                        ticket: ticket.clone(),
                                    });
                                }
                            }
                            for branch in &item.branches {
                                let width = small_width(ui, &branch.branch);
                                let remove = format!(
                                    "Remove branch {} and its merge requests from this item",
                                    branch.branch
                                );
                                let removed = chip(ui, width, &remove, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&branch.branch)
                                                .small()
                                                .color(chrome_magenta()),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(format!("{} in {}", branch.branch, branch.repo));
                                });
                                if removed {
                                    edit = Some(Edit::RemoveBranch {
                                        id: item.id.clone(),
                                        branch: branch.clone(),
                                    });
                                }
                            }
                        });
                    }
                    for seen in &observed {
                        if !observed_lines(ui, seen) {
                            continue;
                        }
                        let id = item.id.clone();
                        edit = Some(match &seen.link {
                            Some(link) => Edit::HideLink {
                                id,
                                link: link.clone(),
                            },
                            None => Edit::RemoveBranch {
                                id,
                                branch: seen.branch.clone(),
                            },
                        });
                    }
                    for record in live {
                        // A finished pipeline this session waits for: pass it on, or not.
                        let key = record.key();
                        for nudge in self.nudges.iter().filter(|n| n.session == key) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                ui.spacing_mut().button_padding.x = 4.0;
                                ui.label(
                                    egui::RichText::new(nudge.label())
                                        .small()
                                        .color(chrome_accent()),
                                );
                                let tell = format!("Tell {}", tool_name(record.tool));
                                let button = ui.add_enabled(
                                    self.session_owns_pane(&key),
                                    egui::Button::new(tell).small(),
                                );
                                if !button.enabled() {
                                    // Else the click would reach the card and fold it.
                                    let id = button.id.with("disabled");
                                    ui.interact(button.rect, id, egui::Sense::click());
                                }
                                if button
                                    .on_hover_text(format!(
                                        "Types this into the session's pane and presses Enter:\n{}",
                                        nudge.text()
                                    ))
                                    .on_disabled_hover_text(
                                        "Reconnect to this session before sending the pipeline result",
                                    )
                                    .clicked()
                                {
                                    answered = Some((nudge.clone(), true));
                                }
                                if ui.small_button("Dismiss").clicked() {
                                    answered = Some((nudge.clone(), false));
                                }
                            });
                        }
                        for wait in record.standing_waits() {
                            let line = wait_line(record, wait);
                            let hover = if wait.target.is_empty() {
                                line.clone()
                            } else {
                                format!("{line}\n{}", wait.target)
                            };
                            if wait.target.starts_with("https://")
                                && potty::contexts::link_valid(&wait.target)
                            {
                                let text = egui::RichText::new(line)
                                    .small()
                                    .color(crate::chrome_blue());
                                ui.add(egui::Hyperlink::from_label_and_url(text, &wait.target))
                                    .on_hover_text(hover);
                                continue;
                            }
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(line).small().color(chrome_muted()),
                                )
                                .truncate(),
                            )
                            .on_hover_text(hover);
                        }
                    }
                    if !item.todos.is_empty() {
                        ui.add_space(TODO_PADDING);
                    }
                    for todo in &item.todos {
                        let mut done = todo.done;
                        let mut text = egui::RichText::new(&todo.text);
                        if todo.done {
                            text = text.strikethrough().color(chrome_muted());
                        }
                        let who = match &todo.from {
                            Some(session) => format!("Asked by {}", tool_name(session.tool)),
                            None => "Added by you".to_owned(),
                        };
                        // A long text wraps beside the remove control, not under it.
                        let layout = egui::Layout::right_to_left(egui::Align::Min);
                        ui.with_layout(layout, |ui| {
                            if remove_button(ui, "Remove to-do").clicked() {
                                edit = Some(Edit::RemoveTodo {
                                    id: item.id.clone(),
                                    todo: todo.id.clone(),
                                });
                            }
                            let layout = egui::Layout::top_down(egui::Align::Min);
                            ui.with_layout(layout, |ui| {
                                let response = ui.checkbox(&mut done, text).on_hover_text(who);
                                if response.changed() {
                                    edit = Some(Edit::Todo {
                                        id: item.id.clone(),
                                        todo: todo.id.clone(),
                                        done,
                                    });
                                }
                            });
                        });
                    }
                    if !item.todos.is_empty() {
                        ui.add_space(TODO_PADDING);
                    }
                    if let Some((_, name, todo)) = &mut editor {
                        self.item_editor_visible = true;
                        let field = ui.add(
                            egui::TextEdit::singleline(name)
                                .hint_text(if *todo { "To-do for you" } else { "Name" })
                                .char_limit(if *todo { 300 } else { 120 })
                                .desired_width(f32::INFINITY),
                        );
                        let enter =
                            field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
                        if !field.has_focus() && !field.lost_focus() {
                            field.request_focus();
                        }
                        ui.horizontal(|ui| {
                            if ui.small_button("Save").clicked() || enter {
                                edit = Some(if *todo {
                                    Edit::AddTodo {
                                        id: item.id.clone(),
                                        text: name.clone(),
                                    }
                                } else {
                                    Edit::Rename {
                                        id: item.id.clone(),
                                        name: name.clone(),
                                    }
                                });
                                stop_editing = true;
                            }
                            if ui.small_button("Cancel").clicked() || escape {
                                stop_editing = true;
                            }
                        });
                        return;
                    }
                    if self.item_delete.as_ref() == Some(&item.id) {
                        ui.label(
                            egui::RichText::new(
                                "Delete this work item? Its sessions are kept, unassigned.",
                            )
                            .small()
                            .color(chrome_warn()),
                        );
                        ui.horizontal(|ui| {
                            if ui.small_button("Delete").clicked() {
                                edit = Some(Edit::Delete {
                                    id: item.id.clone(),
                                });
                                self.item_delete = None;
                            }
                            if ui.small_button("Cancel").clicked() {
                                self.item_delete = None;
                            }
                        });
                        return;
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.spacing_mut().button_padding.x = 4.0;
                        if ui.small_button("Rename").clicked() {
                            let title = Some(item.title()).filter(|t| *t != potty::items::UNTITLED);
                            let title = title.unwrap_or_default().to_owned();
                            editor = Some((item.id.clone(), title, false));
                        }
                        if ui.small_button("Add to-do").clicked() {
                            editor = Some((item.id.clone(), String::new(), true));
                        }
                        small_menu_button(ui, "Stage", |ui| {
                            let choices = [(None, "Automatic")]
                                .into_iter()
                                .chain(Stage::ALL.map(|s| (Some(s), s.label())));
                            for (choice, label) in choices {
                                if ui.radio(item.stage == choice, label).clicked() {
                                    edit = Some(Edit::Stage {
                                        id: item.id.clone(),
                                        stage: choice,
                                    });
                                    ui.close();
                                }
                            }
                        });
                        let height = ui.spacing().interact_size.y;
                        if dock_icon_button(ui, true, "work item", height)
                            .on_hover_text("Dock this work item with its sessions")
                            .clicked()
                        {
                            edit = Some(Edit::Dock {
                                id: item.id.clone(),
                                docked: true,
                            });
                        }
                        align_right(ui, "Delete item");
                        if ui
                            .small_button("Delete item")
                            .on_hover_text("Delete this work item; its sessions are kept")
                            .clicked()
                        {
                            self.item_delete = Some(item.id.clone());
                        }
                    });
                });
        });
        if card.response.clicked() {
            if collapsed {
                self.collapsed_items.remove(&item.id);
            } else {
                self.collapsed_items.insert(item.id.clone());
                self.item_delete.take_if(|id| id == &item.id);
            }
        }
        if self.reveal_work_item.as_ref() == Some(&item.id) {
            card.response.scroll_to_me(None);
            self.reveal_work_item = None;
        }
        let color = if focused || (collapsed && card.response.hovered()) {
            chrome_hover()
        } else if collapsed {
            chrome_bg()
        } else {
            chrome_surface_2()
        };
        let mut corners = egui::CornerRadius::same(ITEM_CORNER);
        if !collapsed && !live.is_empty() {
            (corners.sw, corners.se) = (0, 0);
        }
        ui.painter().set(
            fill,
            egui::Shape::rect_filled(card.response.rect, corners, color),
        );
        if let Some(editor) = editor.filter(|_| !stop_editing) {
            self.item_editor = Some(editor);
        }
        if matches!(edit, Some(Edit::Delete { .. })) {
            // As when a session is taken out of its item: a dock mark of its own from before
            // must not move it to the dock now.
            for record in live.iter().filter(|r| r.parent.is_none()) {
                self.clear_dock_mark(&record.key());
            }
            self.collapsed_items.remove(&item.id);
        }
        if let Some(edit) = edit {
            self.actions.push(OverviewAction::Item(edit));
        }
        if let Some((nudge, send)) = answered {
            self.actions.push(OverviewAction::Nudge { nudge, send });
        }
    }

    /// A ticket key, linked once JIRA has been asked about it.
    fn ticket_name(&self, ui: &mut egui::Ui, ticket: &str) {
        let name = egui::RichText::new(ticket)
            .small()
            .color(crate::chrome_blue());
        match self.observed_tickets.get(ticket) {
            None => {
                ui.label(name);
            }
            Some(state) => match &state.error {
                Some(error) => {
                    ui.label(name).on_hover_text(error);
                }
                None => {
                    ui.add(egui::Hyperlink::from_label_and_url(name, &state.url))
                        .on_hover_text(&state.summary);
                }
            },
        }
    }

    /// The control on a session's row that moves it between work items.
    fn item_menu(&mut self, ui: &mut egui::Ui, key: &str) {
        use potty::items::{Edit, Session};
        let (Some(snapshot), Some(record)) = (&self.items, self.store.records.get(key)) else {
            return;
        };
        // A sub-agent goes wherever the session that started it goes.
        if record.parent.is_some() {
            return;
        }
        let session = Session::of(record);
        let title = record
            .briefing
            .as_ref()
            .map(|b| b.title.clone())
            .unwrap_or_default();
        let current = snapshot.item_of(&session).map(|item| item.id.clone());
        let mut choices: Vec<_> = snapshot
            .items
            .values()
            .map(|item| (item.updated, item.id.clone(), item.title().to_owned()))
            .collect();
        choices.sort_by_key(|(updated, ..)| std::cmp::Reverse(*updated));
        choices.truncate(24);
        let mut edit = None;
        small_menu_button(ui, "Item", |ui| {
            for (_, id, name) in &choices {
                let name = potty::agent::excerpt(name, 48);
                if ui.radio(current.as_ref() == Some(id), name).clicked() {
                    edit = Some(Edit::Assign {
                        session: session.clone(),
                        title: title.clone(),
                        item: Some(id.clone()),
                    });
                    ui.close();
                }
            }
            if !choices.is_empty() {
                ui.separator();
            }
            if ui.button("New item for this session").clicked() {
                edit = Some(Edit::Assign {
                    session: session.clone(),
                    title: title.clone(),
                    item: None,
                });
                ui.close();
            }
            if current.is_some() && ui.button("No item").clicked() {
                edit = Some(Edit::Detach {
                    session: session.clone(),
                });
                ui.close();
            }
        })
        .on_hover_text("Move this session to another work item");
        // Detach also ignores older session dock marks in the local item store. It does not
        // depend on a remote context update succeeding.
        if matches!(edit, Some(Edit::Detach { .. })) {
            self.clear_dock_mark(key);
        }
        if let Some(edit) = edit {
            self.actions.push(OverviewAction::Item(edit));
        }
    }

    fn matches_live(&self, record: &potty::agent::Record, filter: Filter) -> bool {
        record.listed()
            && (self.show_ended || record.state != potty::agent::State::Ended)
            && live_matches(record.state, filter)
    }

    fn row(
        &mut self,
        ui: &mut egui::Ui,
        session: &SampleSession,
        source: &str,
        prompt_only: bool,
        extras: RowExtras,
    ) -> egui::Response {
        let RowExtras {
            background_tasks,
            subagents,
            declared,
            subagent,
            place,
        } = extras;
        let expanded = self.expanded.as_deref() == Some(session.id);
        let linked = self.locations.get(session.id).copied();
        let focused = linked.is_some() && linked == self.focused_pane;
        let background = ui.painter().add(egui::Shape::Noop);
        let builder = egui::UiBuilder::new().sense(egui::Sense::click());
        let item = ui.scope_builder(builder, |ui| {
            if place != Place::List {
                compact_lines(
                    ui,
                    session,
                    prompt_only,
                    // A sub-agent shares its parent's pane, so the focus is not its own.
                    expanded || (focused && !subagent),
                    expanded,
                    background_tasks,
                    subagents,
                );
            } else {
                let row = egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(8, 9))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.spacing_mut().interact_size.y =
                            ui.text_style_height(&egui::TextStyle::Body);
                        ui.horizontal(|ui| {
                            let status = if session.availability.is_some() {
                                format!("Last: {}", session.state.label().to_lowercase())
                            } else {
                                session.state.label().to_owned()
                            };
                            let status_width = ui.fonts_mut(|fonts| {
                                fonts
                                    .layout_no_wrap(
                                        status.clone(),
                                        egui::TextStyle::Small.resolve(ui.style()),
                                        session.state.color(),
                                    )
                                    .size()
                                    .x
                            });
                            let title_width =
                                (ui.available_width() - status_width - 30.0).max(30.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(
                                    title_width,
                                    ui.text_style_height(&egui::TextStyle::Body),
                                ),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(session.title).strong(),
                                        )
                                        .truncate(),
                                    )
                                },
                            )
                            .inner
                            .on_hover_text(session.title);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(if expanded { "v" } else { ">" });
                                    ui.label(
                                        egui::RichText::new(status)
                                            .small()
                                            .color(session.state.color()),
                                    );
                                },
                            );
                        });
                        let location =
                            format!("{} | {} | {}", session.tool, session.host, session.cwd);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&location).small().color(chrome_muted()),
                            )
                            .truncate(),
                        )
                        .on_hover_text(location);
                        if prompt_only {
                            prompt_excerpt(ui, session.summary);
                        } else {
                            ui.add(egui::Label::new(session.summary).truncate())
                                .on_hover_text(session.summary);
                        }
                        let next = format!(
                            "{}: {}",
                            if session.state == WorkState::NeedsYou {
                                "Needs you"
                            } else {
                                "Next"
                            },
                            session.next
                        );
                        ui.add(
                            egui::Label::new(egui::RichText::new(&next).color(
                                if session.state == WorkState::NeedsYou {
                                    chrome_warn()
                                } else {
                                    chrome_muted()
                                },
                            ))
                            .truncate(),
                        )
                        .on_hover_text(next);
                        if let Some((background, at)) = background_tasks {
                            background_line(ui, background, at);
                        }
                        subagents_line(ui, subagents);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(format!("{source} | {}", session.age))
                                    .small()
                                    .color(chrome_muted()),
                            );
                            if let Some(availability) = session.availability {
                                ui.label(
                                    egui::RichText::new(availability)
                                        .small()
                                        .color(chrome_error()),
                                );
                            } else if session.state == WorkState::Finished {
                                ui.label(
                                    egui::RichText::new("Unreviewed")
                                        .small()
                                        .color(chrome_warn()),
                                );
                            }
                        });
                    });
                if session.state == WorkState::NeedsYou {
                    let rect = row.response.rect;
                    ui.painter().line_segment(
                        [
                            rect.left_top() + egui::vec2(0.0, 9.0),
                            rect.left_bottom() - egui::vec2(0.0, 9.0),
                        ],
                        egui::Stroke::new(2.0, chrome_warn()),
                    );
                }
            }
            if expanded {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(8, 8))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.label(
                            egui::RichText::new(source)
                                .small()
                                .strong()
                                .color(chrome_muted()),
                        );
                        if !prompt_only {
                            ui.add(egui::Label::new(session.summary).wrap());
                        }
                        ui.add(egui::Label::new(session.next).wrap());
                        ui.add_space(6.0);
                        if !session.milestones.is_empty() {
                            ui.label(
                                egui::RichText::new("Milestones")
                                    .small()
                                    .strong()
                                    .color(chrome_muted()),
                            );
                        }
                        for milestone in session.milestones {
                            ui.add(egui::Label::new(format!("- {milestone}")).wrap());
                        }
                        if !declared.is_empty() {
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new("Declared by the agent")
                                    .small()
                                    .strong()
                                    .color(chrome_muted()),
                            );
                        }
                        for line in declared {
                            ui.add(egui::Label::new(format!("- {line}")).wrap());
                        }
                        if let Some(prompt) = session.newer_prompt {
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new("Latest prompt (hook excerpt)")
                                    .small()
                                    .color(chrome_muted()),
                            );
                            prompt_excerpt(ui, prompt);
                        }
                        ui.add_space(6.0);
                        if !self.demo {
                            self.context_details(ui, session.id);
                        }
                        self.item_actions(ui, session.id);
                    });
            }
        });
        let response = item
            .response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if linked.is_some() {
                "Switch to pane"
            } else if expanded {
                "Collapse briefing"
            } else {
                "Expand briefing and milestones"
            });
        if response.clicked() {
            if linked.is_some() {
                self.actions
                    .push(OverviewAction::Open(session.id.to_owned()));
            }
            let editing = self.editor.as_ref().is_some_and(|e| {
                self.context_refs.get(session.id) == Some(&(e.owner.clone(), e.id.clone()))
            });
            self.expanded = if expanded && (focused || linked.is_none()) && !editing {
                None
            } else {
                Some(session.id.to_owned())
            };
        }
        let item_rect = response.rect;
        let mut corners = egui::CornerRadius::ZERO;
        if place == (Place::Items { last: true }) {
            (corners.sw, corners.se) = (ITEM_CORNER, ITEM_CORNER);
        }
        if response.hovered() || focused {
            ui.painter().set(
                background,
                egui::Shape::rect_filled(item_rect, corners, chrome_hover()),
            );
        }
        if focused {
            ui.painter().rect_stroke(
                item_rect,
                corners,
                active_item_stroke(),
                egui::StrokeKind::Inside,
            );
        }
        if place == Place::List {
            ui.separator();
        }
        response
    }
}

fn tool_name(tool: potty::notify::Tool) -> &'static str {
    match tool {
        potty::notify::Tool::Claude => "Claude",
        potty::notify::Tool::Codex => "Codex",
        _ => "an agent",
    }
}

fn wait_line(record: &potty::agent::Record, wait: &potty::agent::Wait) -> String {
    let mut line = format!("{} waits on {}", tool_name(record.tool), wait.on.label());
    if !wait.note.is_empty() {
        line.push_str(": ");
        line.push_str(&wait.note);
    }
    line
}

/// How many failed jobs of a pipeline are named on the card.
const FAILED_JOBS: usize = 4;

/// One thing observed for a work item.
struct Observed {
    branch: potty::items::Branch,
    state: potty::services::BranchState,
    /// Known only because an agent gave this address.
    link: Option<potty::agent::Link>,
    /// Certainly the item's own, not just something an agent mentioned.
    certain: bool,
}

/// What an item is waiting for according to its merge requests and pipelines, most urgent
/// first, or `None` if they say nothing.
fn waiting_on(observed: &[&potty::services::BranchState]) -> Option<(&'static str, egui::Color32)> {
    use potty::services::Phase;
    let open = || {
        observed
            .iter()
            .flat_map(|state| &state.merge_requests)
            .filter(|mr| mr.open())
    };
    let pipeline = |phase| {
        observed
            .iter()
            .flat_map(|state| state.pipelines())
            .any(|p| p.phase() == phase)
    };
    Some(if pipeline(Phase::Failed) {
        ("CI failed", chrome_error())
    } else if observed
        .iter()
        .flat_map(|state| state.pipelines())
        .any(|p| p.failing())
    {
        ("CI failing", chrome_error())
    } else if pipeline(Phase::Active) {
        ("Waiting on CI", crate::chrome_blue())
    } else if open().any(|mr| mr.conflicts) {
        ("Merge conflicts", chrome_warn())
    } else if open().any(|mr| !mr.threads_resolved) {
        ("Review comments", chrome_warn())
    } else {
        return None;
    })
}

/// The facts about one merge request that decide what happens next, in reading order. Its
/// pipeline is shown before them, with a link of its own.
fn merge_request_detail(mr: &potty::services::MergeRequest) -> String {
    if !mr.open() {
        return mr.state.clone();
    }
    let mut parts = Vec::new();
    if mr.draft {
        parts.push("draft".to_owned());
    }
    if mr.pipeline.is_none() {
        parts.push("no pipeline".to_owned());
    }
    if !mr.threads_resolved {
        parts.push("open threads".into());
    }
    if mr.conflicts {
        parts.push("conflicts".into());
    }
    parts.join(" | ")
}

/// One line per merge request of a branch that is open or merged; without an open one, the
/// branch's own pipeline. Failed jobs follow on a line of their own. A failure to ask is shown
/// in their place. The first line has the control that takes all of it off the item; returns
/// whether the user used it.
fn observed_lines(ui: &mut egui::Ui, seen: &Observed) -> bool {
    use potty::services::{Phase, Pipeline};
    let Observed {
        branch,
        state,
        link: linked,
        ..
    } = seen;
    let small = |text: String, color| egui::RichText::new(text).small().color(color);
    let what = match linked {
        Some(_) => "Remove this from the item; an agent linked it".to_owned(),
        None => format!(
            "Remove branch {} and its merge requests from this item",
            branch.branch
        ),
    };
    let mut remove = Some(what.as_str());
    let mut removed = false;
    let link = |ui: &mut egui::Ui, text: String, url: &str, color| {
        if url.is_empty() {
            ui.label(small(text, color))
        } else {
            ui.add(egui::Hyperlink::from_label_and_url(small(text, color), url))
        }
    };
    let tone = |pipeline: &Pipeline| match pipeline.phase() {
        Phase::Failed => chrome_error(),
        _ if pipeline.failing() => chrome_error(),
        Phase::Passed => WorkState::Finished.color(),
        Phase::Manual => chrome_warn(),
        _ => crate::chrome_blue(),
    };
    let failed_jobs = |ui: &mut egui::Ui, pipeline: &Pipeline| {
        if pipeline.failed.is_empty() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(small("failed:".into(), chrome_muted()));
            for job in pipeline.failed.iter().take(FAILED_JOBS) {
                link(ui, job.name.clone(), &job.url, chrome_error());
            }
            if let Some(more) = pipeline
                .failed
                .len()
                .checked_sub(FAILED_JOBS)
                .filter(|n| *n > 0)
            {
                ui.label(small(format!("and {more} more"), chrome_muted()));
            }
        });
    };
    if let Some(error) = &state.error {
        let name = match linked {
            Some(link) => match link.kind {
                potty::agent::LinkKind::MergeRequest => format!("!{}: ", link.id),
                potty::agent::LinkKind::Pipeline => format!("#{}: ", link.id),
            },
            None => String::new(),
        };
        let place = if branch.branch.is_empty() {
            branch.repo.clone()
        } else {
            format!("{} in {}", branch.branch, branch.repo)
        };
        return removable_line(ui, remove, |ui| {
            ui.add(egui::Label::new(small(format!("{name}{error}"), chrome_error())).truncate())
                .on_hover_text(format!("{place}: {error}"));
        });
    }
    let shown = state
        .merge_requests
        .iter()
        .filter(|mr| mr.open() || mr.state == "merged")
        .take(3);
    for mr in shown {
        removed |= removable_line(ui, remove.take(), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            link(ui, format!("!{}", mr.iid), &mr.url, crate::chrome_blue())
                .on_hover_text(&mr.title);
            let pipeline = mr.pipeline.as_ref().filter(|_| mr.open());
            if let Some(pipeline) = pipeline {
                link(ui, pipeline.label().into(), &pipeline.url, tone(pipeline))
                    .on_hover_text(format!("Pipeline #{}", pipeline.id));
            }
            let detail = merge_request_detail(mr);
            if !detail.is_empty() {
                ui.add(egui::Label::new(small(detail.clone(), chrome_muted())).truncate())
                    .on_hover_text(format!("{}\n{detail}", mr.title));
            }
        });
        if let Some(pipeline) = mr.pipeline.as_ref().filter(|_| mr.open()) {
            failed_jobs(ui, pipeline);
        }
    }
    if let Some(pipeline) = &state.pipeline {
        removed |= removable_line(ui, remove.take(), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let name = format!("#{}", pipeline.id);
            link(ui, name, &pipeline.url, crate::chrome_blue());
            link(ui, pipeline.label().into(), &pipeline.url, tone(pipeline));
            let on = match branch.branch.strip_prefix("refs/merge-requests/") {
                Some(rest) => format!("on !{}", rest.split('/').next().unwrap_or_default()),
                None => format!("on {}", branch.branch),
            };
            ui.add(egui::Label::new(small(on, chrome_muted())).truncate())
                .on_hover_text(format!("{} in {}", branch.branch, branch.repo));
        });
        failed_jobs(ui, pipeline);
    }
    removed
}

/// A line of an item's card. If `remove` names one, a control at its right end takes what the
/// line shows off the item. Returns whether that was clicked.
fn removable_line(
    ui: &mut egui::Ui,
    remove: Option<&str>,
    line: impl FnOnce(&mut egui::Ui),
) -> bool {
    let Some(remove) = remove else {
        ui.horizontal(line);
        return false;
    };
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(size, layout, |ui| {
        let clicked = remove_button(ui, remove).clicked();
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), line);
        clicked
    })
    .inner
}

/// Between a ticket and its status.
const CHIP_GAP: f32 = 4.0;

/// How wide a small text is drawn.
fn small_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::TextStyle::Small.resolve(ui.style());
    ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, egui::Color32::PLACEHOLDER)
            .size()
            .x
    })
}

/// A ticket or branch in a wrapping row, `width` wide, with a remove control that stays beside
/// it when the row wraps. Returns whether that was clicked.
fn chip(ui: &mut egui::Ui, width: f32, remove: &str, name: impl FnOnce(&mut egui::Ui)) -> bool {
    // A little to spare, so that rounding cannot truncate the name.
    let width = (width + REMOVE_WIDTH + 2.0).min(ui.max_rect().width());
    let size = egui::vec2(width, ui.spacing().interact_size.y);
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(size, layout, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let clicked = remove_button(ui, remove).clicked();
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = CHIP_GAP;
            name(ui);
        });
        clicked
    })
    .inner
}

/// The dock (down) or restore (up) control for `what`. `height` is that of the row it is in.
fn dock_icon_button(ui: &mut egui::Ui, dock: bool, what: &str, height: f32) -> egui::Response {
    let (_, response) = ui.allocate_exact_size(egui::vec2(24.0, height), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            format!("{} {what}", if dock { "Dock" } else { "Restore" }),
        )
    });
    if ui.is_rect_visible(response.rect) {
        let visuals = ui.style().interact(&response);
        if response.hovered() || response.has_focus() || response.is_pointer_button_down_on() {
            ui.painter().rect_filled(response.rect, 4, visuals.bg_fill);
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                response.rect,
                4,
                visuals.bg_stroke,
                egui::StrokeKind::Inside,
            );
        }
        let center = response.rect.center();
        let stroke = egui::Stroke::new(1.5, visuals.fg_stroke.color);
        let direction = if dock { 1.0 } else { -1.0 };
        ui.painter().add(egui::Shape::line(
            vec![
                center + egui::vec2(-5.0, -2.5 * direction),
                center + egui::vec2(0.0, 2.5 * direction),
                center + egui::vec2(5.0, -2.5 * direction),
            ],
            stroke,
        ));
    }
    response
}

/// Corner radius of a work item's box.
const ITEM_CORNER: u8 = 6;
/// Width of the control that says whether an item is folded.
const FOLD_ARROW: f32 = 12.0;

/// Around an unfolded work item, and between it and its sessions.
fn item_box_stroke() -> egui::Stroke {
    egui::Stroke::new(1.0, chrome_hover().lerp_to_gamma(chrome_muted(), 0.4))
}

/// Above and below an item's to-do list, on top of the usual spacing.
const TODO_PADDING: f32 = 5.0;

const REMOVE_WIDTH: f32 = 18.0;

/// A small cross, as tall as a line of text.
fn remove_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let height = ui.spacing().interact_size.y;
    let size = egui::vec2(REMOVE_WIDTH, height);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    let active = response.hovered() || response.has_focus();
    if active {
        ui.painter().rect_filled(rect, 4, chrome_hover());
    }
    let color = if active {
        chrome_text()
    } else {
        chrome_muted()
    };
    let cross = egui::Rect::from_center_size(rect.center(), egui::vec2(7.0, 7.0));
    let stroke = egui::Stroke::new(1.2, color);
    ui.painter()
        .line_segment([cross.left_top(), cross.right_bottom()], stroke);
    ui.painter()
        .line_segment([cross.right_top(), cross.left_bottom()], stroke);
    response.on_hover_text(label)
}

fn fold_arrow(ui: &mut egui::Ui, open: bool) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(FOLD_ARROW, ui.text_style_height(&egui::TextStyle::Body)),
        egui::Sense::hover(),
    );
    let points = if open {
        [(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]
    } else {
        [(-2.0, -4.0), (2.0, 0.0), (-2.0, 4.0)]
    };
    ui.painter().add(egui::Shape::line(
        points.map(|(x, y)| rect.center() + egui::vec2(x, y)).into(),
        egui::Stroke::new(1.5, chrome_muted()),
    ));
}

/// The five stages as a bar: steps passed, the current one, steps still ahead.
fn stage_rail(ui: &mut egui::Ui, stage: potty::items::Stage, width: f32) -> egui::Response {
    let (rail, response) = ui.allocate_exact_size(egui::vec2(width, 4.0), egui::Sense::hover());
    let gap = if width < 100.0 { 2.0 } else { 3.0 };
    let step = (rail.width() - gap * 4.0) / 5.0;
    for (index, at) in potty::items::Stage::ALL.into_iter().enumerate() {
        let left = rail.left() + index as f32 * (step + gap);
        let segment = egui::Rect::from_min_size(
            egui::pos2(left, rail.top()),
            egui::vec2(step, rail.height()),
        );
        let color = match at.cmp(&stage) {
            std::cmp::Ordering::Less => WorkState::Finished.color(),
            std::cmp::Ordering::Equal => chrome_accent(),
            std::cmp::Ordering::Greater => chrome_hover().lerp_to_gamma(chrome_muted(), 0.2),
        };
        ui.painter().rect_filled(segment, 2, color);
    }
    response
}

/// A session's row in the Items view: a state dot and title, then what comes next. `full`
/// adds where it runs and what it reported, unless `expanded` details below do that.
fn compact_lines(
    ui: &mut egui::Ui,
    session: &SampleSession,
    prompt_only: bool,
    full: bool,
    expanded: bool,
    background_tasks: Option<(&potty::agent::Background, u64)>,
    subagents: (usize, usize),
) {
    const DOT: f32 = 8.0;
    let small = |text: &str, color| egui::RichText::new(text).small().color(color);
    let color = session.state.color();
    // Text on the left, cut short where needed to leave room for a short one on the right.
    let pair = |ui: &mut egui::Ui, left: egui::RichText, hover: &str, right: egui::RichText| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(right);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(left).truncate())
                    .on_hover_text(hover);
            });
        });
    };
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(9, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 3.0);
            ui.spacing_mut().interact_size.y = ui.text_style_height(&egui::TextStyle::Body);
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(
                    egui::vec2(DOT, ui.spacing().interact_size.y),
                    egui::Sense::hover(),
                );
                // Hollow while nothing is going on, so that color is not all that tells.
                if matches!(
                    session.state,
                    WorkState::Working | WorkState::NeedsYou | WorkState::ResponseReady
                ) {
                    ui.painter().circle_filled(dot.center(), DOT / 2.0, color);
                } else {
                    ui.painter().circle_stroke(
                        dot.center(),
                        DOT / 2.0 - 0.75,
                        egui::Stroke::new(1.5, color),
                    );
                }
                let status = match session.availability {
                    Some(_) => format!("Last: {}", session.state.label().to_lowercase()),
                    None => session.state.label().to_owned(),
                };
                let title = egui::RichText::new(session.title).color(chrome_text());
                pair(ui, title, session.title, small(&status, color));
            });
            let indent = (DOT + ui.spacing().item_spacing.x) as i8;
            egui::Frame::NONE
                .inner_margin(egui::Margin {
                    left: indent,
                    ..Default::default()
                })
                .show(ui, |ui| {
                    if full {
                        let place =
                            format!("{} | {} | {}", session.tool, session.host, session.cwd);
                        ui.add(egui::Label::new(small(&place, chrome_muted())).truncate())
                            .on_hover_text(&place);
                        if let Some(availability) = session.availability {
                            ui.label(small(availability, chrome_error()));
                        }
                        if prompt_only {
                            prompt_excerpt(ui, session.summary);
                        } else if !expanded {
                            ui.add(egui::Label::new(session.summary).truncate())
                                .on_hover_text(session.summary);
                        }
                    }
                    let (label, tone) = if session.state == WorkState::NeedsYou {
                        ("Needs you", chrome_warn())
                    } else {
                        ("Next", chrome_muted())
                    };
                    let next = format!("{label}: {}", session.next);
                    ui.horizontal(|ui| {
                        let age = small(session.age, chrome_muted());
                        pair(ui, small(&next, tone), &next, age);
                    });
                    if let Some((background, at)) = background_tasks {
                        background_line(ui, background, at);
                    }
                    if full {
                        subagents_line(ui, subagents);
                    }
                });
        });
}

/// Background tasks a session reported when its turn ended.
fn background_line(ui: &mut egui::Ui, background: &potty::agent::Background, at: u64) {
    let label = format!(
        "Background: {} {}{}",
        background.tasks,
        if background.tasks == 1 {
            "task"
        } else {
            "tasks"
        },
        if background.monitors > 0 {
            format!(
                " ({} {})",
                background.monitors,
                if background.monitors == 1 {
                    "monitor"
                } else {
                    "monitors"
                }
            )
        } else {
            String::new()
        },
    );
    ui.label(egui::RichText::new(label).small().color(crate::chrome_accent()))
                            .on_hover_text(format!(
                                "Last reported at turn end, {}m ago. Refreshed on the next turn end; not a live process check.",
                                potty::agent::now().saturating_sub(at) / 60_000_000_000,
                            ));
}

/// How many sub-agents a session has, if any.
fn subagents_line(ui: &mut egui::Ui, subagents: (usize, usize)) {
    if subagents.0 == 0 {
        return;
    }
    let label = format!(
        "Sub-agents: {}{}",
        subagents.0,
        if subagents.1 > 0 {
            format!(" ({} working)", subagents.1)
        } else {
            String::new()
        },
    );
    ui.label(egui::RichText::new(label).small().color(chrome_muted()))
        .on_hover_text("Sessions this one started that have not ended. Listed below it.");
}

fn active_item_stroke() -> egui::Stroke {
    egui::Stroke::new(1.0, chrome_hover().lerp_to_gamma(chrome_muted(), 0.10))
}

fn prompt_excerpt(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        egui::TextStyle::Body.resolve(ui.style()),
        chrome_text(),
        ui.available_width(),
    );
    job.wrap.max_rows = 4;
    job.wrap.break_anywhere = true;
    ui.add(egui::Label::new(job).wrap())
}

fn live_matches(state: potty::agent::State, filter: Filter) -> bool {
    match filter {
        Filter::All => true,
        Filter::NeedsYou => state == potty::agent::State::NeedsYou,
        Filter::Finished => state == potty::agent::State::ResponseReady,
    }
}

/// In a wrapped row, move on so that a button with this label ends at the right edge. Without
/// the room for it, do nothing: the button then wraps to the next line instead of overlapping.
fn align_right(ui: &mut egui::Ui, label: &str) {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = ui
        .painter()
        .layout_no_wrap(label.into(), font, egui::Color32::PLACEHOLDER);
    let width = text.size().x + 2.0 * ui.spacing().button_padding.x;
    let gap = ui.available_size_before_wrap().x - width - 2.0;
    if gap > 0.0 {
        ui.add_space(gap);
    }
}

/// A menu button as tall as `Ui::small_button`. The stock one is taller, and a row that grows
/// partway leaves the buttons already placed in it sitting higher than the rest.
fn small_menu_button(
    ui: &mut egui::Ui,
    label: &str,
    contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    egui::containers::menu::MenuButton::from_button(egui::Button::new(label).small())
        .ui(ui, contents)
        .0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(deprecated)]
    fn dock_actions_layout_focus_and_confirmation() {
        use potty::contexts::{Annotation, Context, Message, Snapshot};
        fn frame(
            ctx: &egui::Context,
            overview: &mut Overview,
            width: f32,
            events: Vec<egui::Event>,
        ) -> egui::FullOutput {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            )
        }
        fn rect(output: &egui::FullOutput, label: &str) -> Option<egui::Rect> {
            output.shapes.iter().rev().find_map(|s| match &s.shape {
                egui::Shape::Path(p)
                    if matches!(label, "Dock session" | "Restore session")
                        && p.points.len() == 3
                        && p.points[2] - p.points[0] == egui::vec2(10.0, 0.0)
                        && p.points[1] - p.points[0]
                            == egui::vec2(
                                5.0,
                                if label == "Dock session" { 5.0 } else { -5.0 },
                            ) =>
                {
                    let center = egui::Rect::from_points(&p.points).center();
                    Some(egui::Rect::from_center_size(center, egui::vec2(24.0, 24.0)))
                }
                egui::Shape::Text(t)
                    if t.galley.job.text == label
                        && s.clip_rect.intersects(t.visual_bounding_rect()) =>
                {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            })
        }
        fn click(ctx: &egui::Context, overview: &mut Overview, width: f32, label: &str) {
            let output = frame(ctx, overview, width, vec![]);
            let pos = rect(&output, label)
                .unwrap_or_else(|| panic!("Missing {label}"))
                .center();
            click_at(ctx, overview, width, pos);
        }
        fn click_at(ctx: &egui::Context, overview: &mut Overview, width: f32, pos: egui::Pos2) {
            frame(ctx, overview, width, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    ctx,
                    overview,
                    width,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }],
                );
            }
        }
        for (width, font) in [
            (320.0, 13.0),
            (420.0, 13.0),
            (900.0, 13.0),
            (1280.0, 13.0),
            (320.0, 18.0),
        ] {
            let ctx = egui::Context::default();
            crate::apply_chrome_style(&ctx, font);
            let mut overview = Overview::live();
            overview.open = true;
            let record = live_session("docked", 1);
            let key = record.key();
            overview.store.merge(record.clone());
            overview.locations.insert(key.clone(), 1);
            overview.expanded = Some(key.clone());
            let mut snapshot = Snapshot::default();
            let owner = snapshot.owner.clone();
            snapshot.contexts.insert(
                "work".into(),
                Context {
                    id: "work".into(),
                    annotation: Annotation::default(),
                    docked: false,
                    edited: 0,
                    updated: record.revision(),
                    sessions: vec![record],
                },
            );
            overview
                .context_refs
                .insert(key.clone(), (owner.clone(), "work".into()));
            overview.writable_owners.insert(owner.clone());
            overview.receive_snapshot(snapshot.clone());
            for _ in 0..3 {
                frame(&ctx, &mut overview, width, vec![]);
            }
            let output = frame(&ctx, &mut overview, width, vec![]);
            let dismiss = rect(&output, "Dismiss").unwrap();
            for label in ["Keep", "Edit notes", "Dock session"] {
                let action = rect(&output, label).unwrap();
                assert!(
                    (action.center().y - dismiss.center().y).abs() < 4.0,
                    "{label} not beside Dismiss at {width}/{font}"
                );
                assert!(action.right() < dismiss.left(), "Dismiss must be rightmost");
            }
            assert!(dismiss.right() <= overview.panel_rect.unwrap().right());
            click(&ctx, &mut overview, width, "Dock session");
            assert!(matches!(
                overview.actions.as_slice(),
                [OverviewAction::EditContext(Message::Dock {
                    docked: true,
                    expected: 0,
                    ..
                })]
            ));
            assert!(!overview.is_docked(&key), "wait for host confirmation");
            overview.actions.clear();
            snapshot.contexts.get_mut("work").unwrap().docked = true;
            snapshot.contexts.get_mut("work").unwrap().edited = 1;
            overview.receive_snapshot(snapshot.clone());
            assert!(overview.pending_docks.is_empty());
            assert!(overview.sorted_records().is_empty());
            overview.sync_focus(1);
            let output = frame(&ctx, &mut overview, width, vec![]);
            let heading = rect(&output, "Dock").unwrap();
            let title = rect(&output, "Task docked").unwrap();
            assert!(heading.top() > 700.0, "dock must stay at the bottom");
            assert!(title.top() > heading.bottom());
            let outline = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.stroke == active_item_stroke() => Some(r.rect),
                    _ => None,
                })
                .expect("active dock outline");
            let status = rect(&output, "Working").unwrap();
            let bounds = overview.panel_rect.unwrap();
            // Side-panel hit bounds include an extra 5px resize margin on either side.
            let margin = if overview.covers_terminal { 12.0 } else { 17.0 };
            assert!((outline.left() - bounds.left() - margin).abs() < 2.0);
            assert!(
                (bounds.right() - outline.right() - margin).abs() < 2.0,
                "dock highlight must span the panel content at {width}/{font}"
            );
            assert!(
                (outline.right() - status.right() - 8.0).abs() < 3.0,
                "status must have an 8px right inset at {width}/{font}"
            );
            assert!(output.shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::Rect(r) if r.fill == chrome_hover() && r.rect == outline)));
            assert!(rect(&output, "Edit notes").is_none());
            assert!(!overview.reveal_focus, "focus scrolling must settle");
            let empty_space = egui::pos2((title.right() + status.left()) * 0.5, outline.center().y);
            click_at(&ctx, &mut overview, width, empty_space);
            assert!(
                matches!(overview.actions.as_slice(), [OverviewAction::Open(k)] if k == &key),
                "the empty part of the dock row must focus the pane too"
            );
            assert!(overview.is_docked(&key));
            overview.actions.clear();
            click(&ctx, &mut overview, width, "Task docked");
            assert!(matches!(overview.actions.as_slice(), [OverviewAction::Open(k)] if k == &key));
            assert!(overview.is_docked(&key), "navigation must not undock");
            overview.actions.clear();
            overview.filter = Filter::NeedsYou;
            let output = frame(&ctx, &mut overview, width, vec![]);
            assert!(
                rect(&output, "Task docked").is_some(),
                "dock stays visible across filters"
            );
            click(&ctx, &mut overview, width, "Restore session");
            assert!(matches!(
                overview.actions.as_slice(),
                [OverviewAction::EditContext(Message::Dock {
                    docked: false,
                    expected: 1,
                    ..
                })]
            ));
            snapshot.contexts.get_mut("work").unwrap().docked = false;
            snapshot.contexts.get_mut("work").unwrap().edited = 2;
            overview.receive_snapshot(snapshot.clone());
            let output = frame(&ctx, &mut overview, width, vec![]);
            assert!(rect(&output, "Dock").is_none());
            assert!(rect(&output, "Edit notes").is_some());
            assert_eq!(overview.expanded.as_deref(), Some(key.as_str()));
            assert!(overview.reveal_item.is_none());
            overview.actions.clear();
            click(&ctx, &mut overview, width, "Dock session");
            overview.context_failed("Disk full".into());
            assert!(overview.pending_docks.is_empty());
            assert!(!overview.is_docked(&key));

            // Old daemons still get a temporary dock, without sending an unsupported request.
            snapshot.supports_docking = false;
            overview.receive_snapshot(snapshot);
            overview.expanded = Some(key.clone());
            overview.actions.clear();
            click(&ctx, &mut overview, width, "Dock session");
            assert!(overview.is_docked(&key));
            assert!(overview.actions.is_empty());
            click(&ctx, &mut overview, width, "Restore session");
            assert!(!overview.is_docked(&key));
            assert!(overview.actions.is_empty());

            overview.expanded = None;
            overview.context_error = None;
            for pane in 2..=21 {
                let record = live_session(&format!("overflow-{pane:02}"), pane);
                overview.temporary_dock.insert(record.key());
                overview.locations.insert(record.key(), pane);
                overview.store.merge(record);
            }
            overview.sync_focus(21);
            for _ in 0..30 {
                frame(&ctx, &mut overview, width, vec![]);
            }
            let output = frame(&ctx, &mut overview, width, vec![]);
            assert!(
                rect(&output, "Task overflow-21").is_some(),
                "focused dock entry must scroll into view"
            );
            assert!(
                rect(&output, "Task overflow-02").is_none(),
                "dock must scroll independently"
            );
            assert!(
                rect(&output, "Task docked").is_some(),
                "main list must remain visible"
            );
            assert!(
                rect(&output, "Dock").unwrap().top() > 550.0,
                "large dock must leave space for main list"
            );
            let bounds = overview.panel_rect.unwrap();
            for shape in &output.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    let rect = t.visual_bounding_rect();
                    if shape.clip_rect.intersects(rect) && bounds.intersects(rect) {
                        assert!(
                            rect.right() <= bounds.right() + 2.0,
                            "dock text overflow at {width}/{font}: {}",
                            t.galley.job.text
                        );
                    }
                }
            }
            overview.sync_focus(21);
            assert!(!overview.reveal_focus);
        }
    }

    #[test]
    fn docked_contexts_remain_accessible_without_live_records() {
        use potty::contexts::{Annotation, Context, Snapshot};
        let mut overview = Overview::live();
        let mut snapshot = Snapshot::default();
        let owner = snapshot.owner.clone();
        snapshot.contexts.insert(
            "work".into(),
            Context {
                id: "work".into(),
                annotation: Annotation::default(),
                docked: true,
                edited: 1,
                updated: 1,
                sessions: vec![live_session("archived", 1)],
            },
        );
        overview.receive_snapshot(snapshot);
        assert!(overview.button_visible());
        let entries = overview.dock_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key, format!("context:{owner}:work"));
        assert!(entries[0].state == WorkState::Saved);
        assert!(
            !overview.locations.contains_key(&entries[0].key),
            "stored pane IDs must never become navigation targets"
        );
        overview.set_contexts_enabled(false);
        assert!(overview.dock_entries().is_empty());
    }

    #[test]
    #[allow(deprecated)]
    fn disabling_contexts_hides_history_without_disabling_live_overview() {
        use potty::contexts::{Annotation, Context, Snapshot};
        let mut overview = Overview::live();
        overview.open = true;
        let record = live_session("active", 1);
        let key = record.key();
        overview.store.merge(record.clone());
        overview.locations.insert(key.clone(), 1);
        overview.expanded = Some(key.clone());
        let mut snapshot = Snapshot::default();
        snapshot.contexts.insert(
            "work".into(),
            Context {
                id: "work".into(),
                docked: false,
                annotation: Annotation {
                    kept: true,
                    ..Default::default()
                },
                edited: 1,
                updated: record.revision(),
                sessions: vec![record],
            },
        );
        overview.receive_snapshot(snapshot.clone());
        overview.view = View::Saved;
        overview.editor = Some(Editor {
            owner: snapshot.owner.clone(),
            id: "work".into(),
            expected: 1,
            annotation: Annotation::default(),
            links: String::new(),
            pending: false,
            pending_since: None,
        });
        overview.editor_visible = true;
        overview.search_focused = true;
        overview.actions.push(OverviewAction::RefreshContexts);
        overview.actions.push(OverviewAction::Open(key));
        overview.set_contexts_enabled(false);
        assert!(overview.view == View::Current);
        assert!(!overview.text_input_active());
        assert!(overview.editor.is_none());
        assert!(overview.snapshots.is_empty());
        assert!(matches!(
            overview.actions.as_slice(),
            [OverviewAction::Open(_)]
        ));
        overview.receive_snapshot(snapshot.clone());
        assert!(
            overview.snapshots.is_empty(),
            "late remote snapshots must stay ignored"
        );
        assert!(overview.button_visible());
        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        let frame = |overview: &mut Overview| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            )
        };
        frame(&mut overview);
        let output = frame(&mut overview);
        let has = |label: &str| {
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == label))
        };
        assert!(has("Task active"));
        assert!(has("Dismiss"));
        for label in [
            "Current",
            "Saved",
            "Recent",
            "Keep",
            "Edit notes",
            "Copy ID",
            "Copy path",
        ] {
            assert!(!has(label), "history control {label} remained visible");
        }
        overview.set_contexts_enabled(true);
        overview.receive_snapshot(snapshot);
        let output = frame(&mut overview);
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == "Saved"))
        );
        assert_eq!(overview.store.records.len(), 1);
    }

    #[test]
    #[allow(deprecated)]
    fn saved_context_editor_search_and_actions_fit_narrow_panels() {
        use potty::contexts::{Annotation, Context, Message, Snapshot};
        fn frame(
            ctx: &egui::Context,
            overview: &mut Overview,
            width: f32,
            events: Vec<egui::Event>,
        ) -> egui::FullOutput {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 1000.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            )
        }
        fn click(
            ctx: &egui::Context,
            overview: &mut Overview,
            width: f32,
            label: &str,
        ) -> egui::FullOutput {
            let output = frame(ctx, overview, width, vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing {label}"));
            let mut output = frame(ctx, overview, width, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                output = frame(
                    ctx,
                    overview,
                    width,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }],
                );
            }
            output
        }
        for width in [320.0, 420.0, 900.0, 1280.0] {
            let ctx = egui::Context::default();
            crate::apply_chrome_style(&ctx, 13.0);
            let mut overview = Overview::live();
            overview.open = true;
            overview.view = View::Recent;
            let mut snapshot = Snapshot::default();
            let owner = snapshot.owner.clone();
            let mut record = live_session("saved", 1);
            record.cwd = format!("/projects/{}", "long-path-".repeat(30));
            snapshot.contexts.insert(
                "work".into(),
                Context {
                    id: "work".into(),
                    docked: false,
                    annotation: Annotation::default(),
                    edited: 0,
                    updated: record.revision(),
                    sessions: vec![record],
                },
            );
            let key = format!("context:{owner}:work");
            overview.receive_snapshot(snapshot.clone());
            overview.writable_owners.insert(owner.clone());
            overview.expanded = Some(key.clone());
            for _ in 0..3 {
                frame(&ctx, &mut overview, width, vec![]);
            }
            let output = frame(&ctx, &mut overview, width, vec![]);
            let heading = |label: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.job.text == label => {
                            Some(t.visual_bounding_rect())
                        }
                        _ => None,
                    })
                    .unwrap()
            };
            let caption = heading("Sessions");
            for label in ["Current", "Saved", "Recent"] {
                let tab = heading(label);
                assert!(
                    (tab.center().y - caption.center().y).abs() < 4.0,
                    "{label} not beside caption at {width}"
                );
                assert!(tab.left() >= caption.right());
            }
            assert!(heading("Current").left() - caption.right() >= 16.0);
            assert!(heading("Agent session").bottom() < heading("Copy ID").top());
            assert!(heading("Copy path").bottom() < heading("Keep").top());
            assert!(heading("Copy path").bottom() < heading("Edit notes").top());
            let output = click(&ctx, &mut overview, width, "Copy ID");
            assert!(
                output
                    .platform_output
                    .commands
                    .iter()
                    .any(|c| matches!(c, egui::OutputCommand::CopyText(s) if s == "saved"))
            );
            let output = click(&ctx, &mut overview, width, "Copy path");
            let cwd = &snapshot.contexts["work"].sessions[0].cwd;
            assert!(
                output
                    .platform_output
                    .commands
                    .iter()
                    .any(|c| matches!(c, egui::OutputCommand::CopyText(s) if s == cwd))
            );
            assert_eq!(overview.expanded.as_deref(), Some(key.as_str()));
            assert!(
                overview.actions.is_empty(),
                "copying must not navigate or mutate the context"
            );
            click(&ctx, &mut overview, width, "Keep");
            assert!(overview.actions.iter().any(|a| matches!(a, OverviewAction::EditContext(Message::Edit { annotation, .. }) if annotation.kept)));
            overview.actions.clear();
            snapshot.contexts.get_mut("work").unwrap().annotation.kept = true;
            snapshot.contexts.get_mut("work").unwrap().edited = 1;
            overview.receive_snapshot(snapshot.clone());
            let output = frame(&ctx, &mut overview, width, vec![]);
            assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == "Task saved")), "keeping a context must not remove it from Recent");
            overview.view = View::Saved;
            click(&ctx, &mut overview, width, "Edit notes");
            assert!(overview.text_input_active());
            let editor = overview.editor.as_mut().unwrap();
            editor.annotation.name = "Saved dashboard".into();
            editor.annotation.notes = "Review API first\n".repeat(80);
            editor.links = format!("https://example.com/{}", "long-path-".repeat(30));
            for _ in 0..3 {
                frame(&ctx, &mut overview, width, vec![]);
            }
            let output = frame(&ctx, &mut overview, width, vec![]);
            let bounds = overview.panel_rect.unwrap();
            for s in &output.shapes {
                if let egui::Shape::Text(t) = &s.shape {
                    let rect = t.visual_bounding_rect();
                    if s.clip_rect.intersects(rect) && bounds.intersects(rect) {
                        assert!(
                            rect.right() <= bounds.right() + 2.0,
                            "text overflow at {width}: {}",
                            t.galley.job.text
                        );
                    }
                }
            }
            click(&ctx, &mut overview, width, "Save");
            assert!(overview.editor.as_ref().unwrap().pending);
            let annotation = overview
                .actions
                .iter()
                .find_map(|a| match a {
                    OverviewAction::EditContext(Message::Edit { annotation, .. }) => {
                        Some(annotation.clone())
                    }
                    _ => None,
                })
                .unwrap();
            overview.context_failed("Save rejected".into());
            assert!(!overview.editor.as_ref().unwrap().pending);
            assert_eq!(
                overview.editor.as_ref().unwrap().annotation.notes,
                annotation.notes
            );
            overview.context_error = None;
            click(&ctx, &mut overview, width, "Save");
            let c = snapshot.contexts.get_mut("work").unwrap();
            c.annotation = annotation;
            c.edited = 2;
            overview.receive_snapshot(snapshot.clone());
            assert!(overview.editor.is_none());
            frame(&ctx, &mut overview, width, vec![]);
            assert!(!overview.text_input_active());
            overview.search = "not-present-anywhere".into();
            let output = frame(&ctx, &mut overview, width, vec![]);
            assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == "No matching contexts")));
            overview.search.clear();
            click(&ctx, &mut overview, width, "Forget...");
            assert!(
                !overview
                    .actions
                    .iter()
                    .any(|a| matches!(a, OverviewAction::EditContext(Message::Forget { .. })))
            );
            click(&ctx, &mut overview, width, "Forget");
            assert!(
                overview
                    .actions
                    .iter()
                    .any(|a| matches!(a, OverviewAction::EditContext(Message::Forget { .. })))
            );
            assert!(!overview.actions.iter().any(|a| matches!(
                a,
                OverviewAction::Open(_) | OverviewAction::OpenContext { .. }
            )));
        }
    }

    fn live_session(session: &str, pane: u64) -> potty::agent::Record {
        potty::agent::hook(
            potty::notify::Tool::Claude,
            &serde_json::json!({"hook_event_name":"UserPromptSubmit", "session_id":session,
                "prompt":format!("Task {session}")}),
            "local".into(),
            "host".into(),
            Some(pane),
        )
        .unwrap()
    }

    /// An unanswered offer for a finished pipeline, with its actual tracker state retained.
    fn finished_pipeline_overview(
        docked: bool,
    ) -> (Overview, potty::agent::Record, potty::nudge::Tracker) {
        use potty::{
            agent::{Declared, State, Wait, WaitOn},
            items::{Branch, Item, Member, Session, Snapshot},
            services::{BranchState, Pipeline, Update},
        };
        let mut overview = Overview::live();
        let mut record = live_session("waiting", 1);
        record.state = State::ResponseReady;
        record.remote = "gitlab.example.com/group/app".into();
        record.branch = "feature/review".into();
        record.declared_at = record.prompt_at;
        record.declared = Some(Declared {
            waits: vec![Wait {
                on: WaitOn::Pipeline,
                target: "https://gitlab.example.com/group/app/-/pipelines/7".into(),
                note: String::new(),
            }],
            ..Default::default()
        });
        let branch = Branch::of(&record).unwrap();
        let state = BranchState {
            pipeline: Some(Pipeline {
                id: 7,
                status: "success".into(),
                url: "https://gitlab.example.com/group/app/-/pipelines/7".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut tracker = potty::nudge::Tracker::default();
        let nudge = tracker.check(&record, &[(&branch, &state)], &[]).unwrap();
        let mut snapshot = Snapshot::default();
        snapshot.items.insert(
            "one".into(),
            Item {
                id: "one".into(),
                name: "Pipeline work".into(),
                members: vec![Member {
                    id: Session::of(&record),
                    title: String::new(),
                }],
                branches: vec![branch.clone()],
                docked,
                ..Default::default()
            },
        );
        overview.set_items(Some(snapshot));
        overview.locations.insert(record.key(), 1);
        overview.store.merge(record.clone());
        overview.observed(Update::Branch(branch, state));
        overview.nudges.push(nudge);
        (overview, record, tracker)
    }

    #[test]
    fn unanswered_offers_survive_disconnects_but_not_replacement_or_new_prompts() {
        let (mut overview, record, mut tracker) = finished_pipeline_overview(false);
        overview.locations.clear();
        overview.lapse_nudges();
        assert_eq!(overview.nudges.len(), 1);
        assert!(!overview.session_owns_pane(&record.key()));
        overview.locations.insert(record.key(), 1);
        overview.lapse_nudges();
        assert!(overview.session_owns_pane(&record.key()));
        assert_eq!(
            overview.nudges.len(),
            1,
            "the original offer is available after reconnect"
        );
        let item = &overview.items.as_ref().unwrap().items["one"];
        assert!(
            tracker
                .check(&record, &overview.observed_branches_for(item), &[])
                .is_none(),
            "do not generate a duplicate offer"
        );

        // A successor invalidates the old wait even if neither has a current route.
        overview.locations.clear();
        let replacement = live_session("replacement", 1);
        overview.store.merge(replacement);
        overview.lapse_nudges();
        assert!(overview.nudges.is_empty());

        let (mut overview, mut record, _) = finished_pipeline_overview(false);
        overview.locations.clear();
        record.state = potty::agent::State::Working;
        record.state_at += 1;
        record.prompt_at = record.declared_at + 1;
        overview.store.merge(record);
        overview.lapse_nudges();
        assert!(
            overview.nudges.is_empty(),
            "a real new prompt still clears the offer offline"
        );
    }

    #[test]
    fn docked_pipeline_offers_signal_that_the_user_can_act() {
        let (mut overview, record, _) = finished_pipeline_overview(true);
        let entry = overview.dock_entries().pop().unwrap();
        assert_eq!(entry.item.unwrap().1, "Pipeline passed");
        assert!(overview.is_docked(&record.key()));
        // Restoring the item exposes the same pending action on its card.
        let mut snapshot = overview.items.clone().unwrap();
        snapshot.items.get_mut("one").unwrap().docked = false;
        overview.set_items(Some(snapshot));
        let item = &overview.items.as_ref().unwrap().items["one"];
        assert_eq!(overview.ball(item, &[&record]).0, "Pipeline passed");
        let mut approval = live_session("approval", 2);
        approval.state = potty::agent::State::NeedsYou;
        assert_eq!(overview.ball(item, &[&record, &approval]).0, "Needs you");
        // The label never hides a failure, not even behind another session's success.
        let offer = overview.nudges[0].clone();
        for (outcome, label) in [
            (potty::nudge::Outcome::Canceled, "Pipeline canceled"),
            (potty::nudge::Outcome::Failed, "CI failed"),
        ] {
            overview.nudges.push(potty::nudge::Nudge {
                outcome,
                ..offer.clone()
            });
            let item = &overview.items.as_ref().unwrap().items["one"];
            assert_eq!(overview.ball(item, &[&record]).0, label);
        }
        // Dismissed offers no longer ask the user to act.
        overview.nudges.clear();
        let item = &overview.items.as_ref().unwrap().items["one"];
        assert_eq!(overview.ball(item, &[&record]).0, "Waiting on CI");
    }

    #[test]
    fn offline_detachment_ignores_saved_and_temporary_session_docks() {
        use potty::contexts::{Annotation, Context, Snapshot};
        use potty::items::{Edit, Repository, Session};
        let (mut overview, record, _) = finished_pipeline_overview(false);
        let mut contexts = Snapshot::default();
        let owner = contexts.owner.clone();
        let mut saved = record.clone();
        saved.origin = "history".into();
        contexts.contexts.insert(
            "old-dock".into(),
            Context {
                id: "old-dock".into(),
                annotation: Annotation::default(),
                docked: true,
                edited: 1,
                updated: 1,
                sessions: vec![saved],
            },
        );
        overview.receive_snapshot(contexts.clone());
        overview
            .context_refs
            .insert(record.key(), (owner.clone(), "old-dock".into()));
        assert!(overview.writable_owners.is_empty());
        assert!(!overview.is_docked(&record.key()));
        assert!(overview.docked_alone(&record.key()));

        let dir = std::env::temp_dir().join(format!("potty-detach-test-{}", potty::agent::now()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("items.json");
        std::fs::write(
            &path,
            serde_json::to_vec(overview.items.as_ref().unwrap()).unwrap(),
        )
        .unwrap();
        let mut repo = Repository::open(path.clone()).unwrap();
        repo.apply(&Edit::Detach {
            session: Session::of(&record),
        })
        .unwrap();
        overview.set_items(Some(repo.snapshot.clone()));
        assert!(!overview.is_docked(&record.key()));
        assert!(overview.dock_entries().is_empty());
        assert!(
            overview
                .sorted_records()
                .iter()
                .any(|r| r.key() == record.key())
        );
        assert!(
            overview.actions.is_empty(),
            "No item requires no remote context update"
        );

        overview.temporary_dock.insert(record.key());
        assert!(
            !overview.is_docked(&record.key()),
            "an older temporary mark is ignored too"
        );
        overview.temporary_dock.clear();
        // Another window/restart sees the same override, even with the original host snapshot.
        let mut restarted = Overview::live();
        restarted.set_items(Some(Repository::open(path).unwrap().snapshot));
        restarted.store.merge(record.clone());
        restarted.receive_snapshot(contexts);
        restarted
            .context_refs
            .insert(record.key(), (owner, "old-dock".into()));
        assert!(restarted.dock_entries().is_empty());

        // Explicit docking clears the override but leaves the session unassigned.
        restarted.request_dock(&record.key(), true);
        for action in std::mem::take(&mut restarted.actions) {
            if let OverviewAction::Item(edit) = action {
                repo.apply(&edit).unwrap();
            }
        }
        restarted.set_items(Some(repo.snapshot.clone()));
        assert!(restarted.is_docked(&record.key()));
        assert!(repo.snapshot.detached.contains(&Session::of(&record)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_replacement_conversation_owns_the_pane_even_after_it_ends() {
        use potty::agent::{Lineage, Parent, State};
        let mut overview = Overview::live();
        let mut old = live_session("old", 1);
        old.state = State::ResponseReady;
        old.lineage = Lineage {
            pids: vec![100],
            at: 1,
            settled: true,
        };
        old.parent_at = 1;
        let old_key = old.key();
        overview.locations.insert(old_key.clone(), 1);
        overview.store.merge(old.clone());
        assert!(overview.session_owns_pane(&old_key));
        let declared = potty::agent::Declared {
            waits: vec![potty::agent::Wait {
                on: potty::agent::WaitOn::Pipeline,
                target: String::new(),
                note: String::new(),
            }],
            ..Default::default()
        };
        let waiting = overview.store.records.get_mut(&old_key).unwrap();
        waiting.declared = Some(declared);
        waiting.declared_at = waiting.state_at.max(waiting.prompt_at);
        let offer = potty::nudge::Nudge {
            session: old_key.clone(),
            declared_at: waiting.declared_at,
            pipeline: 7,
            merge_request: None,
            outcome: potty::nudge::Outcome::Passed,
        };
        overview.nudges.push(offer);
        overview.lapse_nudges();
        assert_eq!(overview.nudges.len(), 1, "the offer stands");

        // A genuine child shares the process/pane but does not replace the input owner.
        let mut child = live_session("child", 1);
        child.parent = Some(Parent {
            tool: old.tool,
            session: old.session.clone(),
        });
        child.parent_at = 1;
        overview.locations.insert(child.key(), 1);
        overview.store.merge(child);
        assert!(overview.session_owns_pane(&old_key));

        let mut replacement = live_session("replacement", 1);
        replacement.lineage = Lineage {
            pids: vec![100],
            at: 2,
            settled: true,
        };
        replacement.parent_at = 2;
        let replacement_key = replacement.key();
        overview.locations.insert(replacement_key.clone(), 1);
        for state in [
            State::Unknown,
            State::Working,
            State::NeedsYou,
            State::ResponseReady,
            State::Ended,
        ] {
            replacement.state = state;
            replacement.state_at += 1;
            overview.store.merge(replacement.clone());
            assert!(!overview.session_owns_pane(&old_key), "{state:?}");
            assert!(overview.session_owns_pane(&replacement_key));
            overview.lapse_nudges();
            assert!(
                overview.nudges.is_empty(),
                "no button is left that would do nothing"
            );
        }
        overview.locations.remove(&replacement_key);
        assert!(
            !overview.session_owns_pane(&old_key),
            "an ended successor cannot return input to the old conversation"
        );
        // A late briefing has no power to reclaim terminal input.
        let record = overview.store.records.get_mut(&old_key).unwrap();
        record.briefing_at = replacement.state_at + 100;
        assert!(!overview.session_owns_pane(&old_key));

        // Scope original pane IDs to their transport; resolve live IDs across transports.
        overview.store.records.remove(&replacement_key);
        replacement.origin = "another-transport".into();
        replacement.state = State::Working;
        let replacement_key = replacement.key();
        overview.store.merge(replacement);
        overview.locations.insert(replacement_key.clone(), 2);
        assert!(overview.session_owns_pane(&old_key));
        overview.locations.insert(replacement_key, 1);
        assert!(!overview.session_owns_pane(&old_key));
    }

    #[test]
    #[allow(deprecated)]
    fn lifecycle_only_rows_are_suppressed_but_their_records_are_retained() {
        use potty::agent::{Parent, State};
        use potty::items::{Item, Member, Session, Snapshot};
        let mut overview = Overview::live();
        let root = live_session("root", 1);
        let mut ghost = live_session("ghost", 1);
        ghost.tool = potty::notify::Tool::Codex;
        ghost.prompt.clear();
        ghost.parent = Some(Parent {
            tool: root.tool,
            session: root.session.clone(),
        });
        ghost.parent_at = 1;
        let ghost_key = ghost.key();
        overview.locations.insert(ghost_key.clone(), 1);
        overview.store.merge(ghost.clone());
        assert!(!overview.button_visible());
        overview.open = true;
        assert!(overview.represented_panes().is_empty());
        let item = Item {
            id: "one".into(),
            members: vec![Member {
                id: Session::of(&root),
                title: "Review changes".into(),
            }],
            ..Default::default()
        };
        let mut snapshot = Snapshot::default();
        snapshot.items.insert(item.id.clone(), item);
        overview.set_items(Some(snapshot));
        overview.locations.insert(root.key(), 1);
        overview.store.merge(root);
        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        let texts = |overview: &mut Overview| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            )
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
        };
        for state in [
            State::Unknown,
            State::Working,
            State::ResponseReady,
            State::Ended,
        ] {
            ghost.state = state;
            ghost.state_at += 1;
            overview.store.merge(ghost.clone());
            assert_eq!(overview.sorted_records().len(), 1);
            texts(&mut overview);
            let shown = texts(&mut overview);
            assert!(
                !shown
                    .iter()
                    .any(|t| t.contains("Codex") || t.starts_with("Sub-agents:")),
                "{shown:?}"
            );
            assert_eq!(overview.store.records.len(), 2);
        }
        // Actual work appears as soon as its excerpt arrives.
        ghost.state = State::Working;
        ghost.state_at += 1;
        ghost.prompt = "Check pipeline".into();
        ghost.prompt_at = ghost.state_at;
        overview.store.merge(ghost.clone());
        assert_eq!(overview.sorted_records().len(), 2);
        let shown = texts(&mut overview);
        assert!(shown.iter().any(|t| t == "Check pipeline"));
        // The session that started it says so when it shows more than two lines.
        overview.expanded = overview
            .store
            .records
            .keys()
            .find(|k| k.contains("root"))
            .cloned();
        texts(&mut overview);
        let shown = texts(&mut overview);
        assert!(shown.iter().any(|t| t.starts_with("Sub-agents: 1")));
        // An approval is useful information even if no prompt excerpt was supplied.
        ghost.prompt.clear();
        ghost.state = State::NeedsYou;
        ghost.state_at += 1;
        ghost.prompt_at = ghost.state_at;
        overview.store.merge(ghost);
        assert_eq!(overview.sorted_records().len(), 2);
    }

    #[test]
    fn tab_compaction_uses_only_live_resolved_panes_and_ignores_filters() {
        let mut overview = Overview::live();
        overview.open = true;
        let record = live_session("remote-agent", 90);
        let key = record.key();
        overview.store.records.insert(key.clone(), record);
        // The transport's pane number is not the local navigation target.
        overview.locations.insert(key.clone(), 4);
        overview.locations.insert("context:host:saved".into(), 7);
        assert_eq!(overview.represented_panes(), [4].into());
        overview.search = "does not match".into();
        overview.view = View::Saved;
        overview.temporary_dock.insert(key.clone());
        assert_eq!(overview.represented_panes(), [4].into());
        overview.open = false;
        assert!(overview.represented_panes().is_empty());
        overview.open = true;
        overview.store.records.get_mut(&key).unwrap().state = potty::agent::State::Ended;
        overview.show_ended = true;
        assert!(overview.represented_panes().is_empty());
        let r = overview.store.records.get_mut(&key).unwrap();
        r.state = potty::agent::State::Working;
        r.dismissed = r.revision();
        assert!(overview.represented_panes().is_empty());
        overview.store.records.get_mut(&key).unwrap().dismissed = 0;
        overview.locations.clear();
        assert!(overview.represented_panes().is_empty());
    }

    #[test]
    fn sessions_group_by_resolved_pane_without_merging_identities() {
        let mut overview = Overview::live();
        for (session, pane) in [("a", 1), ("b", 2), ("c", 1)] {
            let mut record = live_session(session, pane);
            if session == "c" {
                record.tool = potty::notify::Tool::Codex;
                record.origin = "remote".into();
                record.pane = Some(90);
            }
            overview.locations.insert(record.key(), pane);
            overview.store.merge(record);
        }
        let order = || {
            overview
                .sorted_records()
                .into_iter()
                .map(|r| r.session)
                .collect::<Vec<_>>()
        };
        assert_eq!(order(), ["a", "c", "b"]);
        assert_eq!(overview.store.records.len(), 3);
        overview.locations.clear();
        let records = overview.sorted_records();
        assert_eq!(
            records
                .iter()
                .map(|r| r.session.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
    }

    #[test]
    #[allow(deprecated)]
    fn sub_agents_are_listed_and_indented_under_the_session_that_started_them() {
        use potty::agent::{Parent, State};
        let mut overview = Overview::live();
        overview.open = true;
        // Named so that plain key order would list the child first and the grandchild last.
        for (session, parent) in [
            ("m-root", None),
            ("a-child", Some("m-root")),
            ("z-grandchild", Some("a-child")),
            ("b-other", None),
        ] {
            let mut record = live_session(session, if session == "b-other" { 2 } else { 1 });
            record.branch = "feature/PTT-128".into();
            record.cwd = "/work/app".into();
            if let Some(parent) = parent {
                record.parent = Some(Parent {
                    tool: potty::notify::Tool::Claude,
                    session: parent.into(),
                });
                record.parent_at = 1;
            }
            overview
                .locations
                .insert(record.key(), record.pane.unwrap());
            overview.store.merge(record);
        }
        let order = |overview: &Overview| {
            overview
                .sorted_records()
                .into_iter()
                .map(|r| r.session)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            order(&overview),
            ["m-root", "a-child", "z-grandchild", "b-other"]
        );

        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        let frame = |overview: &mut Overview| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            )
        };
        let left = |output: &egui::FullOutput, text: &str| {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == text => {
                        Some(t.visual_bounding_rect().left())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing {text}"))
        };
        frame(&mut overview);
        let output = frame(&mut overview);
        let root = left(&output, "Task m-root");
        assert_eq!(left(&output, "Task b-other"), root);
        assert_eq!(left(&output, "Task a-child"), root + SUBAGENT_INDENT);
        assert_eq!(
            left(&output, "Task z-grandchild"),
            root + 2.0 * SUBAGENT_INDENT
        );
        // The branch leads the location, where truncation spares it; children say what they are.
        left(&output, "Claude | host | feature/PTT-128 | /work/app");
        left(
            &output,
            "Sub-agent | Claude | host | feature/PTT-128 | /work/app",
        );
        left(&output, "Sub-agents: 1 (1 working)");

        // Ended sub-agents leave the count and, by default, the list.
        let grandchild = live_session("z-grandchild", 1).key();
        overview.store.records.get_mut(&grandchild).unwrap().state = State::Ended;
        assert_eq!(order(&overview), ["m-root", "a-child", "b-other"]);
        // A sub-agent whose parent is filtered out still shows, at the top level.
        let child = live_session("a-child", 1).key();
        overview.store.records.get_mut(&child).unwrap().state = State::NeedsYou;
        overview.filter = Filter::NeedsYou;
        assert_eq!(order(&overview), ["a-child"]);
        frame(&mut overview);
        let output = frame(&mut overview);
        assert_eq!(left(&output, "Task a-child"), root);
        overview.filter = Filter::All;
        // So does one whose parent was docked.
        overview
            .temporary_dock
            .insert(live_session("m-root", 1).key());
        assert_eq!(order(&overview), ["a-child", "b-other"]);
    }

    #[test]
    #[allow(deprecated)]
    fn a_work_item_is_docked_as_a_whole_and_its_sessions_never_alone() {
        use potty::agent::State;
        use potty::contexts::{Annotation, Context};
        use potty::items::{Edit, Item, Member, Session, Snapshot};
        let mut overview = Overview::live();
        overview.open = true;
        // a and b work on the item; u belongs to none.
        for (session, pane, state) in [
            ("a", 1, State::ResponseReady),
            ("b", 2, State::NeedsYou),
            ("u", 3, State::Working),
        ] {
            let mut record = live_session(session, pane);
            record.state = state;
            overview.locations.insert(record.key(), pane);
            overview.store.merge(record);
        }
        let [a, b, u] = ["a", "b", "u"]
            .map(|s| {
                overview
                    .store
                    .records
                    .keys()
                    .find(|k| k.contains(&format!("\"{s}\"")))
            })
            .map(|key| key.unwrap().clone());
        let mut snapshot = Snapshot::default();
        snapshot.items.insert(
            "one".into(),
            Item {
                id: "one".into(),
                name: "New dashboard".into(),
                members: ["a", "b"]
                    .map(|s| Member {
                        id: Session::of(&live_session(s, 1)),
                        title: String::new(),
                    })
                    .into(),
                created: 1,
                updated: 1,
                ..Item::default()
            },
        );
        overview.set_items(Some(snapshot.clone()));

        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        let run = |overview: &mut Overview, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            )
        };
        let shown = |overview: &mut Overview| {
            run(overview, vec![]);
            run(overview, vec![])
        };
        let text = |output: &egui::FullOutput, text: &str| {
            output.shapes.iter().rev().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == text => Some(t.visual_bounding_rect()),
                _ => None,
            })
        };
        // The centers of the dock (down) or restore (up) controls on screen.
        let controls = |output: &egui::FullOutput, down: bool| -> Vec<egui::Pos2> {
            let dip = if down { 5.0 } else { -5.0 };
            let shapes = output.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Path(p)
                    if p.points.len() == 3
                        && p.points[2] - p.points[0] == egui::vec2(10.0, 0.0)
                        && p.points[1] - p.points[0] == egui::vec2(5.0, dip) =>
                {
                    Some(egui::Rect::from_points(&p.points).center())
                }
                _ => None,
            });
            shapes.collect()
        };
        let click = |overview: &mut Overview, pos: egui::Pos2| {
            run(overview, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                run(
                    overview,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }],
                );
            }
        };

        // Only the card offers the dock for a member; a session in no item keeps its own.
        overview.expanded = Some(a.clone());
        let output = shown(&mut overview);
        let card = controls(&output, true);
        assert_eq!(card.len(), 1);
        assert!((card[0].y - text(&output, "Rename").unwrap().center().y).abs() < 2.0);
        overview.expanded = Some(u.clone());
        assert_eq!(controls(&shown(&mut overview), true).len(), 2);

        overview.actions.clear();
        click(&mut overview, card[0]);
        assert!(matches!(
            overview.actions.pop(),
            Some(OverviewAction::Item(Edit::Dock { id, docked: true })) if id == "one"
        ));
        assert!(!overview.is_docked(&a), "the store decides");
        snapshot.items.get_mut("one").unwrap().docked = true;
        overview.set_items(Some(snapshot.clone()));
        overview.expanded = None;

        // One entry stands for the item, and none of its sessions are left in any list.
        for view in [View::Items, View::Current] {
            overview.view = view;
            let output = shown(&mut overview);
            let entry = text(&output, "New dashboard").unwrap();
            assert!(entry.top() > text(&output, "Dock").unwrap().top());
            assert!(text(&output, "Needs you").is_some(), "who has to act next");
            assert!(text(&output, "Task a").is_none() && text(&output, "Task b").is_none());
            assert!(text(&output, "Task u").is_some() && text(&output, "All 1").is_some());
        }
        // Clicking it switches to the session that needs the user, else one that answered.
        for (state, expected) in [(State::NeedsYou, &b), (State::Working, &a)] {
            overview.store.records.get_mut(&b).unwrap().state = state;
            let output = shown(&mut overview);
            overview.actions.clear();
            click(
                &mut overview,
                text(&output, "New dashboard").unwrap().center(),
            );
            assert!(
                matches!(overview.actions.pop(), Some(OverviewAction::Open(key)) if &key == expected)
            );
        }
        let output = shown(&mut overview);
        overview.actions.clear();
        click(&mut overview, controls(&output, false)[0]);
        assert!(overview.actions.iter().any(|action| matches!(
            action,
            OverviewAction::Item(Edit::Dock { id, docked: false }) if id == "one"
        )));
        assert!(overview.view == View::Items);
        snapshot.items.get_mut("one").unwrap().docked = false;
        overview.set_items(Some(snapshot.clone()));
        shown(&mut overview);
        assert!(overview.reveal_work_item.is_none(), "scrolled to and done");

        // An item set to Done is docked the same way. Restored without any session left, it
        // is listed and not lost.
        let item = snapshot.items.get_mut("one").unwrap();
        item.stage = Some(potty::items::Stage::Done);
        overview.set_items(Some(snapshot.clone()));
        overview.store.records.get_mut(&b).unwrap().state = State::ResponseReady;
        assert_eq!(controls(&shown(&mut overview), true).len(), 1);
        let item = snapshot.items.get_mut("one").unwrap();
        let members = std::mem::take(&mut item.members);
        item.docked = true;
        overview.set_items(Some(snapshot.clone()));
        let output = shown(&mut overview);
        assert!(text(&output, "Done").is_some());
        click(&mut overview, controls(&output, false)[0]);
        overview.actions.clear();
        snapshot.items.get_mut("one").unwrap().docked = false;
        overview.set_items(Some(snapshot.clone()));
        assert!(text(&shown(&mut overview), "New dashboard").is_some());
        let item = snapshot.items.get_mut("one").unwrap();
        (item.stage, item.members) = (None, members);
        overview.set_items(Some(snapshot.clone()));

        // A session docked before it joined the item is listed with the item all the same, and
        // its saved context does not stand in for it in the dock.
        let mut contexts = potty::contexts::Snapshot::default();
        let owner = contexts.owner.clone();
        contexts.contexts.insert(
            "work".into(),
            Context {
                id: "work".into(),
                annotation: Annotation::default(),
                docked: true,
                edited: 1,
                updated: 1,
                sessions: vec![overview.store.records[&a].clone()],
            },
        );
        overview.receive_snapshot(contexts);
        overview
            .context_refs
            .insert(a.clone(), (owner.clone(), "work".into()));
        assert!(!overview.is_docked(&a) && overview.docked_alone(&a));
        assert!(overview.dock_entries().is_empty());
        // Taking it out of the item clears the mark on its host too, if the host can be
        // reached: the mark would also dock the next conversation in that pane.
        overview.expanded = Some(a.clone());
        for reachable in [false, true] {
            if reachable {
                overview.writable_owners.insert(owner.clone());
            }
            let output = shown(&mut overview);
            click(&mut overview, text(&output, "Item").unwrap().center());
            let output = shown(&mut overview);
            overview.actions.clear();
            click(&mut overview, text(&output, "No item").unwrap().center());
            let actions = std::mem::take(&mut overview.actions);
            let detached =
                |a: &OverviewAction| matches!(a, OverviewAction::Item(Edit::Detach { .. }));
            let undocked = |a: &OverviewAction| {
                matches!(
                    a,
                    OverviewAction::EditContext(potty::contexts::Message::Dock {
                        docked: false,
                        ..
                    })
                )
            };
            assert!(actions.iter().any(detached));
            assert_eq!(actions.iter().any(undocked), reachable);
            assert!(overview.context_error.is_none());
        }
        // Without work items the mark counts as it always did.
        overview.set_items(None);
        assert!(overview.is_docked(&a));
        assert_eq!(overview.dock_entries().len(), 1);
    }

    #[test]
    #[allow(deprecated)]
    fn buttons_in_the_items_view_line_up_at_every_panel_width() {
        use potty::items::{Item, Member, Session, Snapshot};
        // The narrowest docked panel, the default one, and one covering a small window.
        for (window, font) in [(780.0, 13.0), (900.0, 13.0), (340.0, 13.0), (780.0, 18.0)] {
            let mut overview = Overview::live();
            overview.open = true;
            let record = live_session("a", 1);
            let mut snapshot = Snapshot::default();
            snapshot.items.insert(
                "one".into(),
                Item {
                    id: "one".into(),
                    name: "New dashboard".into(),
                    members: vec![Member {
                        id: Session::of(&record),
                        title: String::new(),
                    }],
                    created: 1,
                    updated: 1,
                    ..Item::default()
                },
            );
            overview.expanded = Some(record.key());
            overview.store.merge(record);
            overview.set_items(Some(snapshot));
            let ctx = egui::Context::default();
            crate::apply_chrome_style(&ctx, font);
            let mut output = None;
            for _ in 0..3 {
                output = Some(ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(window, 900.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        overview.show(ctx);
                    },
                ));
            }
            let output = output.unwrap();
            // Where a text's line box is, whatever letters it has.
            let place = |text: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.job.text == text => {
                            Some(t.galley.rect.translate(t.pos.to_vec2()))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("Missing {text} at {window}/{font}"))
            };
            for labels in [
                &["Rename", "Add to-do", "Stage", "Delete item"][..],
                &["Item", "Dismiss"],
                &["All 1", "Needs you 0", "Ready 0", "New item"],
            ] {
                let places: Vec<_> = labels.iter().map(|l| place(l)).collect();
                for pair in places.windows(2) {
                    // Large text in the narrowest panel may wrap a button, but never covers one.
                    if font > 13.0 {
                        assert!(!pair[0].intersects(pair[1]), "{labels:?}: {places:?}");
                        continue;
                    }
                    assert!(
                        (pair[0].center().y - pair[1].center().y).abs() < 0.6,
                        "{labels:?} at {window}/{font}: {places:?}"
                    );
                    assert!(pair[0].right() < pair[1].left(), "{labels:?}: {places:?}");
                }
            }
            for label in ["New item", "Delete item", "Dismiss"] {
                let right = place(label).right();
                assert!(right <= window, "{label} is cut off at {window}/{font}");
                assert!(
                    font > 13.0 || right > window - 40.0,
                    "{label} is not at the right edge at {window}: {right}"
                );
            }
        }
    }

    #[test]
    #[allow(deprecated)]
    fn work_items_group_their_sessions_and_report_who_has_the_ball() {
        use potty::agent::{Parent, State};
        use potty::items::{Branch, Edit, Item, Member, Session, Snapshot};
        let mut overview = Overview::live();
        overview.open = true;
        // a: in the item; c: a's sub-agent; u: in no item. All in resolvable panes.
        for (session, pane, parent) in [("a", 1, None), ("c", 1, Some("a")), ("u", 2, None)] {
            let mut record = live_session(session, pane);
            if let Some(parent) = parent {
                record.parent = Some(Parent {
                    tool: potty::notify::Tool::Claude,
                    session: parent.into(),
                });
                record.parent_at = 1;
            }
            overview.locations.insert(record.key(), pane);
            overview.store.merge(record);
        }
        let item = |id: &str, name: &str, sessions: &[&str]| Item {
            id: id.into(),
            name: name.into(),
            tickets: vec!["PTT-128".into()],
            branches: vec![Branch {
                repo: "gitlab.example.com/group/app".into(),
                branch: format!("feature/{id}"),
            }],
            members: sessions
                .iter()
                .map(|s| Member {
                    id: Session::of(&live_session(s, 1)),
                    title: String::new(),
                })
                .collect(),
            created: 1,
            updated: 1,
            ..Item::default()
        };
        let mut snapshot = Snapshot::default();
        for item in [
            item("one", "New dashboard", &["a"]),
            item("two", "Idle thing", &[]),
        ] {
            snapshot.items.insert(item.id.clone(), item);
        }
        assert!(overview.view == View::Current);
        overview.set_items(Some(snapshot.clone()));
        assert!(
            overview.view == View::Items,
            "the panel opens on work items"
        );

        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        let run = |overview: &mut Overview, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            )
        };
        let find = |output: &egui::FullOutput, text: &str| {
            output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == text => Some(t.visual_bounding_rect()),
                _ => None,
            })
        };
        let shown = |overview: &mut Overview| {
            run(overview, vec![]);
            run(overview, vec![])
        };
        let click = |overview: &mut Overview, text: &str| {
            let output = shown(overview);
            let pos = find(&output, text)
                .unwrap_or_else(|| panic!("Missing {text}"))
                .center();
            run(overview, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                run(
                    overview,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }],
                );
            }
        };
        let top = |output: &egui::FullOutput, text: &str| {
            find(output, text)
                .unwrap_or_else(|| panic!("Missing {text}"))
                .top()
        };

        // The middle of a text's line, whatever letters it has.
        let line = |output: &egui::FullOutput, text: &str| {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == text => {
                        Some(t.pos.y + t.galley.rect.center().y)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing {text}"))
        };

        let output = shown(&mut overview);
        // The item with live sessions leads; its sessions and their sub-agents sit under it.
        let order = [
            "New dashboard",
            "Rename",
            "Task a",
            "Task c",
            "Idle thing",
            "Unassigned",
            "Task u",
        ];
        for pair in order.windows(2) {
            assert!(
                top(&output, pair[0]) < top(&output, pair[1]),
                "{} must be above {}",
                pair[0],
                pair[1]
            );
        }
        for text in [
            "Items",
            "Agent working",
            "No live session",
            "feature/one",
            "New item",
        ] {
            assert!(find(&output, text).is_some(), "Missing {text}");
        }
        assert!(find(&output, "PTT-128").is_some());
        // Buttons sharing a row share a line, and New item has no row of its own.
        let same_line = |labels: &[&str]| {
            let centers: Vec<f32> = labels.iter().map(|l| line(&output, l)).collect();
            assert!(
                centers.iter().all(|y| (y - centers[0]).abs() < 0.6),
                "{labels:?} sit at {centers:?}"
            );
        };
        same_line(&["Rename", "Add to-do", "Stage", "Delete item"]);
        same_line(&["All 3", "Needs you 0", "Ready 0", "New item"]);
        assert!(
            find(&output, "New item").unwrap().right()
                > find(&output, "Delete item").unwrap().right() - 4.0,
            "New item is at the right edge"
        );
        // The sub-agent's state counts for the item it works in.
        let child = live_session("c", 1).key();
        overview.store.records.get_mut(&child).unwrap().state = State::NeedsYou;
        let output = shown(&mut overview);
        assert!(
            find(&output, "Agent working").is_none(),
            "one session needing the user outranks another still working"
        );
        // With a filter on, only items that have matching sessions remain.
        overview.filter = Filter::NeedsYou;
        let output = shown(&mut overview);
        assert!(find(&output, "New dashboard").is_some() && find(&output, "Task c").is_some());
        assert!(find(&output, "Idle thing").is_none() && find(&output, "Task u").is_none());
        overview.filter = Filter::All;

        // Clicking a card folds its sessions away without touching the others.
        click(&mut overview, "New dashboard");
        let output = shown(&mut overview);
        assert!(find(&output, "Task a").is_none() && find(&output, "Task c").is_none());
        // Folded, it is two lines: no buttons, but the stage and what it holds.
        let about = find(&output, "In progress | 1 session").unwrap();
        assert!(about.bottom() < find(&output, "Idle thing").unwrap().top());
        assert!(about.top() - top(&output, "New dashboard") < 30.0);
        assert!(find(&output, "Rename").unwrap().top() > top(&output, "Idle thing"));
        assert!(find(&output, "Task u").is_some() && find(&output, "Rename").is_some());
        // Folding is the user's choice: a session taking focus in a folded item leaves it
        // folded, and the card is outlined in the session's place.
        let outlined = |output: &egui::FullOutput| {
            let title = find(output, "New dashboard").unwrap();
            output.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Rect(r) => {
                    r.stroke == item_box_stroke() && r.rect.contains_rect(title)
                }
                _ => false,
            })
        };
        assert!(!outlined(&output));
        overview.sync_focus(1);
        let output = shown(&mut overview);
        assert!(find(&output, "Task a").is_none() && outlined(&output));
        assert!(overview.reveal_work_item.is_none() && !overview.reveal_focus);
        // Nor does moving on to a session elsewhere change it.
        overview.sync_focus(4);
        assert!(find(&shown(&mut overview), "Task a").is_none());
        click(&mut overview, "New dashboard");
        let output = shown(&mut overview);
        assert!(find(&output, "Task a").is_some() && outlined(&output));
        // Sessions take two lines; the focused one also says where it runs. Its sub-agent is
        // in the same pane but does not have the focus itself.
        let places = |overview: &mut Overview| {
            let output = shown(overview);
            let texts = output.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            });
            texts.filter(|t| t.contains("Claude | host")).count()
        };
        assert_eq!(places(&mut overview), 0);
        overview.sync_focus(1);
        assert_eq!(places(&mut overview), 1);
        overview.sync_focus(4);
        // Its one frame holds the sessions as well.
        let holds = |output: &egui::FullOutput, text: &str| {
            let text = find(output, text).unwrap();
            output.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Rect(r) => {
                    r.stroke == item_box_stroke()
                        && r.rect.contains_rect(text)
                        && r.rect.contains_rect(find(output, "New dashboard").unwrap())
                }
                _ => false,
            })
        };
        assert!(holds(&output, "Task a") && holds(&output, "Task c"));
        assert!(!holds(&output, "Idle thing") && !holds(&output, "Task u"));

        // The card's actions and the session's item menu ask for edits; they do not apply them.
        overview.actions.clear();
        let deletes = find(&output, "Delete item").unwrap();
        assert!(
            deletes.top() < top(&output, "Task a"),
            "the first card is the live one"
        );
        // Deleting cannot be undone, so it is asked about first.
        click(&mut overview, "Delete item");
        assert!(overview.actions.is_empty());
        let asked = "Delete this work item? Its sessions are kept, unassigned.";
        assert!(find(&shown(&mut overview), asked).is_some());
        click(&mut overview, "Cancel");
        assert!(find(&shown(&mut overview), asked).is_none() && overview.actions.is_empty());
        click(&mut overview, "Delete item");
        shown(&mut overview);
        click(&mut overview, "Delete");
        assert!(matches!(
            overview.actions.pop(),
            Some(OverviewAction::Item(Edit::Delete { id })) if id == "one"
        ));
        assert!(find(&shown(&mut overview), asked).is_none());
        click(&mut overview, "Rename");
        let output = shown(&mut overview);
        assert!(
            overview.text_input_active(),
            "typing must not reach the terminal"
        );
        assert!(find(&output, "Save").is_some());
        click(&mut overview, "Cancel");
        shown(&mut overview);
        assert!(!overview.text_input_active());
        click(&mut overview, "New item");
        assert!(matches!(
            overview.actions.pop(),
            Some(OverviewAction::Item(Edit::Create { .. }))
        ));

        // An item set to Done stays listed, with or without a session, until it is deleted.
        for item in snapshot.items.values_mut() {
            item.stage = Some(potty::items::Stage::Done);
        }
        overview.set_items(Some(snapshot));
        let output = shown(&mut overview);
        assert!(find(&output, "Done").is_some() && find(&output, "Idle thing").is_some());

        // Turned off, the panel is the plain session list again.
        overview.set_items(None);
        assert!(overview.view == View::Current);
        let output = shown(&mut overview);
        assert!(find(&output, "Unassigned").is_none() && find(&output, "New item").is_none());
        assert!(find(&output, "Task a").is_some() && find(&output, "Task u").is_some());
    }

    #[test]
    #[allow(deprecated)]
    fn observed_merge_requests_set_the_stage_and_say_what_an_item_waits_for() {
        use potty::items::{Branch, Item, Member, Session, Snapshot};
        use potty::services::{BranchState, MergeRequest, Pipeline, TicketState, Update};
        let pipeline = |status: &str| {
            Some(Pipeline {
                id: 48211,
                status: status.into(),
                url: "https://gitlab.example.com/group/app/-/pipelines/48211".into(),
                ..Default::default()
            })
        };
        let mr = |status: &str, threads_resolved: bool| MergeRequest {
            iid: 482,
            title: "Add overview screen".into(),
            source: "feature/PTT-128".into(),
            state: "opened".into(),
            draft: false,
            url: "https://gitlab.example.com/group/app/-/merge_requests/482".into(),
            conflicts: false,
            threads_resolved,
            pipeline: pipeline(status),
        };
        let state = |mrs: Vec<MergeRequest>| BranchState {
            merge_requests: mrs,
            ..Default::default()
        };
        // The pure rules first: what the item waits for, most urgent first.
        let waits = |state: &BranchState| waiting_on(&[state]).map(|(label, _)| label);
        assert_eq!(waits(&state(vec![])), None);
        assert_eq!(waits(&state(vec![mr("failed", false)])), Some("CI failed"));
        assert_eq!(
            waits(&state(vec![mr("running", false)])),
            Some("Waiting on CI")
        );
        assert_eq!(
            waits(&state(vec![mr("success", false)])),
            Some("Review comments")
        );
        assert_eq!(
            waits(&state(vec![mr("success", true)])),
            None,
            "nothing is wrong: the sessions say what is next"
        );
        let mut conflicted = mr("success", true);
        conflicted.conflicts = true;
        assert_eq!(waits(&state(vec![conflicted])), Some("Merge conflicts"));
        let mut draft = mr("success", true);
        draft.draft = true;
        assert_eq!(merge_request_detail(&draft), "draft");
        assert_eq!(merge_request_detail(&mr("running", false)), "open threads");
        let mut merged = mr("success", true);
        merged.state = "merged".into();
        assert_eq!(merge_request_detail(&merged), "merged");
        let no_pipeline = BranchState {
            pipeline: pipeline("failed"),
            ..Default::default()
        };
        assert_eq!(
            waits(&no_pipeline),
            Some("CI failed"),
            "a branch without a merge request"
        );

        // Then the card. The item's only session has answered and is idle.
        let mut overview = Overview::live();
        overview.open = true;
        let mut record = live_session("a", 1);
        record.state = potty::agent::State::ResponseReady;
        overview.locations.insert(record.key(), 1);
        overview.store.merge(record);
        let branch = Branch {
            repo: "gitlab.example.com/group/app".into(),
            branch: "feature/PTT-128".into(),
        };
        let mut snapshot = Snapshot::default();
        snapshot.items.insert(
            "one".into(),
            Item {
                id: "one".into(),
                name: "New dashboard".into(),
                tickets: vec!["PTT-128".into()],
                branches: vec![branch.clone()],
                members: vec![Member {
                    id: Session::of(&live_session("a", 1)),
                    title: String::new(),
                }],
                created: 1,
                updated: 1,
                ..Item::default()
            },
        );
        overview.set_items(Some(snapshot.clone()));
        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        let texts = |overview: &mut Overview| {
            let mut output = None;
            for _ in 0..2 {
                output = Some(ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(900.0, 900.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        overview.show(ctx);
                    },
                ));
            }
            output
                .unwrap()
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let has = |texts: &[String], text: &str| texts.iter().any(|t| t == text);
        // The session's own row says "Response ready" too; the card adds a second one.
        let ready = |texts: &[String]| texts.iter().filter(|t| *t == "Response ready").count();

        // An unfolded card shows the stage as a bar; folded, it is spelled out.
        let staged = |overview: &mut Overview, stage: &str| {
            overview.collapsed_items.insert("one".into());
            let shown = texts(overview);
            overview.collapsed_items.clear();
            has(&shown, &format!("{stage} | 1 session"))
        };

        assert_eq!(ready(&texts(&mut overview)), 2);
        assert!(staged(&mut overview, "In progress"));

        overview.observed(Update::Branch(
            branch.clone(),
            state(vec![mr("running", true)]),
        ));
        overview.observed(Update::Ticket(
            "PTT-128".into(),
            TicketState {
                summary: "New dashboard screen".into(),
                status: "In Review".into(),
                done: false,
                url: "https://jira.example.com/browse/PTT-128".into(),
                error: None,
            },
        ));
        let after = texts(&mut overview);
        for text in [
            "Waiting on CI",
            "!482",
            "pipeline running",
            "PTT-128",
            "In Review",
        ] {
            assert!(has(&after, text), "Missing {text} in {after:?}");
        }
        assert!(staged(&mut overview, "In review"));
        assert_eq!(
            ready(&after),
            1,
            "the card now says what it waits for instead"
        );
        // An agent at work, or one that needs the user, still comes first.
        let key = live_session("a", 1).key();
        overview.store.records.get_mut(&key).unwrap().state = potty::agent::State::Working;
        assert!(has(&texts(&mut overview), "Agent working"));
        overview.store.records.get_mut(&key).unwrap().state = potty::agent::State::ResponseReady;

        // A failure to ask is shown on the card; a broken services file at the top.
        overview.observed(Update::Branch(
            branch.clone(),
            BranchState {
                error: Some("GitLab refused the token for gitlab.example.com (401)".into()),
                ..Default::default()
            },
        ));
        let failed = texts(&mut overview);
        assert!(has(
            &failed,
            "GitLab refused the token for gitlab.example.com (401)"
        ));
        assert!(ready(&failed) == 2 && staged(&mut overview, "In progress"));
        overview.observed(Update::Problem(Some("services.toml: bad".into())));
        assert!(has(&texts(&mut overview), "Services: services.toml: bad"));
        overview.observed(Update::Problem(None));
        assert!(overview.context_error.is_none());
        overview.context_error = Some("Work items: other".into());
        overview.observed(Update::Problem(None));
        assert!(
            overview.context_error.is_some(),
            "another error is not cleared"
        );

        // A job has failed while the rest of the pipeline is still running.
        let mut failing = state(vec![mr("running", true)]);
        failing.merge_requests[0].pipeline.as_mut().unwrap().failed = ["lint", "e2e"]
            .map(|name| potty::services::Job {
                name: name.into(),
                url: String::new(),
            })
            .into();
        assert_eq!(waits(&failing), Some("CI failing"));
        overview.observed(Update::Branch(branch.clone(), failing.clone()));
        let shown = texts(&mut overview);
        for text in ["CI failing", "pipeline failing", "lint", "e2e"] {
            assert!(has(&shown, text), "Missing {text} in {shown:?}");
        }

        // Agents link the same merge request, and a pipeline on no branch of the item.
        let links = potty::agent::links(
            "https://gitlab.example.com/group/app/-/merge_requests/482 \
             https://gitlab.example.com/group/deploy/-/pipelines/9",
        );
        snapshot.items.get_mut("one").unwrap().links = links.clone();
        overview.set_items(Some(snapshot.clone()));
        overview.observed(Update::Link(
            links[0].clone(),
            potty::services::Linked {
                branch: branch.clone(),
                state: failing,
            },
        ));
        let mut deploy = pipeline("failed");
        deploy.as_mut().unwrap().id = 9;
        overview.observed(Update::Link(
            links[1].clone(),
            potty::services::Linked {
                branch: Branch {
                    repo: "gitlab.example.com/group/deploy".into(),
                    branch: "main".into(),
                },
                state: BranchState {
                    pipeline: deploy,
                    ..Default::default()
                },
            },
        ));
        let shown = texts(&mut overview);
        assert_eq!(shown.iter().filter(|t| *t == "!482").count(), 1);
        for text in ["CI failed", "#9", "pipeline failed", "on main"] {
            assert!(has(&shown, text), "Missing {text} in {shown:?}");
        }
        // A merged one that was only mentioned is shown but does not finish the item.
        snapshot.items.get_mut("one").unwrap().branches.clear();
        overview.set_items(Some(snapshot.clone()));
        let mut other = mr("success", true);
        other.state = "merged".into();
        for (source, stage) in [("fix/other", "In progress"), ("feature/PTT-128", "Done")] {
            other.source = source.into();
            overview.observed(Update::Link(
                links[0].clone(),
                potty::services::Linked {
                    branch: branch.clone(),
                    state: state(vec![other.clone()]),
                },
            ));
            let shown = texts(&mut overview);
            assert!(has(&shown, "merged"), "{shown:?}");
            assert!(staged(&mut overview, stage), "{source}");
        }
        snapshot.items.get_mut("one").unwrap().links.clear();
        overview.set_items(Some(snapshot.clone()));
        assert!(overview.observed_links.is_empty());

        // What was observed goes when its branch leaves every item.
        snapshot.items.get_mut("one").unwrap().branches.clear();
        overview.set_items(Some(snapshot));
        assert!(overview.observed_branches.is_empty() && overview.observed_tickets.len() == 1);
    }

    #[test]
    #[allow(deprecated)]
    fn tickets_branches_and_merge_requests_have_a_remove_control() {
        use potty::items::{Branch, Edit, Item, Member, Session, Snapshot};
        use potty::services::{BranchState, Linked, MergeRequest, Update};
        let mut overview = Overview::live();
        overview.open = true;
        let record = live_session("a", 1);
        overview.locations.insert(record.key(), 1);
        overview.store.merge(record);
        let branch = |name: &str| Branch {
            repo: "gitlab.example.com/group/app".into(),
            branch: name.into(),
        };
        let links = potty::agent::links("https://gitlab.example.com/group/app/-/merge_requests/7");
        let mut snapshot = Snapshot::default();
        snapshot.items.insert(
            "one".into(),
            Item {
                id: "one".into(),
                name: "New dashboard".into(),
                tickets: vec!["PTT-128".into(), "PTT-130".into()],
                // The second has nothing observed: it is only a name on the card.
                branches: vec![branch("feature/PTT-128"), branch("feature/old-attempt")],
                links: links.clone(),
                members: vec![Member {
                    id: Session::of(&live_session("a", 1)),
                    title: String::new(),
                }],
                created: 1,
                updated: 1,
                ..Item::default()
            },
        );
        overview.set_items(Some(snapshot));
        let mr = |iid: u64, source: &str| MergeRequest {
            iid,
            title: "Add overview screen".into(),
            source: source.into(),
            state: "opened".into(),
            draft: false,
            url: String::new(),
            conflicts: true,
            threads_resolved: true,
            pipeline: None,
        };
        let state = |mr: MergeRequest| BranchState {
            merge_requests: vec![mr],
            ..Default::default()
        };
        overview.observed(Update::Branch(
            branch("feature/PTT-128"),
            state(mr(482, "feature/PTT-128")),
        ));
        overview.observed(Update::Link(
            links[0].clone(),
            Linked {
                branch: branch("fix/other"),
                state: state(mr(7, "fix/other")),
            },
        ));
        overview.observed(Update::Ticket(
            "PTT-130".into(),
            potty::services::TicketState {
                summary: "Follow-up".into(),
                status: "In Review".into(),
                done: false,
                url: "https://jira.example.com/browse/PTT-130".into(),
                error: None,
            },
        ));

        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        for width in [900.0, 300.0] {
            let run = |overview: &mut Overview, events: Vec<egui::Event>| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 900.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        overview.show(ctx);
                    },
                )
            };
            let at = |overview: &mut Overview, text: &str| {
                run(overview, vec![]);
                let output = run(overview, vec![]);
                let found = output.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == text => {
                        Some(t.visual_bounding_rect())
                    }
                    _ => None,
                });
                found.unwrap_or_else(|| panic!("Missing {text} at {width}"))
            };
            let click = |overview: &mut Overview, pos: egui::Pos2| {
                overview.actions.clear();
                run(overview, vec![egui::Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    run(
                        overview,
                        vec![egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        }],
                    );
                }
                assert!(overview.collapsed_items.is_empty(), "the card stays open");
                match overview.actions.pop() {
                    Some(OverviewAction::Item(edit)) => edit,
                    _ => panic!("No edit for the click at {pos:?}, {width} wide"),
                }
            };
            // A ticket's and a branch's cross follow the name, on its line, wherever the row
            // wraps; a status belongs to the ticket before it.
            let beside = |overview: &mut Overview, text: &str| {
                let name = at(overview, text);
                click(overview, egui::pos2(name.right() + 11.0, name.center().y))
            };
            assert_eq!(
                beside(&mut overview, "PTT-128"),
                Edit::RemoveTicket {
                    id: "one".into(),
                    ticket: "PTT-128".into()
                }
            );
            assert_eq!(
                beside(&mut overview, "In Review"),
                Edit::RemoveTicket {
                    id: "one".into(),
                    ticket: "PTT-130".into()
                }
            );
            assert!(
                (at(&mut overview, "PTT-130").center().y
                    - at(&mut overview, "In Review").center().y)
                    .abs()
                    < 1.0
            );
            for name in ["feature/PTT-128", "feature/old-attempt"] {
                assert_eq!(
                    beside(&mut overview, name),
                    Edit::RemoveBranch {
                        id: "one".into(),
                        branch: branch(name)
                    }
                );
            }
            // A merge request's is at the end of its line. One found through a branch takes
            // the branch off; one an agent linked is hidden.
            if width < 400.0 {
                // The buttons wrap here, so none of them marks the end of a line.
                continue;
            }
            let end = at(&mut overview, "Delete item").right() - 4.0;
            let mut ends = |text: &str| {
                let y = at(&mut overview, text).center().y;
                click(&mut overview, egui::pos2(end, y))
            };
            assert_eq!(
                ends("!482"),
                Edit::RemoveBranch {
                    id: "one".into(),
                    branch: branch("feature/PTT-128")
                }
            );
            assert_eq!(
                ends("!7"),
                Edit::HideLink {
                    id: "one".into(),
                    link: links[0].clone()
                }
            );
        }
    }

    #[test]
    #[allow(deprecated)]
    fn to_dos_and_declared_waits_show_on_the_card_and_decide_who_has_the_ball() {
        use potty::agent::{Declared, State, Wait, WaitOn};
        use potty::items::{Edit, Item, Member, Session, Snapshot, Todo};
        let mut overview = Overview::live();
        overview.open = true;
        let waiting = |on: WaitOn, note: &str| Declared {
            waits: vec![Wait {
                on,
                target: "https://gitlab.example.com/g/app/-/pipelines/7".into(),
                note: note.into(),
            }],
            todos: vec!["Ship it".into()],
            tickets: Vec::new(),
        };
        // a: in the item, idle after reporting a wait. u: in no item, with the same report.
        for (session, pane) in [("a", 1), ("u", 2)] {
            let mut record = live_session(session, pane);
            record.state = State::ResponseReady;
            record.declared = Some(waiting(WaitOn::Pipeline, "e2e suite"));
            record.declared_at = record.prompt_at + 1;
            overview.locations.insert(record.key(), pane);
            overview.store.merge(record);
        }
        let (a, u) = (live_session("a", 1).key(), live_session("u", 2).key());
        let todo = |id: &str, text: &str, done: bool| Todo {
            id: id.into(),
            text: text.into(),
            done,
            from: (id == "t1").then(|| Session::of(&live_session("a", 1))),
            created: 1,
        };
        let mut snapshot = Snapshot::default();
        snapshot.items.insert(
            "one".into(),
            Item {
                id: "one".into(),
                name: "New dashboard".into(),
                members: vec![Member {
                    id: Session::of(&live_session("a", 1)),
                    title: String::new(),
                }],
                todos: vec![
                    todo("t1", "Test the build by hand", false),
                    todo("t2", "Answer the reviewer", true),
                ],
                created: 1,
                updated: 1,
                ..Item::default()
            },
        );
        overview.set_items(Some(snapshot.clone()));

        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        let run = |overview: &mut Overview, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            )
        };
        let texts = |overview: &mut Overview| {
            run(overview, vec![]);
            let output = run(overview, vec![]);
            let mut found = Vec::new();
            for shape in &output.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    found.push((t.galley.job.text.clone(), t.visual_bounding_rect()));
                }
            }
            found
        };
        let has = |texts: &[(String, egui::Rect)], text: &str| texts.iter().any(|(t, _)| t == text);
        let click = |overview: &mut Overview, text: &str| {
            let found = texts(overview);
            let pos = found
                .iter()
                .find(|(t, _)| t == text)
                .unwrap_or_else(|| panic!("Missing {text}"))
                .1
                .center();
            run(overview, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                run(
                    overview,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }],
                );
            }
        };

        // An open to-do means the item needs the user, whatever else is going on.
        let shown = texts(&mut overview);
        for text in [
            "Test the build by hand",
            "Answer the reviewer",
            "Claude waits on a pipeline: e2e suite",
        ] {
            assert!(has(&shown, text), "Missing {text}");
        }
        let needs = |texts: &[(String, egui::Rect)]| has(texts, "Needs you");
        assert!(needs(&shown) && !has(&shown, "Waiting on CI"));
        // Ticking it asks for the edit; the store, not the panel, changes the item.
        overview.actions.clear();
        click(&mut overview, "Test the build by hand");
        assert!(matches!(
            overview.actions.pop(),
            Some(OverviewAction::Item(Edit::Todo { id, todo, done: true })) if id == "one" && todo == "t1"
        ));
        snapshot.items.get_mut("one").unwrap().todos[0].done = true;
        overview.set_items(Some(snapshot.clone()));
        // With nothing left for the user and nothing observed, the agent's own wait speaks.
        let shown = texts(&mut overview);
        assert!(has(&shown, "Waiting on CI") && !needs(&shown));
        // A wait on the user is the user's turn.
        overview.store.records.get_mut(&a).unwrap().declared = Some(waiting(WaitOn::User, ""));
        let shown = texts(&mut overview);
        assert!(needs(&shown) && has(&shown, "Claude waits on you"));
        // The cross beside a to-do asks to remove it, and does not fold the card.
        let shown = texts(&mut overview);
        let at = |text: &str| shown.iter().find(|(t, _)| t == text).unwrap().1;
        let cross = egui::pos2(
            at("Delete item").right() - 4.0,
            at("Answer the reviewer").center().y,
        );
        overview.actions.clear();
        run(&mut overview, vec![egui::Event::PointerMoved(cross)]);
        for pressed in [true, false] {
            run(
                &mut overview,
                vec![egui::Event::PointerButton {
                    pos: cross,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }],
            );
        }
        assert!(matches!(
            overview.actions.pop(),
            Some(OverviewAction::Item(Edit::RemoveTodo { id, .. })) if id == "one"
        ));
        assert!(overview.collapsed_items.is_empty());
        // A wait stops counting once the session works again or was prompted after it.
        overview.store.records.get_mut(&a).unwrap().state = State::Working;
        let shown = texts(&mut overview);
        assert!(has(&shown, "Agent working") && !has(&shown, "Claude waits on you"));
        let record = overview.store.records.get_mut(&a).unwrap();
        record.state = State::ResponseReady;
        record.prompt_at = record.declared_at + 1;
        let shown = texts(&mut overview);
        assert!(!needs(&shown) && !has(&shown, "Claude waits on you"));

        // Folded, a card counts its open to-dos.
        snapshot.items.get_mut("one").unwrap().todos[0].done = false;
        overview.set_items(Some(snapshot.clone()));
        overview.collapsed_items.insert("one".into());
        let shown = texts(&mut overview);
        assert!(shown.iter().any(|(t, _)| t.ends_with(" | 1 to-do")));
        assert!(needs(&shown) && !has(&shown, "Test the build by hand"));
        overview.collapsed_items.clear();

        // Writing a to-do by hand.
        click(&mut overview, "Add to-do");
        texts(&mut overview);
        assert!(overview.text_input_active());
        run(&mut overview, vec![egui::Event::Text("Check prod".into())]);
        click(&mut overview, "Save");
        assert!(matches!(
            overview.actions.pop(),
            Some(OverviewAction::Item(Edit::AddTodo { id, text })) if id == "one" && text == "Check prod"
        ));

        // A session without an item shows what it declared in its own details.
        overview.expanded = Some(u.clone());
        let shown = texts(&mut overview);
        for text in [
            "Declared by the agent",
            "- Claude waits on a pipeline: e2e suite",
            "- For you: Ship it",
        ] {
            assert!(has(&shown, text), "Missing {text}");
        }
        // The member's own to-dos are on the card, not repeated in its row.
        overview.expanded = Some(a.clone());
        assert!(!has(&texts(&mut overview), "- For you: Ship it"));
    }

    #[test]
    #[allow(deprecated)]
    fn a_finished_pipeline_is_offered_to_the_waiting_session_not_sent() {
        use potty::items::{Item, Member, Session, Snapshot};
        use potty::nudge::{Nudge, Outcome};
        let mut overview = Overview::live();
        overview.open = true;
        let mut record = live_session("a", 1);
        record.state = potty::agent::State::ResponseReady;
        let key = record.key();
        overview.locations.insert(key.clone(), 1);
        overview.store.merge(record);
        let mut snapshot = Snapshot::default();
        snapshot.items.insert(
            "one".into(),
            Item {
                id: "one".into(),
                name: "New dashboard".into(),
                members: vec![Member {
                    id: Session::of(&live_session("a", 1)),
                    title: String::new(),
                }],
                created: 1,
                updated: 1,
                ..Item::default()
            },
        );
        overview.set_items(Some(snapshot));
        let nudge = Nudge {
            session: key,
            declared_at: 1,
            pipeline: 48211,
            merge_request: Some(482),
            outcome: Outcome::Passed,
        };
        overview.nudges.push(nudge.clone());

        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        let run = |overview: &mut Overview, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            )
        };
        let find = |overview: &mut Overview, text: &str| {
            run(overview, vec![]);
            run(overview, vec![])
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == text => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
        };
        let click = |overview: &mut Overview, text: &str| {
            let pos = find(overview, text).unwrap_or_else(|| panic!("Missing {text}"));
            run(overview, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                run(
                    overview,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }],
                );
            }
        };
        assert!(find(&mut overview, "Pipeline #48211 passed").is_some());
        // Showing the offer sends nothing; each button asks the window for one thing.
        assert!(overview.actions.is_empty());
        overview.locations.clear();
        click(&mut overview, "Tell Claude");
        assert!(
            overview.actions.is_empty(),
            "an offline offer cannot be consumed by clicking Tell"
        );
        assert_eq!(overview.nudges.len(), 1);
        overview.locations.insert(nudge.session.clone(), 1);
        click(&mut overview, "Tell Claude");
        assert!(matches!(
            overview.actions.pop(),
            Some(OverviewAction::Nudge { nudge: n, send: true }) if n == nudge
        ));
        click(&mut overview, "Dismiss");
        assert!(matches!(
            overview.actions.pop(),
            Some(OverviewAction::Nudge { nudge: n, send: false }) if n == nudge
        ));
        // Offers go with the feature.
        overview.set_items(None);
        assert!(overview.nudges.is_empty());
    }

    #[test]
    #[allow(deprecated)]
    fn prompt_excerpts_never_exceed_four_wrapped_lines() {
        for width in [120.0, 280.0, 500.0] {
            for font_size in [13.0, 22.0] {
                let ctx = egui::Context::default();
                crate::apply_chrome_style(&ctx, font_size);
                for text in [
                    "long pasted text ".repeat(100),
                    "a\nb\nc\nd\ne\nf".into(),
                    "x".repeat(1600),
                ] {
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 900.0),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                prompt_excerpt(ui, &text);
                            });
                        },
                    );
                    let galley = output
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Text(t) => Some(&t.galley),
                            _ => None,
                        })
                        .unwrap();
                    assert_eq!(galley.rows.len(), 4);
                    assert!(galley.elided);
                    assert!(galley.size().x <= width);
                }
            }
        }
    }

    #[test]
    #[allow(deprecated)]
    fn active_outline_is_subtle_and_contains_expanded_details() {
        let stroke = active_item_stroke();
        for (border, fill) in stroke.color.to_array()[..3]
            .iter()
            .zip(&chrome_hover().to_array()[..3])
        {
            assert!(*border > *fill && *border - *fill <= 12);
        }
        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        let mut overview = Overview::live();
        overview.open = true;
        let mut record = live_session("active", 1);
        record.briefing = Some(potty::agent::Briefing {
            title: "Active task".into(),
            summary: "Expanded summary".into(),
            next: "Next action".into(),
            milestones: vec!["Completed step".into()],
        });
        record.briefing_at = record.prompt_at - 1;
        let key = record.key();
        overview.locations.insert(key.clone(), 1);
        overview.store.merge(record);
        overview.sync_focus(1);
        let mut collapsed_height = 0.0;
        for expanded in [false, true] {
            overview.expanded = expanded.then(|| key.clone());
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            );
            let outline = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.stroke == stroke => Some(r.rect),
                    _ => None,
                })
                .unwrap();
            assert!(output.shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::Rect(r) if r.rect == outline && r.fill == chrome_hover())));
            if expanded {
                assert!(outline.height() > collapsed_height);
                for label in [
                    "Active task",
                    "Expanded summary",
                    "- Completed step",
                    "Latest prompt (hook excerpt)",
                    "Task active",
                    "Dismiss",
                ] {
                    let text_rect = output
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.job.text == label => {
                                Some(t.visual_bounding_rect())
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| panic!("missing {label}"));
                    assert!(outline.contains_rect(text_rect), "outline excludes {label}");
                }
            } else {
                collapsed_height = outline.height();
            }
        }
        overview.sync_focus(999);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420.0, 900.0),
                )),
                ..Default::default()
            },
            |ctx| {
                overview.show(ctx);
            },
        );
        assert_eq!(overview.expanded.as_deref(), Some(key.as_str()));
        let title = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == "Active task" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap();
        assert!(!output.shapes.iter().any(|s| matches!(&s.shape,
            egui::Shape::Rect(r) if r.stroke == stroke || (r.fill == chrome_hover() && r.rect.contains(title)))),
            "an expanded item must lose its active styling when focus moves to an unrelated pane");
    }

    #[test]
    #[allow(deprecated)]
    fn pane_focus_highlights_and_reveals_rows_without_continuous_scroll_requests() {
        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        let mut overview = Overview::live();
        overview.open = true;
        for pane in 1..=20 {
            let record = live_session(&format!("{pane:02}"), pane);
            overview.locations.insert(record.key(), pane);
            overview.store.merge(record);
        }
        let mut time = 0.0;
        let mut frame = |overview: &mut Overview| {
            time += 0.1;
            ctx.run(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            )
        };
        let visible = |output: &egui::FullOutput, title: &str| {
            output.shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::Text(t) if t.galley.job.text == title && s.clip_rect.contains(t.visual_bounding_rect().center())))
        };
        overview.sync_focus(1);
        for _ in 0..4 {
            frame(&mut overview);
        }
        assert!(visible(&frame(&mut overview), "Task 01"));
        overview.sync_focus(20);
        assert!(overview.reveal_focus);
        for _ in 0..6 {
            frame(&mut overview);
        }
        let output = frame(&mut overview);
        assert!(visible(&output, "Task 20"));
        assert!(!visible(&output, "Task 01"));
        assert!(output.shapes.iter().any(|s| matches!(&s.shape,
            egui::Shape::Rect(r) if r.stroke == active_item_stroke() && s.clip_rect.intersects(r.rect))));
        overview.sync_focus(20);
        assert!(
            !overview.reveal_focus,
            "ordinary repaint must not reset manual scrolling"
        );
        overview.sync_focus(1);
        for _ in 0..6 {
            frame(&mut overview);
        }
        assert!(visible(&frame(&mut overview), "Task 01"));
        overview.open = false;
        frame(&mut overview);
        overview.sync_focus(20);
        frame(&mut overview);
        assert!(
            overview.reveal_focus,
            "hidden panel must retain the focus request"
        );
        overview.open = true;
        for _ in 0..6 {
            frame(&mut overview);
        }
        assert!(visible(&frame(&mut overview), "Task 20"));
    }

    #[test]
    fn overview_button_tracks_current_sessions_independently_of_filters() {
        use potty::agent::State;

        let mut overview = Overview::live();
        assert!(!overview.button_visible());
        let mut record = potty::agent::hook(
            potty::notify::Tool::Claude,
            &serde_json::json!({"hook_event_name":"SessionStart", "session_id":"current"}),
            "local".into(),
            "host".into(),
            Some(1),
        )
        .unwrap();
        overview.filter = Filter::NeedsYou;
        record.prompt = "Review the changes".into();
        for state in [
            State::Unknown,
            State::Working,
            State::NeedsYou,
            State::ResponseReady,
        ] {
            record.state = state;
            record.state_at += 1;
            overview.store.merge(record.clone());
            assert!(overview.button_visible());
        }
        record.state = State::Ended;
        record.state_at += 1;
        overview.store.merge(record.clone());
        overview.show_ended = true;
        assert!(
            !overview.button_visible(),
            "history must not keep the button visible"
        );
        overview.open = true;
        assert!(overview.button_visible(), "an open panel keeps its toggle");
        overview.open = false;

        record.state = State::Working;
        record.state_at += 1;
        overview.store.merge(record.clone());
        assert!(overview.button_visible());
        record.dismissed = record.revision();
        overview.store.merge(record.clone());
        assert!(!overview.button_visible());
        record.state_at += 1;
        overview.store.merge(record);
        assert!(
            overview.button_visible(),
            "new activity restores the button"
        );
        overview.enabled = false;
        assert!(!overview.button_visible());
    }

    #[test]
    fn overview_button_remains_available_for_empty_open_panels_and_demo_sessions() {
        let mut overview = Overview::live();
        overview.toggle();
        assert!(overview.button_visible());
        overview.toggle();
        assert!(!overview.button_visible());

        let mut overview = Overview::demo();
        overview.open = false;
        assert!(overview.button_visible());
        overview
            .dismissed
            .extend(SAMPLES.iter().map(|s| s.id.to_owned()));
        assert!(!overview.button_visible());
        overview.toggle();
        assert!(overview.button_visible());
    }

    #[test]
    fn ended_sessions_are_history_not_duplicate_current_panes() {
        let mut overview = Overview::live();
        let active = potty::agent::hook(potty::notify::Tool::Claude,
            &serde_json::json!({"hook_event_name":"UserPromptSubmit", "session_id":"current", "prompt":"PTT-128"}),
            "local".into(), "host".into(), Some(1)).unwrap();
        let mut ended = active.clone();
        ended.session = "old".into();
        ended.state = potty::agent::State::Ended;
        ended.state_at += 1; // Even a late end event must not displace the current session.
        overview.store.merge(active.clone());
        overview.store.merge(ended.clone());
        assert!(overview.matches_live(&active, Filter::All));
        assert!(!overview.matches_live(&ended, Filter::All));
        overview.show_ended = true;
        assert!(overview.matches_live(&ended, Filter::All));
        overview.show_ended = false;
        overview.store.merge(ended.clone());
        assert!(!overview.matches_live(&overview.store.records[&ended.key()], Filter::All));
        assert_eq!(
            overview.store.records.len(),
            2,
            "history is retained, not merged by pane"
        );

        ended.state = potty::agent::State::Working;
        ended.state_at += 1;
        overview.store.merge(ended.clone());
        assert!(overview.matches_live(&overview.store.records[&ended.key()], Filter::All));
        assert!(
            overview.matches_live(&active, Filter::All),
            "two active sessions in one pane stay distinct"
        );
    }

    #[test]
    #[allow(deprecated)]
    fn overview_controls_expand_filter_and_dismiss_sample_and_live_rows() {
        fn frame(
            ctx: &egui::Context,
            overview: &mut Overview,
            events: Vec<egui::Event>,
        ) -> egui::FullOutput {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    overview.show(ctx);
                },
            )
        }

        fn click(ctx: &egui::Context, overview: &mut Overview, label: &str) {
            let output = frame(ctx, overview, vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|shape| {
                    if let egui::Shape::Text(text) = &shape.shape
                        && text.galley.job.text == label
                    {
                        Some(text.visual_bounding_rect().center())
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| panic!("missing control: {label}"));
            frame(ctx, overview, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    ctx,
                    overview,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::default(),
                    }],
                );
            }
        }

        let ctx = egui::Context::default();
        crate::apply_chrome_style(&ctx, 13.0);
        let mut overview = Overview::demo();
        frame(&ctx, &mut overview, vec![]);
        click(&ctx, &mut overview, "Ubuntu clipboard support");
        assert_eq!(overview.expanded.as_deref(), Some("clipboard"));
        click(&ctx, &mut overview, "Needs you 2");
        assert!(overview.filter == Filter::NeedsYou);
        click(&ctx, &mut overview, "Dismiss");
        assert!(overview.dismissed.contains("clipboard"));
        assert_eq!(overview.expanded, None);
        click(&ctx, &mut overview, "Finished 1");
        click(&ctx, &mut overview, "Idle CPU regression");
        assert_eq!(overview.expanded.as_deref(), Some("idle"));
        click(&ctx, &mut overview, "Dismiss");
        let output = frame(&ctx, &mut overview, vec![]);
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.job.text == "No sessions")));
        click(&ctx, &mut overview, "...");
        click(&ctx, &mut overview, "Floating");
        click(&ctx, &mut overview, "...");
        click(&ctx, &mut overview, "Left");
        assert!(overview.mode == DisplayMode::Floating);
        assert!(overview.side == PanelSide::Left);
        click(&ctx, &mut overview, "...");
        click(&ctx, &mut overview, "Reset sample sessions");
        assert!(overview.dismissed.is_empty());
        assert!(overview.filter == Filter::All);

        let mut overview = Overview::live();
        overview.open = true;
        let record = potty::agent::hook(potty::notify::Tool::Codex,
            &serde_json::json!({"hook_event_name":"UserPromptSubmit", "session_id":"live", "prompt":"Review transport"}),
            "local".into(), "host".into(), Some(1)).unwrap();
        let key = record.key();
        overview.store.merge(record.clone());
        overview.locations.insert(key.clone(), 1);
        frame(&ctx, &mut overview, vec![]);
        click(&ctx, &mut overview, "Review transport");
        assert_eq!(overview.expanded.as_deref(), Some(key.as_str()));
        assert!(matches!(overview.actions.pop(), Some(OverviewAction::Open(k)) if k == key));

        let mut stopped = record.clone();
        stopped.state = potty::agent::State::ResponseReady;
        stopped.state_at += 1;
        stopped.background = Some(potty::agent::Background {
            tasks: 2,
            monitors: 1,
        });
        stopped.background_at = stopped.state_at;
        overview.store.merge(stopped);
        let output = frame(&ctx, &mut overview, vec![]);
        for label in ["Response ready", "Background: 2 tasks (1 monitor)"] {
            assert!(
                output.shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::Text(t) if t.galley.job.text == label)),
                "missing {label}"
            );
        }
        assert!(!output.shapes.iter().any(|s| matches!(&s.shape,
            egui::Shape::Text(t) if t.galley.job.text == "Open pane")));

        let mut briefing = record.clone();
        briefing.briefing = Some(potty::agent::Briefing {
            title: "Old task".into(),
            summary: "Earlier work".into(),
            milestones: vec!["Reviewed the transport".into()],
            ..Default::default()
        });
        briefing.briefing_at = record.prompt_at - 1;
        overview.store.merge(briefing);
        let output = frame(&ctx, &mut overview, vec![]);
        assert!(output.shapes.iter().any(|s| matches!(&s.shape,
            egui::Shape::Text(t) if t.galley.job.text.contains("older than prompt"))));
        for label in ["Old task", "Milestones", "Latest prompt (hook excerpt)"] {
            overview.sync_focus(999);
            click(&ctx, &mut overview, label);
            assert!(matches!(overview.actions.pop(), Some(OverviewAction::Open(k)) if k == key));
            assert_eq!(
                overview.expanded.as_deref(),
                Some(key.as_str()),
                "focusing an inactive expanded item must preserve its details"
            );
            overview.sync_focus(1);
            click(&ctx, &mut overview, label);
            assert!(matches!(overview.actions.pop(), Some(OverviewAction::Open(k)) if k == key));
            assert!(overview.actions.is_empty());
            assert!(
                overview.expanded.is_none(),
                "expanded content must toggle just like the header"
            );
            click(&ctx, &mut overview, "Old task");
            assert!(matches!(overview.actions.pop(), Some(OverviewAction::Open(k)) if k == key));
            assert_eq!(overview.expanded.as_deref(), Some(key.as_str()));
        }
        click(&ctx, &mut overview, "Dismiss");
        assert!(matches!(overview.actions.pop(), Some(OverviewAction::Dismiss(r)) if !r.listed()));
        assert!(
            overview.actions.is_empty(),
            "dismiss must not also activate the item"
        );
        assert!(
            overview.expanded.is_none(),
            "dismiss must not re-expand the item"
        );
        overview.store.merge(record);
        assert!(
            !overview.store.records[&key].visible(),
            "old replay must stay hidden"
        );
    }

    #[test]
    #[allow(deprecated)]
    fn overview_layout_preserves_terminal_space_and_fits_narrow_windows() {
        for (width, height, font_size) in [
            (1280.0, 900.0, 13.0),
            (960.0, 600.0, 13.0),
            (420.0, 760.0, 13.0),
            (320.0, 640.0, 13.0),
            (420.0, 760.0, 22.0),
        ] {
            for (mode, side) in [
                (DisplayMode::Docked, PanelSide::Right),
                (DisplayMode::Docked, PanelSide::Left),
                (DisplayMode::Floating, PanelSide::Right),
                (DisplayMode::Floating, PanelSide::Left),
            ] {
                let ctx = egui::Context::default();
                crate::apply_chrome_style(&ctx, font_size);
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
                let mut overview = Overview::demo();
                overview.mode = mode;
                overview.side = side;
                for expanded in [None, Some("packaging")] {
                    overview.expanded = expanded.map(str::to_owned);
                    for _ in 0..3 {
                        let output = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(screen),
                                ..Default::default()
                            },
                            |ctx| {
                                let covered = overview.show(ctx);
                                assert_eq!(covered, width < MIN_TERMINAL_WIDTH + MIN_PANEL_WIDTH);
                                if !covered {
                                    assert!(
                                        ctx.available_rect().width() >= MIN_TERMINAL_WIDTH - 1.0
                                    );
                                    if mode == DisplayMode::Floating {
                                        assert_eq!(
                                            ctx.available_rect(),
                                            screen,
                                            "floating overview must not resize terminal panes"
                                        );
                                    } else {
                                        assert!(ctx.available_rect().width() < width);
                                    }
                                    let panel = overview.panel_rect.unwrap();
                                    assert!(overview.blocks_pointer(panel.center()));
                                    let exposed = match side {
                                        PanelSide::Left => {
                                            screen.right_center() - egui::vec2(20.0, 0.0)
                                        }
                                        PanelSide::Right => {
                                            screen.left_center() + egui::vec2(20.0, 0.0)
                                        }
                                    };
                                    assert!(!overview.blocks_pointer(exposed));
                                    egui::CentralPanel::default().show(ctx, |_| {});
                                }
                                assert!(
                                    ctx.used_rect().right() <= width + 1.0,
                                    "layout overflow at {width}px / {font_size}pt: {:?}",
                                    ctx.used_rect()
                                );
                            },
                        );
                        for shape in &output.shapes {
                            if let egui::Shape::Text(text) = &shape.shape {
                                assert!(
                                    text.visual_bounding_rect().right() <= width + 1.0,
                                    "text overflows at {width}px / {font_size}pt: {}",
                                    text.galley.job.text
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[allow(deprecated)]
    fn overview_idle_frames_settle_and_closing_restores_the_terminal() {
        for width in [1280.0, 420.0] {
            for mode in [DisplayMode::Docked, DisplayMode::Floating] {
                let ctx = egui::Context::default();
                let mut overview = Overview::demo();
                overview.mode = mode;
                let mut settled = false;
                for _ in 0..12 {
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 900.0),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            overview.show(ctx);
                        },
                    );
                    if crate::egui_repaint_deadline(&output, std::time::Instant::now()).is_none() {
                        settled = true;
                        break;
                    }
                }
                assert!(settled, "overview kept requesting idle repaints");
                overview.open = false;
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    assert!(!overview.show(ctx));
                    assert!(!overview.covers_terminal);
                    assert!(!overview.pointer_over);
                    assert!(overview.panel_rect.is_none());
                });
            }
        }
    }
}
