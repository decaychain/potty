//! potty — GPU terminal spike with a visual menu and a real per-cell renderer.
//!
//!   winit 0.30 (Wayland/KWin) → wgpu 29 surface
//!     ├─ gridr : per-cell terminal renderer (atlas + instanced bg/fg quads)  [pass 1]
//!     └─ egui  : tab bar + pane menu                                          [pass 2]
//!   portable-pty → vte parser → alacritty_terminal grid
//!
//! Real multiplexing: every leaf pane owns its own PTY + Term (App::terms, keyed by
//! PaneId). The active tab's panes each render into their rect (one render submit per
//! pane, scissored); background tabs keep running. Keyboard goes to the focused pane;
//! the mouse acts on the pane under the cursor.

// On Windows, use the GUI subsystem so launching doesn't spawn a console window alongside
// our own window. (No effect on other platforms.)
#![cfg_attr(windows, windows_subsystem = "windows")]

mod clip;
mod config;
mod gridr;
mod overview;
mod tabbar;
mod workspace;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use config::{Config, ConnectionProfile};
use notify::Watcher;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{Config as TermConfig, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

use wgpu::{
    CommandEncoderDescriptor, CompositeAlphaMode, DeviceDescriptor, Instance, InstanceDescriptor,
    LoadOp, Operations, PresentMode, RenderPassColorAttachment, RenderPassDescriptor,
    RequestAdapterOptions, SurfaceConfiguration, TextureFormat, TextureUsages,
    TextureViewDescriptor,
};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{
    ElementState, Ime, KeyEvent, Modifiers, MouseButton, MouseScrollDelta, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{UserAttentionType, Window};

use gridr::GridRenderer;
use workspace::{GAP, PaneId, Split, Workspace};
// The attention-feed wire contract lives in the lib crate (shared with the `potty-notify` bin).
// Aliased to avoid clashing with the `notify` file-watcher crate used below.
use potty::notify as feed;
use potty::proto::{self, Control, Frame};
use potty::remote;
use potty::share;

const FONT_PX: f32 = 15.0;
const LINE_PX: f32 = 18.0;
/// Top-bar height reserve (logical px) for the initial PTY sizing.
const TOPBAR: f32 = 34.0;
/// Cursor blink half-period (time the cursor stays solid, then hidden). ~1.2 Hz, the classic feel.
const BLINK_INTERVAL: Duration = Duration::from_millis(500);

fn egui_repaint_deadline(output: &egui::FullOutput, now: Instant) -> Option<Instant> {
    let delay = output
        .viewport_output
        .get(&egui::ViewportId::ROOT)?
        .repaint_delay;
    // egui uses Duration::MAX to mean no repaint is needed.
    if delay == Duration::MAX {
        None
    } else {
        now.checked_add(delay)
    }
}

/// 64×64 RGBA window icon, embedded raw (no PNG decoder needed). Used by winit's
/// `set_window_icon` — drives the title bar / taskbar / alt-tab on Windows (a no-op on Wayland,
/// where the icon comes from the `.desktop` file matched by `app_id`).
const WINDOW_ICON_RGBA: &[u8] = include_bytes!("../assets/icon-64.rgba");
/// Wayland app_id (and the basename of the installed `.desktop` / icon on Linux).
#[cfg(target_os = "linux")]
const APP_ID: &str = "io.github.decaychain.potty";

type SharedTerm = Arc<Mutex<Term<EventProxy>>>;

/// Events the terminal raises (from a PTY reader thread) that the main loop must service.
/// Variants that write back to a PTY carry the originating `PaneId`, since there is now a
/// terminal per pane.
enum UserEvent {
    /// A pane's reader advanced its grid — mark it dirty (and redraw if it's visible).
    Wake(PaneId),
    /// The pane's program rang BEL — flash the visual bell.
    Bell(PaneId),
    /// A shell-integrated command finished (OSC 133 `D`) with this exit code.
    CommandExit(PaneId, i32),
    ReloadConfig,
    /// OSC 52 store (app writes the system clipboard). Targets the clipboard selection.
    ClipboardStore(String),
    /// OSC 52 load: read the clipboard, run the formatter, write the result back to the pane.
    ClipboardLoad(PaneId, std::sync::Arc<dyn Fn(&str) -> String + Send + Sync>),
    /// Terminal query response (cursor position, device attributes, …) bound for the pane.
    PtyWrite(PaneId, String),
    /// Recheck that the idle conversation still owns the pane before submitting its nudge.
    NudgeEnter(PaneId, potty::nudge::Nudge),
    /// The pane's program set its window title (OSC 0/2).
    Title(PaneId, String),
    /// The pane's program reset its title to the default.
    ResetTitle(PaneId),
    /// A pane's shell exited (reader hit EOF) — close the pane.
    PaneExited(PaneId),
    /// An attention note arrived from this instance's own helper/socket path.
    Notify(feed::Note),
    OverviewRecord(Box<potty::agent::Record>),
    /// GitLab or JIRA state for a work item arrived from the background watcher.
    Observed(Box<potty::services::Update>),
    /// A note forwarded by another live potty instance. Already fanned out; don't rebroadcast it.
    PeerNotify(feed::Note),
    /// Another instance's feed asked this process to activate one of its notes.
    PeerFocus {
        instance: Option<String>,
        host: String,
        session: String,
        pane: Option<PaneId>,
    },
    /// Another instance dismissed a feed row; remove the mirrored copy here too.
    PeerDismiss {
        instance: Option<String>,
        host: String,
        session: String,
    },
    /// A remote SSH session authenticated and exec'd `potty-session`; carries the connection id,
    /// the target (for matching/labels), and the channel to send it input/resize/close frames.
    RemoteConnected {
        conn: ConnId,
        target: RemoteTarget,
        display_name: Option<String>,
        outbound: tokio::sync::mpsc::Sender<potty::proto::Frame>,
        /// True for a plain SSH shell (no daemon) — it can't be detached/reattached.
        ephemeral: bool,
    },
    /// A wire-protocol frame arrived from a remote session (tagged with its connection).
    RemoteFrame(ConnId, potty::proto::Frame),
    /// A remote connection attempt failed (auth, network, host key, …).
    /// `conn` is set once a visible attempt was allocated; the connection may still not be
    /// registered yet, but the progress row can be cleared.
    RemoteError {
        conn: Option<ConnId>,
        msg: String,
    },
    /// A previously-greeted remote stream ended while its connection is still registered.
    RemoteDisconnected {
        conn: ConnId,
        msg: String,
    },
    /// A remote connection's auth ladder needs the user (host-key approval, …).
    Auth(AuthPrompt),
    /// A share request from an agent (docs/pane-sharing.md).
    Share(share::Event),
}

/// Terminal event listener for one pane: forwards the events we care about to the main loop,
/// tagging the writes with the pane id so they reach the right PTY. (PTY reader thread → here
/// → `user_event`.) Replaces VoidListener, which dropped everything.
#[derive(Clone)]
struct EventProxy {
    proxy: EventLoopProxy<UserEvent>,
    pane: PaneId,
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        // `ty` (clipboard vs primary) is ignored — OSC 52 in practice targets the clipboard.
        let forward = match event {
            Event::ClipboardStore(_ty, text) => Some(UserEvent::ClipboardStore(text)),
            Event::ClipboardLoad(_ty, fmt) => Some(UserEvent::ClipboardLoad(self.pane, fmt)),
            Event::PtyWrite(text) => Some(UserEvent::PtyWrite(self.pane, text)),
            Event::Title(title) => Some(UserEvent::Title(self.pane, title)),
            Event::ResetTitle => Some(UserEvent::ResetTitle(self.pane)),
            Event::Bell => Some(UserEvent::Bell(self.pane)),
            _ => None,
        };
        if let Some(ev) = forward {
            let _ = self.proxy.send_event(ev);
        }
    }
}

/// Build alacritty's terminal Config from ours (currently just the OSC 52 policy).
fn term_config(cfg: &Config) -> TermConfig {
    TermConfig {
        osc52: match cfg.osc52.as_str() {
            "disabled" => Osc52::Disabled,
            "paste" => Osc52::OnlyPaste,
            "copy-paste" => Osc52::CopyPaste,
            _ => Osc52::OnlyCopy,
        },
        default_cursor_style: alacritty_terminal::vte::ansi::CursorStyle {
            shape: cfg.cursor_shape(),
            blinking: cfg.cursor_blink,
        },
        ..TermConfig::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Dims {
    cols: usize,
    rows: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// The shell to spawn: the configured one, else the platform default ($SHELL on unix, %COMSPEC%
/// — i.e. cmd.exe — on Windows).
fn default_shell(cfg: &Config) -> String {
    if let Some(s) = &cfg.shell {
        return s.clone();
    }
    #[cfg(windows)]
    {
        std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into())
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into())
    }
}

#[cfg(target_os = "linux")]
fn process_cwd(pid: u32) -> Option<PathBuf> {
    let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    cwd.is_dir().then_some(cwd)
}

#[cfg(not(target_os = "linux"))]
fn process_cwd(_pid: u32) -> Option<PathBuf> {
    None
}

fn valid_cwd(path: &Path) -> bool {
    path.is_absolute() && path.is_dir()
}

fn pty_cwd(
    master: &(dyn portable_pty::MasterPty + Send),
    child_pid: Option<u32>,
) -> Option<PathBuf> {
    #[cfg(unix)]
    if let Some(cwd) = master
        .process_group_leader()
        .and_then(|pid| u32::try_from(pid).ok())
        .and_then(process_cwd)
    {
        return Some(cwd);
    }

    child_pid.and_then(process_cwd)
}

fn dims_for(width_px: f32, height_px: f32, cell_w: f32, cell_h: f32) -> Dims {
    Dims {
        cols: ((width_px / cell_w).floor() as usize).max(1),
        rows: ((height_px / cell_h).floor() as usize).max(1),
    }
}

/// One live terminal: its grid model + the PTY master (for writes and resize) and current size.
/// The reader thread that feeds the grid is detached; it ends when the PTY closes.
/// A request from a remote connection's auth ladder that needs the user, carrying a reply channel
/// back to the (blocked) connection thread.
enum AuthPrompt {
    HostKey {
        host: String,
        fingerprint: String,
        status: remote::HostKeyStatus,
        reply: std::sync::mpsc::Sender<bool>,
    },
    /// One or more text fields (passphrase, password, keyboard-interactive). `echo` is false for
    /// secrets. The reply is one answer per field, or `None` if cancelled.
    Text {
        title: String,
        fields: Vec<(String, bool)>,
        reply: std::sync::mpsc::Sender<Option<Vec<String>>>,
    },
}

/// `Authenticator` that bridges a connection thread's prompts to the UI thread: it sends an
/// `AuthPrompt` over the event loop and *blocks the connection thread* on a reply channel until the
/// user answers. Safe because each connection runs on its own thread (see `connect_remote`).
struct GuiAuth {
    proxy: EventLoopProxy<UserEvent>,
    /// True while a prompt sent to the UI is awaiting its answer — pauses the connect timeout
    /// (see `Authenticator::prompt_in_flight`) so a dialog left open doesn't abort the connect.
    prompting: std::sync::atomic::AtomicBool,
}

impl remote::Authenticator for GuiAuth {
    fn accept_host_key(
        &self,
        host: &str,
        fingerprint: &str,
        status: remote::HostKeyStatus,
    ) -> bool {
        let (reply, rx) = std::sync::mpsc::channel();
        let ask = AuthPrompt::HostKey {
            host: host.into(),
            fingerprint: fingerprint.into(),
            status,
            reply,
        };
        if self.proxy.send_event(UserEvent::Auth(ask)).is_err() {
            return false;
        }
        self.prompting
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let answer = rx.recv().unwrap_or(false);
        self.prompting
            .store(false, std::sync::atomic::Ordering::Relaxed);
        answer
    }

    fn key_passphrase(&self, path: &str) -> Option<String> {
        self.text_prompt(
            format!("Passphrase for {path}"),
            vec![("Passphrase".into(), false)],
        )
        .map(|mut v| v.pop().unwrap_or_default())
    }

    fn password(&self, user: &str, host: &str) -> Option<String> {
        self.text_prompt(
            format!("Password for {user}@{host}"),
            vec![("Password".into(), false)],
        )
        .map(|mut v| v.pop().unwrap_or_default())
    }

    fn answer(
        &self,
        name: &str,
        instructions: &str,
        prompts: &[remote::PromptInfo],
    ) -> Option<Vec<String>> {
        let title = [name, instructions]
            .iter()
            .find(|s| !s.is_empty())
            .map_or("Authentication", |s| s);
        let fields = prompts.iter().map(|p| (p.prompt.clone(), p.echo)).collect();
        self.text_prompt(title.to_string(), fields)
    }

    fn prompt_in_flight(&self) -> bool {
        self.prompting.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl GuiAuth {
    fn new(proxy: EventLoopProxy<UserEvent>) -> Self {
        Self {
            proxy,
            prompting: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Send a text prompt to the UI and block the connection thread until the user answers.
    fn text_prompt(&self, title: String, fields: Vec<(String, bool)>) -> Option<Vec<String>> {
        let (reply, rx) = std::sync::mpsc::channel();
        let ask = AuthPrompt::Text {
            title,
            fields,
            reply,
        };
        if self.proxy.send_event(UserEvent::Auth(ask)).is_err() {
            return None;
        }
        self.prompting
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let answer = rx.recv().unwrap_or(None);
        self.prompting
            .store(false, std::sync::atomic::Ordering::Relaxed);
        answer
    }
}

/// Identifies one SSH connection (a russh client thread). Frames are tagged with it so the client
/// can route by `(conn, remote_id)` — the daemon's pane ids aren't unique across connections.
type ConnId = u64;

#[derive(Clone, Debug, PartialEq, Eq)]
struct RemoteTarget {
    user: String,
    host: String,
    port: u16,
    command: String,
}

impl RemoteTarget {
    fn label(&self) -> String {
        let user = if self.user.is_empty() {
            String::new()
        } else {
            format!("{}@", self.user)
        };
        if self.port == 22 {
            format!("{user}{}", self.host)
        } else {
            format!("{user}{}:{}", self.host, self.port)
        }
    }
}

/// Per-connection client state: how to talk to it, the next daemon pane id to request, and the
/// map from the daemon's pane ids to local `PaneId`s (they diverge after a reattach).
struct Connection {
    target: RemoteTarget,
    display_name: Option<String>,
    outbound: tokio::sync::mpsc::Sender<potty::proto::Frame>,
    next_remote_id: u64,
    routes: HashMap<u64, PaneId>,
    /// A plain SSH shell (no daemon): can't be detached/reattached, and pushes no layout.
    ephemeral: bool,
    /// True once the attach handshake finished (`Ready` seen). We only push layout updates after
    /// this, so a mid-handshake push can't clobber the daemon's stored layout we're restoring from.
    ready: bool,
    /// Our daemon-assigned client id (`Welcome`), and the current focus owner (`Focus`). Both
    /// start at 0, so against a v1 daemon (no id, no `Focus`) we correctly act as the sole
    /// controller. While `client_id != focus_owner` another attached potty is driving: we mirror
    /// its layout and pane sizes instead of pushing our own, until our next input flips focus.
    client_id: u64,
    focus_owner: u64,
    /// Panes adopted live (another client opened them) but not yet placed into a tab — the
    /// owner's next `LayoutTree` places them. Kept out of `reconcile_terms`' reaping until then.
    adopting: std::collections::HashSet<PaneId>,
    /// Panes adopted during the restore burst (remote_id, local), placed into tabs at `Ready`.
    restore_panes: Vec<(u64, PaneId)>,
    /// The daemon's replayed layout, applied at `Ready`.
    restore_layout: Option<proto::Layout>,
    /// Last layout JSON pushed to the daemon, to avoid redundant sends.
    pushed_layout: Option<String>,
    /// True once this connection has been written to `profiles` after a successful handshake.
    remembered: bool,
}

/// A pane's I/O backend: a local PTY, or a pane on a remote `potty-session` reached over the wire
/// protocol. The renderer and the `Term` grid don't care which — only input and resize differ.
enum Backend {
    Local {
        writer: Box<dyn Write + Send>,
        master: Box<dyn portable_pty::MasterPty + Send>,
        child_pid: Option<u32>,
    },
    Remote {
        /// Which connection this pane belongs to (frames are tagged with it for routing).
        conn: ConnId,
        /// The pane's id in the *daemon's* namespace — used on the wire. Differs from the local
        /// `PaneId` after a reattach, since the daemon owns ids across reconnects.
        remote_id: u64,
        /// Profile display name or host — prefixed onto the tab label so remote tabs are
        /// distinguishable even after the remote shell sets its own title.
        label: String,
        /// Input/resize/close frames go here (to the russh writer task).
        outbound: tokio::sync::mpsc::Sender<potty::proto::Frame>,
        /// Per-pane vte parse state — for a local pane this lives in its reader thread; a remote
        /// pane is fed from the main loop, so it owns its parser here. Boxed: the parser dwarfs
        /// every other field, and `Backend` lives inside each `Terminal`.
        parser: Box<Processor<StdSyncHandler>>,
        /// OSC 133 tap on the same byte stream (exit-status aura); local panes keep theirs in
        /// the reader thread.
        osc: potty::osc133::Scanner,
    },
}

struct Terminal {
    term: SharedTerm,
    backend: Backend,
    dims: Dims,
    /// Current title (OSC 0/2), shown in the tab label and (when focused) the window title.
    title: String,
    /// What `title` resets to (the shell's basename) on OSC ResetTitle.
    default_title: String,
    /// Coalesces wake-ups: the reader sets it and only sends a `Wake` when it was unset, so a
    /// flood of PTY reads can't spam the main loop with one event each. Cleared when handled.
    wake_pending: Arc<AtomicBool>,
    /// Where the shell's OSC 133 marks landed in the grid (for agents running commands).
    marks: Arc<Mutex<share::Marks>>,
}

enum Action {
    SelectTab(usize),
    NewTab,
    /// New tab that is always a local shell, regardless of the focused pane (the tab bar's "+").
    NewLocalTab,
    Split(Split),
    ClosePane,
    CloseTab(usize),
    Focus(PaneId),
    SetRatio(u64, f32),
    SetFontFamily(Option<String>),
    SetFontSize(f32),
    /// Replace the whole color scheme (a Settings preset, or the defaults).
    SetColors(config::Colors),
    ShowSettings,
    ToggleOverview,
    CaptureShortcut(MenuAction),
    ResetShortcut(MenuAction),
    /// Activate an attention-feed entry: focus its pane/window if possible, otherwise clear it.
    ActivateNote(FeedKey, Option<PaneId>),
    /// Dismiss an attention-feed entry.
    DismissNote(FeedKey),
    /// Show or hide the attention-feed overlay (bell toggle / overlay close button).
    ShowFeed(bool),
    /// Dismiss the feed entirely: un-latch the tab bar (so it disappears again with a lone tab).
    /// Triggered by clicking the bell when nothing is waiting.
    DismissFeed,
    /// Answer the current SSH host-key prompt (accept/reject).
    AuthAnswer(bool),
    /// Submit (true) or cancel (false) the current text auth prompt.
    AuthText(bool),
    /// Open / close the "Connect to host…" dialog.
    OpenConnect,
    CloseConnect,
    /// Connect to the given `[user@]host[:port]`.
    Connect(String, String),
    /// Fill the connect dialog from a saved profile/recent by index in `Config::profiles`.
    UseProfile(usize),
    /// Dismiss the connection-error dialog.
    DismissError,
    /// Detach the focused pane's remote session: drop its local tabs/panes and disconnect, but
    /// leave the daemon's shells running so it can be reattached later.
    DetachSession,
    /// Stop a connection attempt still in progress (login, handshake, or session restore).
    CancelConnect(ConnId),
    /// Lend a pane to an agent (or change an existing share's mode). Copies the share ID.
    SharePane(PaneId, share::Mode),
    /// End a pane's share; its ID stops working at once.
    UnsharePane(PaneId),
    CopyShareId(PaneId),
    /// Answer an input waiting in confirm mode: allow or deny.
    ShareDecide(PaneId, u64, bool),
}

/// How long a badge shows agent activity or "copied".
const SHARE_FLASH: Duration = Duration::from_millis(1500);
/// A refused attempt stays up longer: it's the one thing the terminal itself doesn't show.
const SHARE_REFUSED: &str = "Agent tried to type (read-only)";

fn share_flash(what: &str) -> Duration {
    if what == SHARE_REFUSED {
        Duration::from_secs(4)
    } else {
        SHARE_FLASH
    }
}

/// One shared pane, as the chrome draws it.
struct ShareBadge {
    mode: share::Mode,
    /// What the agent just did, or that the ID was just copied: shown briefly in the badge.
    activity: Option<&'static str>,
    /// Inputs waiting for the user (confirm mode), oldest first.
    pending: Vec<share::Pending>,
}

/// Pane-sharing view model handed to `build_ui`, plus what it reports back.
#[derive(Default)]
struct ShareUi {
    badges: HashMap<PaneId, ShareBadge>,
    /// Repaint after this long to clear a transient badge message.
    repaint_in: Option<Duration>,
    /// The pointer is over a badge (keeps clicks from reaching the terminal underneath).
    pointer_over: bool,
}

/// Display data for the active auth prompt, handed to the chrome (the reply channel stays in
/// `App::auth_prompts`; text answers come back via `App::auth_inputs`).
enum AuthView {
    HostKey {
        host: String,
        fingerprint: String,
        status: remote::HostKeyStatus,
    },
    Text {
        title: String,
        fields: Vec<(String, bool)>,
    },
}

/// Internal attention-feed key. `instance` matters because pane ids and synthesized fallback
/// session ids are process-local.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FeedKey {
    instance: Option<String>,
    host: String,
    session: String,
}

impl FeedKey {
    fn from_note(note: &feed::Note) -> Self {
        Self {
            instance: note.instance.clone(),
            host: note.host.clone(),
            session: note.session.clone(),
        }
    }
}

/// A session currently waiting for the user, as tracked by the attention feed. Keyed in `App`
/// by `FeedKey`; a `raise` note inserts/refreshes it, a `clear` (or the user landing on its pane)
/// removes it.
struct Pending {
    tool: feed::Tool,
    message: String,
    host: String,
    cwd: String,
    /// The owning potty pane, for exact jump-to-focus (local sessions only).
    pane: Option<PaneId>,
    zellij: Option<feed::ZellijLoc>,
    /// Remote daemon that owns this note, if it came from `potty-session`. Used so manual dismiss
    /// and "jump to stale pane" can clear the daemon's persisted pending-note store too.
    remote_origin: Option<RemoteNoteOrigin>,
    /// When it was last raised — drives newest-first ordering and the age label.
    since: Instant,
}

#[derive(Clone)]
struct RemoteNoteOrigin {
    conn: ConnId,
    note: feed::Note,
}

/// A flattened, display-ready attention-feed row handed to the chrome.
struct FeedItem {
    key: FeedKey,
    tool: feed::Tool,
    /// Pre-formatted "where": host (if remote) + cwd basename + Zellij hint.
    label: String,
    message: String,
    /// Pre-formatted age, e.g. "12s", "4m", "2h".
    age: String,
    pane: Option<PaneId>,
    can_activate: bool,
}

struct ConnectProfileView {
    index: usize,
    label: String,
    detail: String,
    use_potty_session: bool,
}

struct ConnectProgress {
    target: RemoteTarget,
    label: String,
    detail: String,
    started: Instant,
    /// Set by the Cancel button; the connection thread stops at its next step.
    cancel: Arc<AtomicBool>,
}

struct ConnectProgressView {
    conn: ConnId,
    label: String,
    detail: String,
    elapsed: Duration,
}

/// Apply a workspace (tab/pane) action. Font actions are routed separately (they touch App).
fn apply(ws: &mut Workspace, action: Action) {
    match action {
        Action::SelectTab(i) => ws.active = i.min(ws.tabs.len() - 1),
        Action::NewTab | Action::NewLocalTab => ws.new_tab(),
        Action::Split(s) => ws.split(s),
        Action::ClosePane => ws.close_focused(),
        Action::CloseTab(i) => ws.close_tab(i),
        Action::Focus(id) => ws.focus(id),
        Action::SetRatio(id, ratio) => ws.set_ratio(id, ratio),
        // Handled in the redraw action loop (they touch App, not just the workspace).
        Action::SetFontFamily(_)
        | Action::SetFontSize(_)
        | Action::SetColors(_)
        | Action::ShowSettings
        | Action::ToggleOverview
        | Action::CaptureShortcut(_)
        | Action::ResetShortcut(_)
        | Action::ActivateNote(..)
        | Action::DismissNote(_)
        | Action::ShowFeed(_)
        | Action::DismissFeed
        | Action::AuthAnswer(_)
        | Action::AuthText(_)
        | Action::OpenConnect
        | Action::CloseConnect
        | Action::Connect(..)
        | Action::UseProfile(_)
        | Action::DismissError
        | Action::DetachSession
        | Action::CancelConnect(_)
        | Action::SharePane(..)
        | Action::UnsharePane(_)
        | Action::CopyShareId(_)
        | Action::ShareDecide(..) => {}
    }
}

/// The xterm modifier parameter for a key event: `1 + Shift(1) + Alt(2) + Ctrl(4)`. `1` means no
/// modifiers; anything `> 1` selects the modified key-encoding form.
fn xterm_modifier(shift: bool, alt: bool, ctrl: bool) -> u8 {
    1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl)
}

fn macos_control_click(button: MouseButton, control: bool) -> bool {
    cfg!(target_os = "macos") && matches!(button, MouseButton::Left) && control
}

/// macOS pane context clicks use Potty's deferred popup path. They must be withheld from egui's
/// native context-menu handling, otherwise one physical right-click opens the same popup through
/// both paths in the same frame.
fn macos_pane_context_click(button: MouseButton, control: bool) -> bool {
    cfg!(target_os = "macos")
        && (matches!(button, MouseButton::Right) || macos_control_click(button, control))
}

fn terminal_mouse_claims_context_click(button: MouseButton, report: bool, shift: bool) -> bool {
    matches!(button, MouseButton::Right) && report && !shift
}

/// Encode a cursor key (`final_byte` = `A`/`B`/`C`/`D`/`H`/`F`). With a modifier held, xterm always
/// uses the CSI form `ESC [ 1 ; <mod> <final>` regardless of DECCKM; unmodified it honours
/// application-cursor mode (`ESC O <final>` vs `ESC [ <final>`).
fn cursor_key(final_byte: u8, modifier: u8, app_cursor: bool) -> Vec<u8> {
    if modifier > 1 {
        format!("\x1b[1;{modifier}{}", final_byte as char).into_bytes()
    } else if app_cursor {
        vec![0x1b, b'O', final_byte]
    } else {
        vec![0x1b, b'[', final_byte]
    }
}

/// Encode a CSI-tilde editing key (`ESC [ <code> ~`, or `ESC [ <code> ; <mod> ~` when modified) —
/// Insert/Delete/PageUp/PageDown, plus F5-F12.
fn csi_tilde(code: u8, modifier: u8) -> Vec<u8> {
    if modifier > 1 {
        format!("\x1b[{code};{modifier}~").into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    }
}

/// F1-F4 share the cursor keys' shape: `ESC O P..S` bare, `ESC [ 1 ; <mod> P..S` once a modifier
/// is held. (F5-F12 use `csi_tilde` instead.)
fn fn_key(final_byte: u8, modifier: u8) -> Vec<u8> {
    cursor_key(final_byte, modifier, true)
}

/// Whether Alt counts as a modifier for this keypress. Windows reports AltGr as Ctrl+Alt, so on a
/// German layout the symbols `@ { [ ] } | ~` and the euro sign are indistinguishable from a real
/// Ctrl+Alt chord by modifier state alone. We resolve that in favour of the layout: with both down
/// the keypress is AltGr, and Alt is dropped rather than corrupting the character.
fn alt_modifier(ctrl: bool, alt: bool) -> bool {
    alt && !(cfg!(target_os = "windows") && ctrl)
}

/// Whether Alt should additionally be sent as a meta (ESC) prefix on keys that have no modifier
/// parameter of their own. Not on macOS, where Option is a compose key: `Option-e e` types `e`
/// with an acute accent, and prefixing that with ESC would make accented input unreachable.
fn alt_is_meta(alt: bool) -> bool {
    alt && !cfg!(target_os = "macos")
}

/// xterm's meta form: a key with no modifier parameter of its own carries Alt as an ESC prefix --
/// `Alt-x` is `ESC x`, `Alt-Enter` is `ESC CR`. A key already encoded as a CSI/SS3 sequence carries
/// Alt in that sequence's modifier parameter instead and must not gain a second ESC.
fn meta_prefixed(mut out: Vec<u8>, meta: bool) -> Vec<u8> {
    let escape_sequence = out.len() > 1 && out[0] == 0x1b;
    if meta && !out.is_empty() && !escape_sequence {
        out.insert(0, 0x1b);
    }
    out
}

// ---------------------------------------------------------------------------
// egui chrome
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuAction {
    NewTab,
    SplitRight,
    SplitDown,
    ClosePane,
    Connect,
    DetachSession,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsPage {
    Font,
    Colors,
    Hotkeys,
}

#[derive(Clone, PartialEq, Eq)]
struct ShortcutBinding {
    key: String,
    shift: bool,
}

struct ShortcutDef {
    action: MenuAction,
    label: &'static str,
    default_key: &'static str,
    default_shift: bool,
}

// On macOS the modifier is Cmd, which the shell doesn't see, so the defaults follow iTerm2
// (Cmd+D / Cmd+Shift+D splits, Cmd+W close). Everywhere else the modifier is Ctrl, and every
// plain Ctrl+letter shadows a control character the shell owns (Ctrl+D = EOF, Ctrl+W =
// delete-word, Ctrl+K = kill-line, Ctrl+S = XOFF), so — like GNOME Terminal, Konsole and
// Kitty — every letter shortcut takes Shift.
const MAC: bool = cfg!(target_os = "macos");

const SHORTCUTS: &[ShortcutDef] = &[
    ShortcutDef {
        action: MenuAction::NewTab,
        label: "New tab",
        default_key: "T",
        default_shift: !MAC,
    },
    ShortcutDef {
        action: MenuAction::SplitRight,
        label: "Split right",
        default_key: if MAC { "D" } else { "R" },
        default_shift: !MAC,
    },
    ShortcutDef {
        action: MenuAction::SplitDown,
        label: "Split down",
        default_key: "D",
        default_shift: true,
    },
    ShortcutDef {
        action: MenuAction::ClosePane,
        label: "Close pane",
        default_key: "W",
        default_shift: !MAC,
    },
    ShortcutDef {
        action: MenuAction::Connect,
        label: "Connect to host",
        default_key: "K",
        default_shift: !MAC,
    },
    ShortcutDef {
        action: MenuAction::DetachSession,
        label: "Detach session",
        // Cmd+Shift+W on macOS; X elsewhere because Ctrl+Shift+W is taken by Close pane.
        default_key: if MAC { "W" } else { "X" },
        default_shift: true,
    },
    ShortcutDef {
        action: MenuAction::Settings,
        label: "Settings",
        default_key: ",",
        default_shift: false,
    },
];

fn modkey_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    }
}

fn shortcut_for(action: MenuAction) -> &'static ShortcutDef {
    SHORTCUTS
        .iter()
        .find(|s| s.action == action)
        .expect("menu action has a shortcut")
}

fn action_id(action: MenuAction) -> &'static str {
    match action {
        MenuAction::NewTab => "new_tab",
        MenuAction::SplitRight => "split_right",
        MenuAction::SplitDown => "split_down",
        MenuAction::ClosePane => "close_pane",
        MenuAction::Connect => "connect",
        MenuAction::DetachSession => "detach_session",
        MenuAction::Settings => "settings",
    }
}

fn default_binding(action: MenuAction) -> ShortcutBinding {
    let shortcut = shortcut_for(action);
    ShortcutBinding {
        key: shortcut.default_key.to_string(),
        shift: shortcut.default_shift,
    }
}

fn parse_binding(s: &str) -> Option<ShortcutBinding> {
    let mut has_mod = false;
    let mut shift = false;
    let mut key = None;
    for part in s.split('+') {
        let part = part.trim();
        match part.to_ascii_lowercase().as_str() {
            "mod" | "cmd" | "command" | "ctrl" | "control" => has_mod = true,
            "shift" => shift = true,
            "" => {}
            _ => key = Some(part.to_ascii_uppercase()),
        }
    }
    let key = key?;
    (has_mod && !key.is_empty()).then_some(ShortcutBinding { key, shift })
}

fn binding_from_config(cfg: &Config, action: MenuAction) -> ShortcutBinding {
    cfg.hotkeys
        .get(action_id(action))
        .and_then(|s| parse_binding(s))
        .unwrap_or_else(|| default_binding(action))
}

fn shortcut_hint(binding: &ShortcutBinding) -> String {
    if binding.shift {
        format!("{}+Shift+{}", modkey_name(), binding.key)
    } else {
        format!("{}+{}", modkey_name(), binding.key)
    }
}

fn char_key(ev: &KeyEvent) -> Option<String> {
    match &ev.logical_key {
        Key::Character(s) => Some(s.to_lowercase()),
        _ => None,
    }
}

/// Shorten a title for a tab label, with an ellipsis when it overflows.
fn elide(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// "Where" label for a feed row: host (only when remote) + cwd basename + Zellij session hint.
fn feed_label(host: &str, cwd: &str, zellij: Option<&feed::ZellijLoc>) -> String {
    let dir = cwd
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(cwd);
    let mut s = if host.is_empty() || host == "localhost" {
        dir.to_string()
    } else {
        format!("{host}:{dir}")
    };
    if let Some(sess) = zellij
        .and_then(|z| z.session.as_deref())
        .filter(|s| !s.is_empty())
    {
        s.push_str(&format!(" · zellij:{sess}"));
    }
    s
}

/// Parse a connect-dialog target `[user@]host[:port]` into (user, host, port). Missing user
/// defaults to `$USER`; missing port to 22.
fn parse_host(input: &str) -> (String, String, u16) {
    let input = input.trim();
    if input.starts_with("tsh ") {
        return (String::new(), input.to_string(), 22);
    }
    let (user, rest) = match input.split_once('@') {
        Some((u, r)) => (u.to_string(), r),
        None => (default_user(), input),
    };
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().unwrap_or(22)),
        None => (rest.to_string(), 22),
    };
    (user, host, port)
}

fn profile_target(profile: &ConnectionProfile) -> String {
    let user = if profile.user.is_empty() {
        String::new()
    } else {
        format!("{}@", profile.user)
    };
    if profile.port == 22 {
        format!("{user}{}", profile.host)
    } else {
        format!("{user}{}:{}", profile.host, profile.port)
    }
}

fn clean_profile_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn terminal_should_receive_ime_commit(
    has_terms: bool,
    text_input_active: bool,
    egui_consumed: bool,
) -> bool {
    has_terms && !text_input_active && !egui_consumed
}

/// Some Wayland compositors send ordinary key text as a bare `Ime::Commit` once text input is
/// enabled, without a preceding `Ime::Preedit`. `egui-winit` deliberately does not enable its
/// Linux composition state for `Ime::Enabled` alone, so its stored IME cursor stops advancing and
/// a `TextEdit` discards every commit after the first. Feed bare Linux commits to egui as ordinary
/// text; commits belonging to a real composition keep the normal IME path so the preedit text is
/// replaced rather than duplicated.
fn ime_commit_needs_text_fallback(text_input_active: bool, had_preedit: bool) -> bool {
    cfg!(target_os = "linux") && text_input_active && !had_preedit
}

/// Terminals that belong to neither the current workspace nor an in-progress restore can be
/// removed. Restored panes are deliberately wired before `Ready` and only placed into tabs when
/// the restore burst finishes, so treating them as stale in that interval would close them on the
/// daemon during an unrelated redraw (the connection-progress spinner is enough to trigger one).
fn stale_terminal_ids(
    terminal_ids: impl IntoIterator<Item = PaneId>,
    workspace_live: &[PaneId],
    restoring: &std::collections::HashSet<PaneId>,
) -> Vec<PaneId> {
    terminal_ids
        .into_iter()
        .filter(|id| !workspace_live.contains(id) && !restoring.contains(id))
        .collect()
}

fn unix_secs() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn default_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default()
}

/// The common identity files under `~/.ssh` that exist — tried after the agent.
fn default_keys() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return Vec::new();
    };
    let ssh = PathBuf::from(home).join(".ssh");
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .iter()
        .map(|n| ssh.join(n))
        .filter(|p| p.exists())
        .collect()
}

/// Compact age label: seconds under a minute, then minutes, then hours.
fn human_age(d: Duration) -> String {
    let secs = d.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h", secs / 3600)
    }
}

fn rgb(r: u8, g: u8, b: u8) -> egui::Color32 {
    egui::Color32::from_rgb(r, g, b)
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(r, g, b, a)
}

fn chrome_bg() -> egui::Color32 {
    rgb(18, 20, 24)
}

fn chrome_surface() -> egui::Color32 {
    rgb(27, 30, 36)
}

fn chrome_surface_2() -> egui::Color32 {
    rgb(37, 41, 49)
}

fn chrome_hover() -> egui::Color32 {
    rgb(45, 52, 62)
}

fn chrome_stroke() -> egui::Stroke {
    egui::Stroke::new(1.0, rgba(142, 155, 176, 90))
}

fn chrome_text() -> egui::Color32 {
    rgb(226, 232, 240)
}

fn chrome_muted() -> egui::Color32 {
    rgb(148, 163, 184)
}

fn chrome_accent() -> egui::Color32 {
    rgb(34, 244, 255)
}

fn chrome_magenta() -> egui::Color32 {
    rgb(214, 93, 255)
}

fn chrome_blue() -> egui::Color32 {
    rgb(125, 167, 255)
}

fn chrome_warn() -> egui::Color32 {
    rgb(255, 184, 108)
}

fn chrome_error() -> egui::Color32 {
    rgb(255, 104, 120)
}

fn chrome_shadow() -> egui::Shadow {
    egui::Shadow {
        offset: [0, 12],
        blur: 28,
        spread: 0,
        color: egui::Color32::from_black_alpha(140),
    }
}

fn popup_frame() -> egui::Frame {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(12, 10))
        .fill(chrome_surface())
        .stroke(chrome_stroke())
        .corner_radius(egui::CornerRadius::same(8))
        .shadow(chrome_shadow())
}

fn dialog_frame() -> egui::Frame {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(16, 14))
        .fill(chrome_surface())
        .stroke(chrome_stroke())
        .corner_radius(egui::CornerRadius::same(8))
        .shadow(chrome_shadow())
}

fn tabbar_frame() -> egui::Frame {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 4))
        .fill(rgba(16, 18, 22, 245))
        .stroke(egui::Stroke::new(1.0, rgba(142, 155, 176, 40)))
}

fn inset_frame() -> egui::Frame {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(9, 7))
        .fill(chrome_bg())
        .stroke(egui::Stroke::new(1.0, rgba(142, 155, 176, 55)))
        .corner_radius(egui::CornerRadius::same(6))
}

fn warning_frame() -> egui::Frame {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(9, 7))
        .fill(rgba(255, 104, 120, 26))
        .stroke(egui::Stroke::new(1.0, rgba(255, 104, 120, 120)))
        .corner_radius(egui::CornerRadius::same(6))
}

/// egui ships its UI font in one light weight only. This is the same font, heavier; for what it
/// lacks it falls back on the same fonts. Its license is in `assets/fonts/UFL.txt`.
const TITLE_FONT: &[u8] = include_bytes!("../assets/fonts/Ubuntu-Medium.ttf");

fn title_family() -> egui::FontFamily {
    egui::FontFamily::Name("title".into())
}

/// Make `title_family` usable in this context, once. Must run before the pass that uses it.
fn install_fonts(ctx: &egui::Context) {
    let id = egui::Id::new("potty-fonts-installed");
    if ctx.data(|data| data.get_temp::<bool>(id)).unwrap_or(false) {
        return;
    }
    ctx.data_mut(|data| data.insert_temp(id, true));
    let mut fonts = egui::FontDefinitions::default();
    let name = "Ubuntu-Medium".to_owned();
    fonts.font_data.insert(
        name.clone(),
        std::sync::Arc::new(egui::FontData::from_static(TITLE_FONT)),
    );
    let mut family = vec![name];
    family.extend(fonts.families[&egui::FontFamily::Proportional].clone());
    fonts.families.insert(title_family(), family);
    ctx.set_fonts(fonts);
}

fn apply_chrome_style(ctx: &egui::Context, ui_size: f32) {
    install_fonts(ctx);
    ctx.global_style_mut(|style| {
        for st in [egui::TextStyle::Body, egui::TextStyle::Button] {
            if let Some(f) = style.text_styles.get_mut(&st) {
                f.size = ui_size;
            }
        }
        if let Some(f) = style.text_styles.get_mut(&egui::TextStyle::Heading) {
            f.size = (ui_size + 2.0).max(14.0);
        }

        style.spacing.window_margin = egui::Margin::symmetric(16, 14);
        style.spacing.menu_margin = egui::Margin::symmetric(10, 8);
        style.spacing.item_spacing = egui::vec2(8.0, 7.0);
        style.spacing.button_padding = egui::vec2(9.0, 4.0);
        style.spacing.interact_size = egui::vec2(44.0, 24.0);
        style.spacing.text_edit_width = 260.0;
        style.spacing.menu_width = 240.0;

        let visuals = &mut style.visuals;
        visuals.dark_mode = true;
        visuals.override_text_color = None;
        visuals.weak_text_alpha = 0.72;
        visuals.weak_text_color = Some(chrome_muted());
        visuals.hyperlink_color = chrome_blue();
        visuals.faint_bg_color = rgba(125, 167, 255, 18);
        visuals.extreme_bg_color = chrome_bg();
        visuals.text_edit_bg_color = Some(chrome_bg());
        visuals.code_bg_color = rgb(15, 18, 22);
        visuals.warn_fg_color = chrome_warn();
        visuals.error_fg_color = chrome_error();
        visuals.window_corner_radius = egui::CornerRadius::same(8);
        visuals.window_shadow = chrome_shadow();
        visuals.window_fill = chrome_surface();
        visuals.window_stroke = chrome_stroke();
        visuals.menu_corner_radius = egui::CornerRadius::same(8);
        visuals.panel_fill = rgb(13, 15, 18);
        visuals.popup_shadow = chrome_shadow();
        visuals.selection.bg_fill = rgba(34, 244, 255, 72);
        visuals.selection.stroke = egui::Stroke::new(1.0, chrome_text());
        visuals.text_cursor.stroke = egui::Stroke::new(1.4, chrome_accent());
        visuals.button_frame = true;

        visuals.widgets.noninteractive.bg_fill = chrome_surface();
        visuals.widgets.noninteractive.weak_bg_fill = chrome_surface_2();
        visuals.widgets.noninteractive.bg_stroke = chrome_stroke();
        visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, chrome_text());
        visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(6);

        visuals.widgets.inactive.bg_fill = chrome_surface_2();
        visuals.widgets.inactive.weak_bg_fill = rgba(125, 167, 255, 18);
        visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, rgba(142, 155, 176, 70));
        visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, chrome_text());
        visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);

        visuals.widgets.hovered.bg_fill = chrome_hover();
        visuals.widgets.hovered.weak_bg_fill = rgba(34, 244, 255, 34);
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, rgba(34, 244, 255, 150));
        visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, chrome_text());
        visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);

        visuals.widgets.active.bg_fill = rgba(34, 244, 255, 58);
        visuals.widgets.active.weak_bg_fill = rgba(214, 93, 255, 42);
        visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, chrome_accent());
        visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0, chrome_text());
        visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);

        visuals.widgets.open = visuals.widgets.hovered;
    });
}

fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.add_space(3.0);
    ui.label(
        egui::RichText::new(text)
            .small()
            .strong()
            .color(chrome_muted()),
    );
}

fn dialog_caption(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).color(chrome_muted()));
}

fn dialog_header(ui: &mut egui::Ui, title: &str, close_hover: Option<&str>) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(title)
                .strong()
                .color(chrome_text())
                .size((ui.text_style_height(&egui::TextStyle::Body) + 1.0).max(14.0)),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(hover) = close_hover {
                close = icon_button(ui, "x", hover).clicked();
            }
        });
    });
    ui.add_space(2.0);
    close
}

fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(text).strong().color(rgb(7, 22, 19)))
            .fill(chrome_accent())
            .stroke(egui::Stroke::new(1.0, rgba(207, 250, 244, 120)))
            .corner_radius(egui::CornerRadius::same(6))
            .min_size(egui::vec2(84.0, 28.0)),
    )
}

fn secondary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(text)
            .fill(chrome_surface_2())
            .stroke(chrome_stroke())
            .corner_radius(egui::CornerRadius::same(6))
            .min_size(egui::vec2(78.0, 28.0)),
    )
}

fn stepper_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(text)
            .fill(chrome_bg())
            .stroke(chrome_stroke())
            .corner_radius(egui::CornerRadius::same(5))
            .min_size(egui::vec2(30.0, 26.0)),
    )
}

fn icon_button(ui: &mut egui::Ui, text: &str, hover: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(text).strong())
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE)
            .corner_radius(egui::CornerRadius::same(6))
            .min_size(egui::vec2(24.0, 24.0)),
    )
    .on_hover_text(hover)
}

fn paint_overview_icon(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    let rect = egui::Rect::from_center_size(center, egui::vec2(16.0, 16.0));
    let stroke = egui::Stroke::new(1.5, color);
    painter.rect_stroke(rect, 2, stroke, egui::StrokeKind::Inside);
    painter.line_segment(
        [
            rect.left_top() + egui::vec2(5.0, 0.0),
            rect.left_bottom() + egui::vec2(5.0, 0.0),
        ],
        stroke,
    );
    for y in [5.0, 8.0, 11.0] {
        painter.line_segment(
            [
                rect.left_top() + egui::vec2(8.0, y),
                rect.left_top() + egui::vec2(12.5, y),
            ],
            stroke,
        );
    }
}

fn overview_button(ui: &mut egui::Ui, open: bool) -> egui::Response {
    let response = ui.add_sized(
        egui::vec2(24.0, 24.0),
        egui::Button::new("")
            .selected(open)
            .corner_radius(egui::CornerRadius::same(6)),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Button,
            ui.is_enabled(),
            open,
            "Toggle session overview",
        )
    });
    if ui.is_rect_visible(response.rect) {
        paint_overview_icon(
            ui.painter(),
            response.rect.center(),
            if open { chrome_accent() } else { chrome_text() },
        );
    }
    response.on_hover_text("Toggle session overview")
}

fn chrome_text_edit<'a>(text: &'a mut String, hint: &'static str) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(text)
        .hint_text(hint)
        .desired_width(f32::INFINITY)
        .margin(egui::Margin::symmetric(8, 5))
}

fn menu_item(ui: &mut egui::Ui, icon: &str, label: &str, hint: Option<&str>) -> egui::Response {
    let width = ui.available_width().clamp(220.0, 240.0);
    let height = 28.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());

    if ui.is_rect_visible(rect) {
        let fill = if response.hovered() {
            chrome_hover()
        } else {
            egui::Color32::TRANSPARENT
        };
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(6), fill);
        let icon_color = if response.hovered() {
            chrome_magenta()
        } else {
            chrome_accent()
        };
        if icon == "[]" {
            paint_overview_icon(
                ui.painter(),
                rect.left_center() + egui::vec2(17.0, 0.0),
                icon_color,
            );
        } else {
            ui.painter().text(
                rect.left_center() + egui::vec2(9.0, 0.0),
                egui::Align2::LEFT_CENTER,
                icon,
                egui::FontId::monospace(12.0),
                icon_color,
            );
        }
        ui.painter().text(
            rect.left_center() + egui::vec2(42.0, 0.0),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(ui.text_style_height(&egui::TextStyle::Button) - 1.0),
            chrome_text(),
        );
        if let Some(hint) = hint {
            ui.painter().text(
                rect.right_center() - egui::vec2(10.0, 0.0),
                egui::Align2::RIGHT_CENTER,
                hint,
                egui::FontId::proportional(ui.text_style_height(&egui::TextStyle::Small)),
                chrome_muted(),
            );
        }
    }

    response
}

fn profile_row(ui: &mut egui::Ui, profile: &ConnectProfileView) -> egui::Response {
    let width = ui.available_width().max(300.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 48.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if response.hovered() {
            chrome_hover()
        } else {
            chrome_bg()
        };
        ui.painter().rect(
            rect,
            egui::CornerRadius::same(7),
            fill,
            egui::Stroke::new(1.0, rgba(142, 155, 176, 60)),
            egui::StrokeKind::Inside,
        );
        let mode = if profile.use_potty_session {
            "session"
        } else {
            "plain"
        };
        ui.painter().text(
            rect.left_top() + egui::vec2(10.0, 9.0),
            egui::Align2::LEFT_TOP,
            elide(&profile.label, 30),
            egui::FontId::proportional(ui.text_style_height(&egui::TextStyle::Button)),
            chrome_text(),
        );
        ui.painter().text(
            rect.right_top() + egui::vec2(-10.0, 9.0),
            egui::Align2::RIGHT_TOP,
            mode,
            egui::FontId::proportional(ui.text_style_height(&egui::TextStyle::Small)),
            if profile.use_potty_session {
                chrome_accent()
            } else {
                chrome_muted()
            },
        );
        ui.painter().text(
            rect.left_bottom() + egui::vec2(10.0, -9.0),
            egui::Align2::LEFT_BOTTOM,
            elide(&profile.detail, 48),
            egui::FontId::proportional(ui.text_style_height(&egui::TextStyle::Small)),
            chrome_muted(),
        );
    }
    response
}

/// A full-width attention-feed card. The card itself jumps to the pane; the dismiss target is a
/// separate, later interaction so its click cannot leak through and activate the card beneath it.
fn feed_row(ui: &mut egui::Ui, item: &FeedItem) -> (bool, bool) {
    let can_jump = item.can_activate;
    let width = ui.available_width().max(300.0);
    let height = if item.message.is_empty() { 44.0 } else { 62.0 };
    let (rect, card) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());

    let dismiss_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 18.0, rect.center().y),
        egui::vec2(26.0, 26.0),
    );
    let dismiss = ui
        .interact(
            dismiss_rect,
            egui::Id::new(("feed-dismiss", &item.key)),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Dismiss");
    let card = if can_jump {
        card.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Jump to this pane")
    } else {
        card
    };

    if ui.is_rect_visible(rect) {
        let hovered = can_jump && card.hovered();
        ui.painter().rect(
            rect,
            egui::CornerRadius::same(7),
            if hovered { chrome_hover() } else { chrome_bg() },
            if hovered {
                egui::Stroke::new(1.0, rgba(34, 244, 255, 145))
            } else {
                egui::Stroke::new(1.0, rgba(142, 155, 176, 60))
            },
            egui::StrokeKind::Inside,
        );
        if dismiss.hovered() {
            ui.painter().rect_filled(
                dismiss_rect,
                egui::CornerRadius::same(6),
                rgba(255, 104, 120, 34),
            );
        }
        ui.painter().text(
            dismiss_rect.center(),
            egui::Align2::CENTER_CENTER,
            "×",
            egui::FontId::proportional(ui.text_style_height(&egui::TextStyle::Button)),
            if dismiss.hovered() {
                chrome_error()
            } else {
                chrome_muted()
            },
        );

        let tool = match item.tool {
            feed::Tool::Claude => "claude",
            feed::Tool::Codex => "codex",
            feed::Tool::Other => "tool",
        };
        let head = format!("{tool} · {} · {}", item.label, item.age);
        let text_left = rect.left() + 38.0;
        ui.painter().text(
            egui::pos2(text_left, rect.top() + 10.0),
            egui::Align2::LEFT_TOP,
            elide(&head, 48),
            egui::FontId::proportional(ui.text_style_height(&egui::TextStyle::Button)),
            chrome_text(),
        );
        if !item.message.is_empty() {
            ui.painter().text(
                egui::pos2(text_left, rect.bottom() - 10.0),
                egui::Align2::LEFT_BOTTOM,
                elide(&item.message, 56),
                egui::FontId::proportional(ui.text_style_height(&egui::TextStyle::Small)),
                chrome_muted(),
            );
        }
    }

    let dismiss_clicked = dismiss.clicked();
    (
        can_jump && card.clicked() && !dismiss_clicked,
        dismiss_clicked,
    )
}

/// The one pane/tab menu, used by both the ☰ button (`for_pane` = None → acts on the focused
/// pane) and a pane's right-click context menu (`for_pane` = that pane). Being the single menu
/// means hiding the tab bar still gives full access via right-click. Font controls live in a
/// separate window (opened from here) rather than cluttering the menu.
///
/// NOTE: egui 0.34 is mid-migration to `ui.close`; `ui.close_menu` is deprecated-but-working.
#[allow(deprecated)]
fn full_menu(
    ui: &mut egui::Ui,
    actions: &mut Vec<Action>,
    cfg: &Config,
    for_pane: Option<PaneId>,
    can_detach: bool,
    overview_enabled: bool,
    share_target: (PaneId, Option<share::Mode>),
) {
    ui.set_min_width(228.0);
    ui.style_mut().interaction.selectable_labels = false;
    let focus = |actions: &mut Vec<Action>| {
        if let Some(id) = for_pane {
            actions.push(Action::Focus(id));
        }
    };
    let new_tab = shortcut_hint(&binding_from_config(cfg, MenuAction::NewTab));
    if menu_item(ui, "+", "New tab", Some(&new_tab)).clicked() {
        actions.push(Action::NewTab);
        ui.close_menu();
    }
    let split_right = shortcut_hint(&binding_from_config(cfg, MenuAction::SplitRight));
    if menu_item(ui, ">", "Split right", Some(&split_right)).clicked() {
        focus(actions);
        actions.push(Action::Split(Split::Cols));
        ui.close_menu();
    }
    let split_down = shortcut_hint(&binding_from_config(cfg, MenuAction::SplitDown));
    if menu_item(ui, "v", "Split down", Some(&split_down)).clicked() {
        focus(actions);
        actions.push(Action::Split(Split::Rows));
        ui.close_menu();
    }
    let close_pane = shortcut_hint(&binding_from_config(cfg, MenuAction::ClosePane));
    if menu_item(ui, "x", "Close pane", Some(&close_pane)).clicked() {
        focus(actions);
        actions.push(Action::ClosePane);
        ui.close_menu();
    }
    ui.separator();
    section_label(ui, "SSH");
    let connect = shortcut_hint(&binding_from_config(cfg, MenuAction::Connect));
    if menu_item(ui, "ssh", "Connect to host...", Some(&connect)).clicked() {
        actions.push(Action::OpenConnect);
        ui.close_menu();
    }
    // Only for a persistent (potty-session) remote pane: leave the session running and disconnect.
    let detach = shortcut_hint(&binding_from_config(cfg, MenuAction::DetachSession));
    if can_detach
        && menu_item(ui, "dt", "Detach session", Some(&detach))
            .on_hover_text("Disconnect but keep the remote shells running, to reattach later")
            .clicked()
    {
        focus(actions);
        actions.push(Action::DetachSession);
        ui.close_menu();
    }
    ui.separator();
    section_label(ui, "Agent");
    let (share_pane, shared) = share_target;
    if shared.is_some() {
        if menu_item(ui, "id", "Copy share ID", None).clicked() {
            actions.push(Action::CopyShareId(share_pane));
            ui.close_menu();
        }
        if menu_item(ui, "x", "Stop sharing", None).clicked() {
            actions.push(Action::UnsharePane(share_pane));
            ui.close_menu();
        }
    } else {
        if menu_item(ui, "ai", "Share with agent", None)
            .on_hover_text("Let an agent read and type in this pane. Copies a share ID to paste into the agent; the pane's badge can make it read-only.")
            .clicked()
        {
            actions.push(Action::SharePane(share_pane, share::Mode::CanType));
            ui.close_menu();
        }
    }
    ui.separator();
    section_label(ui, "View");
    if overview_enabled && menu_item(ui, "[]", "Sessions", None).clicked() {
        actions.push(Action::ToggleOverview);
        ui.close_menu();
    }
    let settings = shortcut_hint(&binding_from_config(cfg, MenuAction::Settings));
    if menu_item(ui, "Aa", "Settings...", Some(&settings)).clicked() {
        actions.push(Action::ShowSettings);
        ui.close_menu();
    }
}

/// The badge on a shared pane's top-right corner: who has it and in which mode, compact until
/// hovered, then with mode toggle, copy, and stop. Returns whether the pointer is over it.
fn share_badge(
    ctx: &egui::Context,
    pane: PaneId,
    rect: egui::Rect,
    badge: &ShareBadge,
    actions: &mut Vec<Action>,
) -> bool {
    let id = egui::Id::new(("share-badge", pane));
    let expanded = ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let r = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::RIGHT_TOP)
        .fixed_pos(rect.right_top() + egui::vec2(-8.0, 6.0))
        .show(ctx, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(8, 3))
                .fill(chrome_surface())
                .stroke(egui::Stroke::new(1.0, chrome_warn()))
                .corner_radius(egui::CornerRadius::same(10))
                .show(ui, |ui| {
                    ui.style_mut().interaction.selectable_labels = false;
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.horizontal(|ui| {
                        let status = match badge.activity {
                            Some(a) => format!("● {a}"),
                            None => format!("● Agent · {}", badge.mode.label()),
                        };
                        let color = if badge.activity == Some(SHARE_REFUSED) {
                            chrome_error()
                        } else {
                            chrome_warn()
                        };
                        ui.label(egui::RichText::new(status).color(color).strong());
                        if !expanded {
                            return;
                        }
                        for (mode, hint) in [
                            (share::Mode::ReadOnly, "The agent can look, not type"),
                            (share::Mode::Confirm, "Allow each input here first"),
                            (share::Mode::CanType, "The agent types freely"),
                        ] {
                            if ui
                                .selectable_label(
                                    badge.mode == mode,
                                    egui::RichText::new(mode.label()).small(),
                                )
                                .on_hover_text(hint)
                                .clicked()
                                && badge.mode != mode
                            {
                                actions.push(Action::SharePane(pane, mode));
                            }
                        }
                        if ui
                            .small_button("Copy ID")
                            .on_hover_text("Paste this ID into the agent's prompt")
                            .clicked()
                        {
                            actions.push(Action::CopyShareId(pane));
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text("Stop sharing: the ID stops working at once")
                            .clicked()
                        {
                            actions.push(Action::UnsharePane(pane));
                        }
                    });
                    // A waiting input shows whether or not the badge is hovered.
                    if let Some(p) = badge.pending.first() {
                        ui.separator();
                        let more = match badge.pending.len() {
                            1 => String::new(),
                            n => format!(" (+{} more)", n - 1),
                        };
                        ui.label(
                            egui::RichText::new(format!("Agent wants to type{more}:"))
                                .color(chrome_warn()),
                        );
                        ui.set_max_width(440.0);
                        ui.add(
                            egui::Label::new(egui::RichText::new(&p.text).monospace().strong())
                                .wrap(),
                        );
                        ui.horizontal(|ui| {
                            if ui.button("Allow").clicked() {
                                actions.push(Action::ShareDecide(pane, p.id, true));
                            }
                            if ui.button("Deny").clicked() {
                                actions.push(Action::ShareDecide(pane, p.id, false));
                            }
                            if ui
                                .button("Always allow")
                                .on_hover_text("Switch this share to 'can type'")
                                .clicked()
                            {
                                actions.push(Action::SharePane(pane, share::Mode::CanType));
                            }
                        });
                    }
                });
        });
    let over = r.response.contains_pointer()
        || ctx
            .pointer_hover_pos()
            .is_some_and(|p| r.response.rect.expand(4.0).contains(p));
    if over != expanded {
        ctx.data_mut(|d| d.insert_temp(id, over));
        ctx.request_repaint();
    }
    over
}

fn pane_context_menu(
    response: &egui::Response,
    force_open: bool,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let popup = egui::Popup::context_menu(response);
    let popup = if force_open {
        popup.open_memory(Some(egui::SetOpenCommand::Bool(true)))
    } else {
        popup
    };
    popup.show(add_contents);
}

/// One row of the color-scheme list: a swatch strip (background, foreground, then the six
/// colorful normal ANSI slots) and the scheme name; clicking the name applies the scheme.
fn scheme_row(
    ui: &mut egui::Ui,
    name: &str,
    scheme: config::Colors,
    current: &config::Colors,
    actions: &mut Vec<Action>,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for hex in [&scheme.background, &scheme.foreground]
            .into_iter()
            .chain(scheme.ansi.iter().skip(1).take(6))
        {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            if let Some(c) = config::parse_hex(hex) {
                ui.painter()
                    .rect_filled(rect, 2, egui::Color32::from_rgb(c.r, c.g, c.b));
            }
        }
        ui.add_space(4.0);
        let selected = *current == scheme;
        if ui.selectable_label(selected, name).clicked() && !selected {
            actions.push(Action::SetColors(scheme));
        }
    });
}

/// The floating Settings window: terminal font size/family plus app hotkeys. Visibility is tied to
/// `open` (its close button flips it off).
// too_many_arguments: like `build_ui`, the parameters are the dialog's view model.
#[allow(clippy::too_many_arguments)]
fn settings_window(
    ctx: &egui::Context,
    cfg: &Config,
    open: &mut bool,
    page: &mut SettingsPage,
    shortcut_capture: Option<MenuAction>,
    families: &[String],
    cur_family: Option<&str>,
    cur_size: f32,
    actions: &mut Vec<Action>,
) {
    let mut request_close = false;
    egui::Window::new("Settings")
        .open(open)
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .frame(dialog_frame())
        .show(ctx, |ui| {
            ui.set_min_width(560.0);
            request_close |= dialog_header(ui, "Settings", Some("Close"));
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(132.0);
                    ui.style_mut().interaction.selectable_labels = false;
                    if ui
                        .selectable_label(*page == SettingsPage::Font, "Font")
                        .clicked()
                    {
                        *page = SettingsPage::Font;
                    }
                    if ui
                        .selectable_label(*page == SettingsPage::Colors, "Colors")
                        .clicked()
                    {
                        *page = SettingsPage::Colors;
                    }
                    if ui
                        .selectable_label(*page == SettingsPage::Hotkeys, "Hotkeys")
                        .clicked()
                    {
                        *page = SettingsPage::Hotkeys;
                    }
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.set_min_width(390.0);
                    // Both pages lay out in the same fixed-height area so the window keeps one
                    // height across tabs. Without this the auto-sized window gets stuck small:
                    // the font list shrinks to the height remembered from the shorter Hotkeys
                    // page, and the window then re-sizes to the shrunk list.
                    ui.set_min_height(380.0);
                    ui.set_max_height(380.0);
                    match *page {
                        SettingsPage::Font => {
                            dialog_caption(ui, "Terminal renderer");
                            ui.add_space(2.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                ui.label(egui::RichText::new("Size").color(chrome_muted()));
                                if stepper_button(ui, "-").clicked() {
                                    actions.push(Action::SetFontSize(cur_size - 1.0));
                                }
                                ui.label(
                                    egui::RichText::new(format!("{cur_size:.0} px"))
                                        .monospace()
                                        .color(chrome_text()),
                                );
                                if stepper_button(ui, "+").clicked() {
                                    actions.push(Action::SetFontSize(cur_size + 1.0));
                                }
                            });
                            ui.separator();
                            section_label(ui, "Font family");
                            let list_width = ui.available_width();
                            inset_frame().show(ui, |ui| {
                                ui.set_min_width((list_width - 20.0).max(260.0));
                                egui::ScrollArea::vertical()
                                    .auto_shrink([true, false])
                                    .show(ui, |ui| {
                                        if ui
                                            .selectable_label(
                                                cur_family.is_none(),
                                                "(default monospace)",
                                            )
                                            .clicked()
                                        {
                                            actions.push(Action::SetFontFamily(None));
                                        }
                                        for fam in families {
                                            if ui
                                                .selectable_label(
                                                    cur_family == Some(fam.as_str()),
                                                    fam,
                                                )
                                                .clicked()
                                            {
                                                actions
                                                    .push(Action::SetFontFamily(Some(fam.clone())));
                                            }
                                        }
                                    });
                            });
                        }
                        SettingsPage::Colors => {
                            dialog_caption(ui, "Color scheme");
                            ui.add_space(2.0);
                            let list_width = ui.available_width();
                            inset_frame().show(ui, |ui| {
                                ui.set_min_width((list_width - 20.0).max(260.0));
                                scheme_row(
                                    ui,
                                    "(default)",
                                    config::Colors::default(),
                                    &cfg.colors,
                                    actions,
                                );
                                for preset in config::COLOR_PRESETS {
                                    scheme_row(
                                        ui,
                                        preset.name,
                                        preset.colors(),
                                        &cfg.colors,
                                        actions,
                                    );
                                }
                            });
                        }
                        SettingsPage::Hotkeys => {
                            dialog_caption(ui, "Keyboard shortcuts");
                            ui.add_space(2.0);
                            inset_frame().show(ui, |ui| {
                                ui.set_min_width(360.0);
                                for shortcut in SHORTCUTS {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(shortcut.label)
                                                .color(chrome_text()),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if secondary_button(ui, "Reset").clicked() {
                                                    actions.push(Action::ResetShortcut(
                                                        shortcut.action,
                                                    ));
                                                }
                                                let binding =
                                                    binding_from_config(cfg, shortcut.action);
                                                let waiting =
                                                    shortcut_capture == Some(shortcut.action);
                                                let label = if waiting {
                                                    "Press shortcut...".to_string()
                                                } else {
                                                    shortcut_hint(&binding)
                                                };
                                                if ui
                                                    .button(
                                                        egui::RichText::new(label)
                                                            .monospace()
                                                            .color(if waiting {
                                                                chrome_accent()
                                                            } else {
                                                                chrome_text()
                                                            }),
                                                    )
                                                    .clicked()
                                                {
                                                    actions.push(Action::CaptureShortcut(
                                                        shortcut.action,
                                                    ));
                                                }
                                            },
                                        );
                                    });
                                }
                            });
                        }
                    }
                });
            });
        });
    if request_close {
        *open = false;
    }
}

// too_many_arguments: this is the once-per-frame chrome entry point; its parameters *are* the
// view model. Bundling them into a struct would just move the list, not shrink it.
#[allow(deprecated, clippy::too_many_arguments)]
fn build_ui(
    ctx: &egui::Context,
    overview: &mut overview::Overview,
    cfg: &Config,
    ws: &Workspace,
    families: &[String],
    cur_family: Option<&str>,
    cur_size: f32,
    tab_titles: &[String],
    border_color: egui::Color32,
    pane_padding: f32,
    show_settings: &mut bool,
    settings_page: &mut SettingsPage,
    shortcut_capture: Option<MenuAction>,
    actions: &mut Vec<Action>,
    leaves: &mut Vec<(PaneId, egui::Rect)>,
    dividers: &mut Vec<egui::Rect>,
    pending: &[FeedItem],
    feed_active: &mut bool,
    chrome_latched: bool,
    feed_open: bool,
    auth: Option<&AuthView>,
    auth_inputs: &mut Vec<String>,
    show_connect: bool,
    connect_host: &mut String,
    connect_name: &mut String,
    connect_use_session: &mut bool,
    connect_profiles: &[ConnectProfileView],
    connect_progress: &[ConnectProgressView],
    connect_progress_active: &mut bool,
    error: Option<&str>,
    detachable_panes: &std::collections::HashSet<PaneId>,
    context_menu_pane: Option<PaneId>,
    share_ui: &mut ShareUi,
) {
    if let Some(after) = share_ui.repaint_in {
        ctx.request_repaint_after(after);
    }
    // The tab bar earns its space with more than one tab, current overview sessions, an open
    // overview, or a latched attention feed. Otherwise the menu lives on the pane's right-click
    // (shift-right-click when an app has grabbed the mouse).
    let show_overview_button = overview.button_visible();
    let show_chrome = ws.tabs.len() > 1 || chrome_latched || show_overview_button;
    if show_chrome {
        egui::TopBottomPanel::top("tabbar")
            .frame(tabbar_frame())
            .show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), ui.spacing().interact_size.y.max(24.0)),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        // Allocate fixed controls first so the tab strip cannot push them offscreen.
                        // Automatic IDs would shift with the number of tabs before these controls.
                        let controls = egui::UiBuilder::new()
                            .id_salt("tabbar-controls")
                            .global_scope(true)
                            .layout(egui::Layout::right_to_left(egui::Align::Center));
                        ui.scope_builder(controls, |ui| {
                            let focus_detachable =
                                detachable_panes.contains(&ws.active_tab().focus);
                            ui.menu_button("☰", |ui| {
                                let focus = ws.active_tab().focus;
                                full_menu(
                                    ui,
                                    actions,
                                    cfg,
                                    None,
                                    focus_detachable,
                                    overview.enabled,
                                    (focus, share_ui.badges.get(&focus).map(|b| b.mode)),
                                )
                            });
                            if show_overview_button && overview_button(ui, overview.open).clicked()
                            {
                                actions.push(Action::ToggleOverview);
                            }
                            // Attention-feed bell — present once the feed has latched the bar on. Shows
                            // the waiting count; toggles the overlay.
                            if chrome_latched {
                                // The overview button can disappear independently of the bell.
                                let bell = egui::UiBuilder::new()
                                    .id_salt("tabbar-bell")
                                    .global_scope(true);
                                ui.scope_builder(bell, |ui| {
                                    let empty = pending.is_empty();
                                    let label = if empty {
                                        "\u{1F514}".to_string() // 🔔
                                    } else {
                                        format!("\u{1F514} {}", pending.len())
                                    };
                                    let hover = if empty {
                                        "Nothing waiting — click to dismiss"
                                    } else {
                                        "Sessions waiting for you"
                                    };
                                    if ui
                                        .add(
                                            egui::Button::selectable(feed_open, label)
                                                .corner_radius(egui::CornerRadius::same(6)),
                                        )
                                        .on_hover_text(hover)
                                        .clicked()
                                    {
                                        // With nothing waiting, the bell is a dismiss: un-latch the bar.
                                        // Otherwise it toggles the overlay.
                                        actions.push(if empty {
                                            Action::DismissFeed
                                        } else {
                                            Action::ShowFeed(!feed_open)
                                        });
                                    }
                                });
                            }
                        });
                        ui.push_id("tabbar-new", |ui| {
                            if icon_button(ui, "+", "New tab").clicked() {
                                actions.push(Action::NewLocalTab);
                            }
                        });
                        tabbar::show(ui, ws, tab_titles, &overview.represented_panes(), actions);
                    },
                );
            });
    }

    if *show_settings {
        settings_window(
            ctx,
            cfg,
            show_settings,
            settings_page,
            shortcut_capture,
            families,
            cur_family,
            cur_size,
            actions,
        );
    }

    overview.sync_focus(ws.active_tab().focus);
    let overview_full_width = overview.show(ctx);
    if !overview_full_width {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let area = ui.max_rect();
                let focus = ws.active_tab().focus;
                // Each leaf is a live terminal drawn underneath (pass 1) — keep the fill
                // transparent. We claim the rect so right-click opens the context menu; left-clicks
                // fall through to our own handler (which gates geometrically, not on egui
                // consumption), so selection/focus still work. Plain right-click in a mouse-mode
                // app is withheld from egui upstream so it reaches the app instead.
                //
                // A lone pane draws no border (it'd just be noise) and fills its area. With several
                // panes the border helps, and the terminal is inset by `pane_padding` so the cells
                // don't touch it.
                let rects = ws.leaf_rects(area);
                let single = rects.len() == 1;
                for (id, rect) in rects {
                    let response = ui.interact(
                        rect,
                        egui::Id::new(("pane", ws.active, id)),
                        egui::Sense::click(),
                    );
                    pane_context_menu(&response, context_menu_pane == Some(id), |ui| {
                        full_menu(
                            ui,
                            actions,
                            cfg,
                            Some(id),
                            detachable_panes.contains(&id),
                            overview.enabled,
                            (id, share_ui.badges.get(&id).map(|b| b.mode)),
                        )
                    });
                    if let Some(badge) = share_ui.badges.get(&id) {
                        ui.painter().rect_stroke(
                            rect,
                            egui::CornerRadius::same(4),
                            egui::Stroke::new(2.0, chrome_warn()),
                            egui::StrokeKind::Inside,
                        );
                        share_ui.pointer_over |= share_badge(ctx, id, rect, badge, actions);
                    }
                    if single {
                        leaves.push((id, rect));
                        continue;
                    }
                    let stroke = if share_ui.badges.contains_key(&id) {
                        egui::Stroke::NONE
                    } else if id == focus {
                        egui::Stroke::new(1.5, border_color)
                    } else {
                        egui::Stroke::new(1.0, egui::Color32::from_gray(60))
                    };
                    ui.painter().rect_stroke(
                        rect,
                        egui::CornerRadius::same(4),
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                    leaves.push((id, rect.shrink(pane_padding)));
                }

                // Draggable split dividers. The grab region is widened beyond the thin visual gap;
                // we publish it (`dividers`) so our own mouse handler yields these pixels to egui.
                for d in ws.dividers(area) {
                    let grab = match d.split {
                        Split::Cols => d.rect.expand2(egui::vec2(4.0, 0.0)),
                        Split::Rows => d.rect.expand2(egui::vec2(0.0, 4.0)),
                    };
                    dividers.push(grab);
                    let resp = ui.interact(
                        grab,
                        egui::Id::new(("divider", ws.active, d.id)),
                        egui::Sense::drag(),
                    );
                    let active = resp.hovered() || resp.dragged();
                    if active {
                        let cursor = match d.split {
                            Split::Cols => egui::CursorIcon::ResizeHorizontal,
                            Split::Rows => egui::CursorIcon::ResizeVertical,
                        };
                        ui.ctx().set_cursor_icon(cursor);
                        ui.painter()
                            .rect_filled(d.rect, egui::CornerRadius::ZERO, border_color);
                    }
                    if resp.dragged()
                        && let Some(p) = resp.interact_pointer_pos()
                    {
                        let ratio = match d.split {
                            Split::Cols => (p.x - d.area.min.x) / (d.area.width() - GAP),
                            Split::Rows => (p.y - d.area.min.y) / (d.area.height() - GAP),
                        };
                        actions.push(Action::SetRatio(d.id, ratio));
                    }
                }
            });
    }

    // An input waiting for confirmation in a pane on another tab: its badge isn't drawn, so say
    // where it is.
    for (pane, badge) in &share_ui.badges {
        let Some(tab) = ws.tab_of(*pane).filter(|t| *t != ws.active) else {
            continue;
        };
        if badge.pending.is_empty() {
            continue;
        }
        let r = egui::Area::new(egui::Id::new(("share-pending", *pane)))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 8.0))
            .show(ctx, |ui| {
                popup_frame().show(ui, |ui| {
                    ui.style_mut().interaction.selectable_labels = false;
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "● Agent wants to type in tab {}",
                                tab + 1
                            ))
                            .color(chrome_warn())
                            .strong(),
                        );
                        if ui.button("Show").clicked() {
                            actions.push(Action::SelectTab(tab));
                            actions.push(Action::Focus(*pane));
                        }
                    });
                });
            });
        share_ui.pointer_over |= r.response.contains_pointer();
    }

    // Attention feed — a floating list of sessions waiting for you, drawn as an Area so it
    // overlays the terminal without affecting pane sizing. Shown when the user has it open
    // (auto-opened on a fresh wave; toggled by the bell; hidden by its × button).
    *feed_active = false;
    if feed_open {
        let top = if show_chrome { TOPBAR + 6.0 } else { 8.0 };
        let r = egui::Area::new(egui::Id::new("attention-feed"))
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-8.0, top))
            .show(ctx, |ui| {
                popup_frame().show(ui, |ui| {
                    // egui labels are drag-selectable by default; that just produces stray text
                    // highlights in a read-only overlay, so turn it off here.
                    ui.style_mut().interaction.selectable_labels = false;
                    ui.set_min_width(360.0);
                    ui.set_max_width(360.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("{} waiting", pending.len())).strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, "×", "Hide (reopen from the bell)").clicked() {
                                actions.push(Action::ShowFeed(false));
                            }
                        });
                    });
                    for item in pending {
                        ui.add_space(3.0);
                        let (jump, dismiss) = feed_row(ui, item);
                        if dismiss {
                            actions.push(Action::DismissNote(item.key.clone()));
                        } else if jump {
                            actions.push(Action::ActivateNote(item.key.clone(), item.pane));
                        }
                    }
                });
            });
        // Suppress our terminal mouse handling while the pointer is over the feed (it gates on
        // geometry, not egui consumption — see the CentralPanel comment).
        *feed_active = r.response.contains_pointer();
    }

    // SSH auth prompt, centered. The connection thread is blocked waiting on the answer.
    match auth {
        Some(AuthView::HostKey {
            host,
            fingerprint,
            status,
        }) => {
            egui::Window::new("SSH host key")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .frame(dialog_frame())
                .show(ctx, |ui| {
                    ui.set_max_width(440.0);
                    dialog_header(ui, "SSH host key", None);
                    let what = match status {
                        remote::HostKeyStatus::Unknown => "is not in your known_hosts yet",
                        remote::HostKeyStatus::Changed => "HAS CHANGED since you last connected",
                    };
                    dialog_caption(ui, format!("The host key for {host} {what}:").as_str());
                    ui.add_space(4.0);
                    inset_frame().show(ui, |ui| {
                        ui.monospace(fingerprint);
                    });
                    if *status == remote::HostKeyStatus::Changed {
                        ui.add_space(4.0);
                        warning_frame().show(ui, |ui| {
                            ui.colored_label(
                                chrome_error(),
                                "If you didn't change it, this could be a man-in-the-middle attack.",
                            );
                        });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if primary_button(ui, "Connect").clicked() {
                            actions.push(Action::AuthAnswer(true));
                        }
                        if secondary_button(ui, "Cancel").clicked() {
                            actions.push(Action::AuthAnswer(false));
                        }
                    });
                });
        }
        Some(AuthView::Text { title, fields }) => {
            auth_inputs.resize(fields.len(), String::new());
            egui::Window::new(title.as_str())
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .frame(dialog_frame())
                .show(ctx, |ui| {
                    ui.set_max_width(440.0);
                    dialog_header(ui, title.as_str(), None);
                    // Capture Enter before the fields — a singleline TextEdit consumes it.
                    let mut submit = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    for (i, (label, echo)) in fields.iter().enumerate() {
                        section_label(ui, label.as_str());
                        let edit = chrome_text_edit(&mut auth_inputs[i], "").password(!echo);
                        let resp = ui.add(edit);
                        // Auto-focus the first field on open (only while nothing else is focused, so
                        // it doesn't fight the user tabbing between fields).
                        if i == 0 && ui.memory(|m| m.focused().is_none()) {
                            resp.request_focus();
                        }
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        submit |= primary_button(ui, "OK").clicked();
                        if secondary_button(ui, "Cancel").clicked() {
                            actions.push(Action::AuthText(false));
                        }
                    });
                    if submit {
                        actions.push(Action::AuthText(true));
                    }
                });
        }
        None => {}
    }

    // "Connect to host…" dialog.
    if show_connect {
        egui::Window::new("Connect to host")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(dialog_frame())
            .show(ctx, |ui| {
                ui.set_min_width(380.0);
                ui.set_max_width(420.0);
                dialog_header(ui, "Connect to host", None);
                section_label(ui, "Host");
                // Capture keys before the field — a singleline TextEdit consumes them.
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
                let resp = ui.add(chrome_text_edit(connect_host, "user@host"));
                if ui.memory(|m| m.focused().is_none()) {
                    resp.request_focus();
                }
                ui.add_space(4.0);
                ui.label("Teleport: paste tsh ssh --proxy=… --auth=… user@host");
                if connect_host.trim().starts_with("tsh ") {
                    *connect_use_session = true;
                    ui.label("Teleport uses potty-session. Complete MFA in your browser.");
                }
                section_label(ui, "Name");
                ui.add(chrome_text_edit(connect_name, "optional"));
                ui.add_space(4.0);
                ui.checkbox(
                    connect_use_session,
                    "Use potty-session (persistent multiplexing)",
                )
                .on_hover_text(
                    "Run potty-session on the host for split panes that survive disconnects \
                         (it must be installed there). Off = a plain SSH shell.",
                );
                if !connect_profiles.is_empty() {
                    ui.separator();
                    section_label(ui, "Recent");
                    egui::ScrollArea::vertical()
                        .max_height(190.0)
                        .show(ui, |ui| {
                            for profile in connect_profiles {
                                let resp = profile_row(ui, profile);
                                if resp.on_hover_text(profile.detail.as_str()).clicked() {
                                    actions.push(Action::UseProfile(profile.index));
                                }
                                ui.add_space(4.0);
                            }
                        });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if (primary_button(ui, "Connect").clicked() || enter)
                        && !connect_host.trim().is_empty()
                    {
                        actions.push(Action::Connect(connect_host.clone(), connect_name.clone()));
                    }
                    if secondary_button(ui, "Cancel").clicked() || escape {
                        actions.push(Action::CloseConnect);
                    }
                });
            });
    }

    // SSH connection progress. This is intentionally a compact, non-modal overlay: users can keep
    // working in an existing pane while a slow SSH handshake, auth ladder, or session restore runs.
    *connect_progress_active = false;
    if !connect_progress.is_empty() {
        ctx.request_repaint_after(Duration::from_millis(100));
        let r = egui::Area::new(egui::Id::new("connection-progress"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-8.0, -8.0))
            .show(ctx, |ui| {
                popup_frame().show(ui, |ui| {
                    ui.style_mut().interaction.selectable_labels = false;
                    ui.set_max_width(340.0);
                    ui.label(egui::RichText::new("Connecting").strong());
                    for item in connect_progress {
                        ui.add_space(4.0);
                        inset_frame().show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(elide(&item.label, 30));
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .small_button("Cancel")
                                                    .on_hover_text("Stop this connection attempt")
                                                    .clicked()
                                                {
                                                    actions.push(Action::CancelConnect(item.conn));
                                                }
                                            },
                                        );
                                    });
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{} - {}s",
                                            item.detail,
                                            item.elapsed.as_secs()
                                        ))
                                        .weak(),
                                    );
                                });
                            });
                        });
                    }
                });
            });
        *connect_progress_active = r.response.contains_pointer();
    }

    // Connection error, shown instead of printing to stderr.
    if let Some(msg) = error {
        egui::Window::new("Connection failed")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(dialog_frame())
            .show(ctx, |ui| {
                ui.set_max_width(440.0);
                dialog_header(ui, "Connection failed", None);
                warning_frame().show(ui, |ui| {
                    ui.colored_label(chrome_error(), msg);
                });
                ui.separator();
                if primary_button(ui, "OK").clicked() {
                    actions.push(Action::DismissError);
                }
            });
    }
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

/// Shortest gap between GPU rebuild attempts, and the ceiling the backoff grows to. A driver
/// that is gone for minutes shouldn't be probed twice a second: each attempt re-enumerates
/// adapters and creates a D3D12 device, which is far from free.
const GPU_RETRY: Duration = Duration::from_millis(500);
const GPU_RETRY_MAX: Duration = Duration::from_secs(10);

/// Cap on the diagnostics log; it's rotated (truncated) past this.
const DIAG_MAX: u64 = 256 * 1024;

/// `potty.log`, next to `potty.toml`.
fn diag_path() -> PathBuf {
    config::config_path().with_file_name("potty.log")
}

/// Append one timestamped line to the diagnostics log.
///
/// potty is built with `windows_subsystem = "windows"`, so it has no console: a panic or a wgpu
/// error printed to stderr goes nowhere, and the process simply vanishes with nothing in the
/// Windows event log either. That is precisely why the standby crash was invisible. Every
/// unexpected condition on the GPU path writes here instead.
fn log_diag(msg: &str) {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = diag_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > DIAG_MAX) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "[{stamp}] {msg}");
    }
    // Still useful when someone does run potty from a console (or on Linux).
    eprintln!("potty: {msg}");
}

/// Record panics to the diagnostics log before the default hook runs.
fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // `PanicHookInfo`'s Display already carries "panicked at file:line: message".
        log_diag(&format!("PANIC: {info}"));
        default(info);
    }));
}

// ---------------------------------------------------------------------------
// wgpu window state
// ---------------------------------------------------------------------------

struct WindowState {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    surface_config: SurfaceConfiguration,
    grid: GridRenderer,
    window: Arc<Window>,
    /// Set when this device (and everything built on it) has died and the whole GPU stack must
    /// be rebuilt. Written from wgpu's device-lost / uncaptured-error callbacks — which can fire
    /// on any thread — and read by `App::redraw`, which does the rebuilding.
    ///
    /// The trigger in practice is display power management: on Windows Modern Standby (and on a
    /// TDR, or a driver update) the D3D12 device is *removed*, not merely idled. wgpu then fails
    /// every call on it, starting with `get_current_texture`.
    lost: Arc<AtomicBool>,
}

/// Whether the `POTTY_TEST_PAINT_PANIC` fault injection has already fired (it is one-shot).
static PAINT_PANIC_FIRED: AtomicBool = AtomicBool::new(false);

const BG_CLEAR: wgpu::Color = wgpu::Color {
    r: 0.02,
    g: 0.02,
    b: 0.025,
    a: 1.0,
};

impl WindowState {
    /// Build the GPU stack — adapter, device, surface, glyph renderer — for `window`.
    ///
    /// Returns the failure as a message rather than dying: while a display adapter is powering
    /// back up (after standby, or after a driver reset) this can fail for a while before it
    /// starts working. The caller retries — see `App::rebuild_gpu`.
    ///
    /// The instance is built here, per call, and never carried over from the stack that just
    /// died: it owns the backend's connection to the driver (the DXGI factory on DX12, the
    /// `VkInstance` on Vulkan), and an adapter enumerated from a stale one hands back the
    /// removed device for ever — every subsequent `request_device` fails with "Parent device is
    /// lost", no matter how long you wait.
    ///
    /// `backends` restricts which backends are even initialised, so an unwanted driver isn't
    /// loaded into the process at all. `WGPU_BACKEND` still overrides it (`.with_env()`).
    async fn new(
        window: Arc<Window>,
        display: winit::event_loop::OwnedDisplayHandle,
        backends: wgpu::Backends,
        scale: f32,
    ) -> Result<Self, String> {
        let size = window.inner_size();

        let mut desc = InstanceDescriptor::new_with_display_handle(Box::new(display));
        desc.backends = backends;
        let instance = Instance::new(desc.with_env());

        let adapter = instance
            .request_adapter(&RequestAdapterOptions::default())
            .await
            .map_err(|e| format!("request_adapter failed: {e}"))?;
        let (device, queue) = adapter
            .request_device(&DeviceDescriptor::default())
            .await
            .map_err(|e| format!("request_device failed: {e}"))?;

        // Which adapter and backend we actually landed on. Worth a line every time: it is the
        // first thing you need when a crash report names a graphics driver, and it also records
        // what a rebuild came back with (which need not be what we started on).
        let info = adapter.get_info();
        log_diag(&format!(
            "GPU: {} [{:?}] backend={:?} driver={} {}",
            info.name, info.device_type, info.backend, info.driver, info.driver_info
        ));

        // wgpu's default handlers are fatal: an uncaptured error panics the process, which under
        // `windows_subsystem = "windows"` means vanishing with no console and no crash report.
        // Route both signals into a flag instead and let `App::redraw` rebuild the stack.
        let lost = Arc::new(AtomicBool::new(false));
        {
            let flag = lost.clone();
            device.set_device_lost_callback(move |reason, msg| {
                // `Destroyed` is our own teardown (dropping the device during a rebuild, or at
                // exit) — not something to rebuild for.
                if matches!(reason, wgpu::DeviceLostReason::Destroyed) {
                    return;
                }
                log_diag(&format!("wgpu device lost ({reason:?}): {msg}"));
                flag.store(true, Ordering::Release);
            });
        }
        {
            let flag = lost.clone();
            device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
                log_diag(&format!("wgpu error: {e}"));
                // A dead device reports itself through ordinary errors on every subsequent call
                // (e.g. "Surface is not configured for presentation" once the swapchain went
                // with it), so an internal/OOM error is treated as a lost device. Validation
                // errors that are *our* bug are logged and survived rather than escalated —
                // rebuilding on those would just spin.
                if matches!(
                    e,
                    wgpu::Error::OutOfMemory { .. } | wgpu::Error::Internal { .. }
                ) {
                    flag.store(true, Ordering::Release);
                } else {
                    // A validation error *is* our bug. Keep it loud while developing; in a
                    // release build the user's session is worth more than the stack trace, and
                    // the line above is now in `potty.log` either way.
                    #[cfg(debug_assertions)]
                    panic!("wgpu validation error: {e}");
                }
            }));
        }

        let surface = instance
            .create_surface(window.clone())
            .map_err(|e| format!("create_surface failed: {e}"))?;
        let format = TextureFormat::Bgra8UnormSrgb;
        let surface_config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            // Clamped: a minimised window (which is where lid-close can leave us) reports 0×0,
            // and a zero-sized surface configuration is invalid.
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: PresentMode::Fifo,
            alpha_mode: CompositeAlphaMode::Opaque,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &surface_config);

        let grid = GridRenderer::new(&device, &queue, format, FONT_PX * scale, LINE_PX * scale);

        Ok(Self {
            device,
            queue,
            surface,
            surface_config,
            grid,
            window,
            lost,
        })
    }

    /// Whether the device has died and the stack needs rebuilding.
    fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    /// Flag the device as lost and ask for the frame that will rebuild it.
    fn mark_lost(&self, why: &str) {
        if !self.lost.swap(true, Ordering::AcqRel) {
            log_diag(&format!("GPU stack lost: {why} - rebuilding"));
        }
        self.window.request_redraw();
    }

    /// Acquire the surface texture, mapping the recoverable error cases to a redraw request.
    ///
    /// Nothing here is fatal. `Lost` and `Validation` both mean the swapchain is gone; on Windows
    /// that is overwhelmingly a *removed device* (standby, TDR, driver update) rather than a
    /// surface that outlived its window, and wgpu's own guidance for a lost device is to rebuild
    /// the device and every resource on it. So both escalate to a rebuild instead of trying to
    /// re-make the surface on a device that may already be dead.
    fn acquire(&mut self) -> Option<wgpu::SurfaceTexture> {
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => Some(f),
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                self.window.request_redraw();
                None
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Suboptimal(_) => {
                self.surface.configure(&self.device, &self.surface_config);
                self.window.request_redraw();
                None
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                self.mark_lost("surface lost");
                None
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                self.mark_lost("surface validation error");
                None
            }
        }
    }

    /// Rebuild one pane's cached instance buffers (only the App's dirty panes call this).
    /// Returns true while the pane's animations (fades, smear, dim, glide) are still running.
    #[allow(clippy::too_many_arguments)]
    fn prepare_pane(
        &mut self,
        pane: u64,
        term: &Term<EventProxy>,
        view_px: (u32, u32),
        show_cursor: bool,
        cursor_thickness: f32,
        now: Instant,
        focused: bool,
    ) -> bool {
        self.grid.prepare(
            &self.device,
            &self.queue,
            pane,
            term,
            view_px,
            show_cursor,
            cursor_thickness,
            now,
            focused,
        )
    }

    fn render(
        &mut self,
        egui_renderer: &mut egui_wgpu::Renderer,
        textures_delta: &egui::TexturesDelta,
        prims: &[egui::ClippedPrimitive],
        ppp: f32,
        panes: &[(egui::Rect, u64)],
        // Panes whose backbuffer must be re-rendered (their content was rebuilt this frame).
        rendered: &[u64],
    ) {
        let (sw, sh) = (self.surface_config.width, self.surface_config.height);
        // Painting on a device known to be dead is not merely useless: egui-wgpu answers a lost
        // device with `panic!` rather than an error (see the call site in `App::redraw`), so the
        // frame must be abandoned before the first wgpu call.
        if self.is_lost() {
            self.window.request_redraw();
            return;
        }
        // Test hook: `POTTY_TEST_PAINT_PANIC=1` panics on the first frame the way egui-wgpu does
        // on a dead device, so the catch-and-rebuild path can be exercised on demand instead of
        // waiting for a driver to misbehave. Fires once — the rebuilt renderer must then paint.
        if std::env::var_os("POTTY_TEST_PAINT_PANIC").is_some()
            && !PAINT_PANIC_FIRED.swap(true, Ordering::Relaxed)
        {
            panic!("simulated paint panic (POTTY_TEST_PAINT_PANIC)");
        }
        // Texture deltas are stateful: the first font-atlas delta allocates the texture, and later
        // frames usually contain only partial updates. Apply them even when the surface is
        // temporarily unavailable (common while macOS is occluding/configuring a window), or an
        // early return would discard the allocation and the next partial update would panic in
        // egui-wgpu with "texture has not been allocated yet".
        for (id, delta) in &textures_delta.set {
            egui_renderer.update_texture(&self.device, &self.queue, *id, delta);
        }
        let Some(frame) = self.acquire() else {
            // This frame was not painted, so its no-longer-needed textures can be released now.
            for id in &textures_delta.free {
                egui_renderer.free_texture(id);
            }
            return;
        };
        // `get_current_texture` can hand back a texture from a swapchain whose device died a
        // moment ago — the loss surfaces through the device-lost callback rather than through
        // the acquire result. Re-check now that the callback has had its chance to fire.
        if self.is_lost() {
            drop(frame);
            self.window.request_redraw();
            return;
        }
        let view = frame.texture.create_view(&TextureViewDescriptor::default());
        self.grid
            .set_surface_size(&self.queue, sw as f32, sh as f32);

        // Pass 1: re-render the backbuffer of every pane whose content was rebuilt this frame
        // (the rest keep their previous backbuffer — a scroll glide re-composites without
        // touching them).
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("pane-content"),
            });
        for pane in rendered {
            let Some(tex_view) = self.grid.backbuffer_view(*pane) else {
                continue;
            };
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("pane-content"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: tex_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(BG_CLEAR),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.grid.render(&mut pass, *pane);
        }

        // Pass 2: clear the surface (covers inter-pane gaps) and composite every visible
        // pane's viewport window onto it.
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("composite"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(BG_CLEAR),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            for (rect, pane) in panes {
                self.grid.composite(
                    &self.queue,
                    &mut pass,
                    *pane,
                    (rect.min.x * ppp, rect.min.y * ppp),
                );
            }
        }
        self.queue.submit(std::iter::once(encoder.finish()));

        // Pass 2: egui chrome on top.
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("egui"),
            });
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [sw, sh],
            pixels_per_point: ppp,
        };
        let egui_cmds =
            egui_renderer.update_buffers(&self.device, &self.queue, &mut encoder, prims, &screen);
        {
            let pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("egui"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut pass = pass.forget_lifetime();
            egui_renderer.render(&mut pass, prims, &screen);
        }
        for id in &textures_delta.free {
            egui_renderer.free_texture(id);
        }

        self.queue.submit(
            egui_cmds
                .into_iter()
                .chain(std::iter::once(encoder.finish())),
        );
        frame.present();
    }
}

// ---------------------------------------------------------------------------
// Application
// ---------------------------------------------------------------------------

struct App {
    proxy: EventLoopProxy<UserEvent>,
    /// Unique id for this GUI process. Used to route broadcast feed clicks back to the owner.
    instance_id: String,
    /// The per-instance socket exported to child shells as `$POTTY_NOTIFY`.
    notify_sock: PathBuf,
    /// Socket paths this process owns, removed on exit where possible.
    notify_paths: Vec<PathBuf>,
    state: Option<WindowState>,
    /// The OS window, held independently of `state`: a GPU rebuild drops the whole wgpu stack,
    /// and if the window's last `Arc` went with it the window itself would close.
    window: Option<Arc<Window>>,
    /// The display handle the wgpu instance is built from. Kept (rather than the instance
    /// itself) because every rebuild needs a *brand-new* instance: on DX12 the instance owns the
    /// DXGI factory, which is permanently stale once a device has been removed.
    display_handle: Option<winit::event_loop::OwnedDisplayHandle>,
    /// When a failed GPU rebuild should be retried. `None` means no rebuild is pending.
    gpu_retry_at: Option<Instant>,
    /// Current gap between rebuild attempts, doubling on each consecutive failure up to
    /// `GPU_RETRY_MAX` and reset once a rebuild succeeds.
    gpu_backoff: Duration,
    /// Consecutive failed rebuild attempts, for backoff and for thinning out the log.
    gpu_fail_streak: u32,
    /// When the GPU stack was last rebuilt, to rate-limit rebuilds.
    last_rebuild: Option<Instant>,
    /// One live terminal per leaf pane, keyed by PaneId (across all tabs).
    terms: HashMap<PaneId, Terminal>,
    mods: Modifiers,

    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    egui_renderer: Option<egui_wgpu::Renderer>,
    /// Repaint requested by the last UI frame (animations, tooltips, progress indicators).
    egui_repaint_at: Option<Instant>,
    workspace: Workspace,
    /// Size newly spawned panes start at (the most recent fit); they're refitted next redraw.
    last_dims: Dims,
    cell_w: f32,
    cell_h: f32,

    config: Config,
    config_path: PathBuf,
    font_families: Vec<String>,
    scale: f32,
    _watcher: Option<notify::RecommendedWatcher>,

    /// Active-tab pane rects in physical px: (id, origin x, origin y, width, height).
    pane_px: Vec<(PaneId, f32, f32, f32, f32)>,
    mouse_px: (f64, f64),
    /// Scroll not yet worth a whole line (see `wheel_lines`).
    wheel_rest: f64,
    /// The pane the in-progress press/drag (selection or mouse-report) belongs to.
    mouse_pane: Option<PaneId>,
    selecting: bool,
    last_click: Option<(Instant, Point)>,
    click_count: u8,
    /// While forwarding to a mouse-reporting app: which button is held, and the last cell
    /// reported (to suppress duplicate motion reports).
    mouse_held: Option<u8>,
    last_report_cell: Option<(i64, i64)>,

    /// Platform clipboard (+ primary selection on Linux). See `clip`.
    clipboard: Option<clip::Clipboard>,

    /// Last title pushed to the OS window (so we only call set_title on change).
    window_title: String,
    /// Whether an egui popup/menu was open as of the last frame — suppresses our own mouse
    /// handling so clicking a menu item doesn't also hit the terminal underneath.
    menu_open: bool,
    /// Pane whose context menu should be opened on the next egui frame. Used for platform
    /// secondary-click paths that egui/winit don't consistently turn into `secondary_clicked`.
    context_menu_pane: Option<PaneId>,
    /// Whether the floating Settings window is shown.
    show_settings: bool,
    settings_page: SettingsPage,
    shortcut_capture: Option<MenuAction>,

    overview: overview::Overview,
    overview_remote: HashMap<String, ConnId>,
    contexts: Option<potty::contexts::Repository>,
    items: Option<potty::items::Repository>,
    /// Polls GitLab and JIRA for the open work items. Dropping it ends its thread.
    watcher: Option<potty::services::Watcher>,
    /// Which declared pipeline waits have been answered.
    nudges: potty::nudge::Tracker,
    context_remote: HashMap<String, ConnId>,
    context_panes: HashMap<(String, String), PaneId>,

    /// Panes whose cached render is stale and must be re-prepared next frame (damage tracking).
    dirty: std::collections::HashSet<PaneId>,
    /// Pane ids currently on screen (the active tab's leaves) — a background pane's output
    /// marks it dirty but doesn't force a redraw.
    visible: std::collections::HashSet<PaneId>,
    /// Each visible pane's last-prepared pixel rect — a change (drag-resize, window resize)
    /// means its cached buffers are positioned wrong and must be rebuilt.
    last_rect: HashMap<PaneId, (f32, f32, f32, f32)>,
    /// Divider grab regions in physical px — a press here is a resize drag (egui-owned), so our
    /// terminal mouse handling skips it.
    divider_px: Vec<(f32, f32, f32, f32)>,

    /// Cursor-blink state. `blink_on` is the current visible phase (always true unless the focused
    /// cursor is actively blinking); `blink_next` is when to next toggle. The timer only runs
    /// while the focused pane's cursor blinks and is idle — see `about_to_wait`.
    blink_on: bool,
    blink_next: Option<Instant>,
    /// Panes with animations in flight (glyph fades, cursor smear, focus-dim transitions).
    /// While non-empty, `about_to_wait` keeps them dirty and frames coming (vsync-paced by
    /// the Fifo surface) until the animations settle.
    animating: std::collections::HashSet<PaneId>,
    /// The focused pane at the last redraw — a change re-prepares both sides of the move so
    /// focus dimming can animate.
    last_focus: PaneId,

    /// Attention feed: sessions waiting for the user. Fed by the notify sockets and mirrored
    /// between live potty instances; rendered as a floating overlay in the chrome.
    pending: HashMap<FeedKey, Pending>,

    /// Panes whose backend is a remote session — `reconcile_terms` must not spawn a local PTY for
    /// them, and closing them sends a `Close` frame rather than dropping a PTY.
    remote_panes: std::collections::HashSet<PaneId>,
    /// One-shot startup directories for local panes created from an existing pane.
    pending_cwds: HashMap<PaneId, PathBuf>,
    /// Live SSH connections, keyed by `ConnId`. Holds the per-connection id map and counter.
    connections: HashMap<ConnId, Connection>,
    /// SSH attempts that have been started but have not reached the remote protocol's `Ready`.
    connect_progress: HashMap<ConnId, ConnectProgress>,
    /// Connections the user cancelled; late events from their threads are ignored.
    cancelled_conns: std::collections::HashSet<ConnId>,
    /// Allocates `ConnId`s.
    next_conn_id: ConnId,
    /// Pending auth prompts from remote connections, awaiting the user (host-key approval, …).
    /// Each carries a reply channel back to the blocked connection thread.
    auth_prompts: Vec<AuthPrompt>,
    /// Text-field buffers for the active `AuthPrompt::Text` dialog (one per prompt field).
    auth_inputs: Vec<String>,
    /// Whether the current IME composition emitted a preedit event. Wayland can also emit bare
    /// commits for ordinary text; those need a different egui input path (see `window_event`).
    ime_had_preedit: bool,
    /// Whether the "Connect to host…" dialog is open, and its host-field buffer.
    show_connect: bool,
    connect_host: String,
    connect_name: String,
    /// Connect-dialog checkbox: use `potty-session` (persistent multiplexing) vs. a plain SSH shell.
    /// Off by default — most hosts don't run `potty-session`.
    connect_use_session: bool,
    /// A connection error to show in a dialog (instead of stderr).
    error_msg: Option<String>,
    /// Panes lent to agents. Server threads answer agent requests from it.
    shares: Arc<share::Registry<EventProxy>>,
    /// Latest agent activity per shared pane (when, what), for the badge.
    share_activity: HashMap<PaneId, (Instant, &'static str)>,
    /// Whether the feed overlay is currently shown. Auto-opens on a fresh wave of notes, toggled
    /// by the tab-bar bell, hidden by the overlay's close button.
    feed_open: bool,
    /// Once a note has ever arrived, keep the tab bar visible (it hosts the bell) for the rest of
    /// the session — so the content doesn't jump as notifications come and go.
    chrome_latched: bool,
}

/// The backend sets to try, in order: the configured preference first, then everything.
///
/// The fallback is the point — a preferred backend that can't produce a device on someone
/// else's machine must not stop potty from starting.
fn backend_chain(cfg: &Config) -> Vec<wgpu::Backends> {
    let pref = match cfg.gpu_backend.trim().to_ascii_lowercase().as_str() {
        "dx12" | "d3d12" => Some(wgpu::Backends::DX12),
        "vulkan" | "vk" => Some(wgpu::Backends::VULKAN),
        "gl" | "gles" | "opengl" => Some(wgpu::Backends::GL),
        "auto" | "" => None,
        other => {
            log_diag(&format!(
                "unknown gpu_backend {other:?} - falling back to auto"
            ));
            None
        }
    };
    match pref {
        Some(b) => vec![b, wgpu::Backends::all()],
        None => vec![wgpu::Backends::all()],
    }
}

/// Build the GPU stack, trying each backend set in `backend_chain` until one works.
fn build_gpu(
    window: Arc<Window>,
    display: &winit::event_loop::OwnedDisplayHandle,
    cfg: &Config,
    scale: f32,
) -> Result<WindowState, String> {
    let mut last = "no backend available".to_string();
    for backends in backend_chain(cfg) {
        match pollster::block_on(WindowState::new(
            window.clone(),
            display.clone(),
            backends,
            scale,
        )) {
            Ok(state) => return Ok(state),
            Err(e) => last = format!("{backends:?} — {e}"),
        }
    }
    Err(last)
}

/// Push every renderer-affecting config value (palette, effects, font) into a freshly built
/// `GridRenderer`. Shared by first-time setup and by the post-device-loss rebuild, which starts
/// from a brand-new renderer and so must re-apply the font too — unlike `apply_config`, which
/// only touches the font when it actually changed.
fn apply_gpu_config(state: &mut WindowState, cfg: &Config, scale: f32) {
    state.grid.set_palette(cfg.palette());
    state.grid.set_fade(cfg.text_fade);
    state.grid.set_phosphor(cfg.phosphor);
    state.grid.set_smear(cfg.cursor_smear);
    state.grid.set_focus_dim(cfg.focus_dim);
    state.grid.set_smooth_scroll(cfg.smooth_scroll);
    state.grid.set_crt(cfg.crt_scanlines, cfg.crt_glow);
    state.grid.set_visual_bell(cfg.visual_bell);
    state.grid.set_copy_flash(cfg.copy_flash);
    state.grid.set_exit_aura(cfg.exit_aura);
    state.grid.set_font(
        cfg.font_family.clone(),
        cfg.font_size * scale,
        cfg.font_size * 1.2 * scale,
    );
}

impl App {
    fn new(
        proxy: EventLoopProxy<UserEvent>,
        instance_id: String,
        notify_sock: PathBuf,
        notify_paths: Vec<PathBuf>,
    ) -> Self {
        let shares = Arc::new(share::Registry::new(&instance_id));
        let share_proxy = proxy.clone();
        if let Err(e) = share::serve(
            shares.clone(),
            Arc::new(move |e| {
                let _ = share_proxy.send_event(UserEvent::Share(e));
            }),
        ) {
            eprintln!("potty: pane sharing disabled ({e})");
        }
        Self {
            proxy,
            instance_id,
            notify_sock,
            notify_paths,
            state: None,
            window: None,
            display_handle: None,
            gpu_retry_at: None,
            gpu_backoff: GPU_RETRY,
            gpu_fail_streak: 0,
            last_rebuild: None,
            terms: HashMap::new(),
            mods: Modifiers::default(),
            egui_ctx: egui::Context::default(),
            egui_state: None,
            egui_renderer: None,
            egui_repaint_at: None,
            workspace: Workspace::new(),
            last_dims: Dims { cols: 80, rows: 24 },
            cell_w: 9.0,
            cell_h: 18.0,
            config: Config::default(),
            config_path: config::config_path(),
            font_families: Vec::new(),
            scale: 1.0,
            _watcher: None,
            pane_px: Vec::new(),
            mouse_px: (0.0, 0.0),
            wheel_rest: 0.0,
            mouse_pane: None,
            selecting: false,
            last_click: None,
            click_count: 0,
            mouse_held: None,
            last_report_cell: None,
            clipboard: None,
            window_title: String::new(),
            menu_open: false,
            context_menu_pane: None,
            show_settings: false,
            settings_page: SettingsPage::Font,
            shortcut_capture: None,
            overview: overview::Overview::live(),
            overview_remote: HashMap::new(),
            contexts: None,
            items: None,
            watcher: None,
            nudges: potty::nudge::Tracker::default(),
            context_remote: HashMap::new(),
            context_panes: HashMap::new(),
            dirty: std::collections::HashSet::new(),
            visible: std::collections::HashSet::new(),
            last_rect: HashMap::new(),
            divider_px: Vec::new(),
            blink_on: true,
            blink_next: None,
            animating: std::collections::HashSet::new(),
            last_focus: 0,
            pending: HashMap::new(),
            feed_open: false,
            chrome_latched: false,
            remote_panes: std::collections::HashSet::new(),
            pending_cwds: HashMap::new(),
            connections: HashMap::new(),
            connect_progress: HashMap::new(),
            cancelled_conns: std::collections::HashSet::new(),
            next_conn_id: 0,
            auth_prompts: Vec::new(),
            auth_inputs: Vec::new(),
            ime_had_preedit: false,
            show_connect: false,
            connect_host: String::new(),
            connect_name: String::new(),
            connect_use_session: false,
            error_msg: None,
            shares,
            share_activity: HashMap::new(),
        }
    }

    /// Whether the focused pane's cursor is currently set to blink (config default or a program's
    /// DECSCUSR), and visible. Drives the blink timer in `about_to_wait`.
    fn focused_cursor_blinks(&self) -> bool {
        self.focused_arc().is_some_and(|t| {
            let g = t.lock().unwrap();
            g.cursor_style().blinking && g.mode().contains(TermMode::SHOW_CURSOR)
        })
    }

    /// Return the cursor to its solid phase and restart the blink cycle — called on focused-pane
    /// activity so the cursor never blinks out mid-keystroke.
    fn reset_blink(&mut self) {
        self.blink_on = true;
        self.blink_next = None;
    }

    /// A first-hop note belongs to this GUI process unless the sender already stamped it. Apply it
    /// locally and mirror it to sibling potty instances.
    fn on_local_note(&mut self, note: feed::Note) {
        let note = self.owned_note(note);
        self.apply_note(note.clone(), None);
        self.broadcast_instance_message(&feed::InstanceMessage::Note { note });
    }

    /// A note forwarded by another potty process: apply it only. Rebroadcasting would loop.
    fn on_peer_note(&mut self, note: feed::Note) {
        if note.kind == feed::Kind::Raise
            && self.pending.keys().any(|key| {
                self.key_is_local(key) && key.host == note.host && key.session == note.session
            })
        {
            return;
        }
        self.apply_note(note, None);
    }

    fn owned_note(&self, mut note: feed::Note) -> feed::Note {
        if note.instance.is_none() {
            note.instance = Some(self.instance_id.clone());
        }
        note
    }

    /// Fold an attention note into the feed: a `raise` inserts/refreshes the session, a `clear`
    /// removes it. Keyed by `FeedKey` so re-raises update in place rather than pile up.
    fn apply_note(&mut self, note: feed::Note, remote_origin: Option<RemoteNoteOrigin>) {
        let key = FeedKey::from_note(&note);
        match note.kind {
            feed::Kind::Raise => {
                // A fresh wave (nothing was waiting) pops the feed open; mid-wave re-raises don't
                // re-pop it if the user has hidden it. The overview also suppresses auto-open,
                // but explicit bell access still works. Either way the tab bar latches on.
                let was_empty = self.pending.is_empty();
                if self.key_is_local(&key) {
                    let self_id = self.instance_id.as_str();
                    self.pending.retain(|other, _| {
                        other.host != key.host
                            || other.session != key.session
                            || other
                                .instance
                                .as_deref()
                                .is_none_or(|instance| instance == self_id)
                    });
                }
                self.pending.insert(
                    key,
                    Pending {
                        tool: note.tool,
                        message: note.message,
                        host: note.host,
                        cwd: note.cwd,
                        pane: note.pane,
                        zellij: note.zellij,
                        remote_origin,
                        since: Instant::now(),
                    },
                );
                self.chrome_latched = true;
                if was_empty && !(self.overview.enabled && self.overview.open) {
                    self.feed_open = true;
                }
            }
            feed::Kind::Clear => {
                self.remove_pending_key(&key);
            }
        }
        self.request_redraw();
    }

    fn key_is_local(&self, key: &FeedKey) -> bool {
        key.instance
            .as_deref()
            .is_none_or(|instance| instance == self.instance_id)
    }

    fn remove_pending_key(&mut self, key: &FeedKey) -> bool {
        let changed = self.pending.remove(key).is_some();
        if changed && self.pending.is_empty() {
            self.feed_open = false;
        }
        changed
    }

    fn dismiss_note(&mut self, key: FeedKey, broadcast: bool) {
        self.clear_remote_note_for_key(&key);
        let changed = self.remove_pending_key(&key);
        if broadcast {
            self.broadcast_dismiss(&key);
        }
        if changed {
            self.request_redraw();
        }
    }

    fn clear_remote_note_for_key(&self, key: &FeedKey) {
        let Some(origin) = self
            .pending
            .get(key)
            .and_then(|pending| pending.remote_origin.clone())
        else {
            return;
        };
        let Some(outbound) = self
            .connections
            .get(&origin.conn)
            .map(|conn| conn.outbound.clone())
        else {
            return;
        };
        let mut note = origin.note;
        note.kind = feed::Kind::Clear;
        if let Ok(json) = serde_json::to_string(&note) {
            let _ = outbound.try_send(Frame::Control(Control::Notify { json }));
        }
    }

    /// Drop any feed entries owned by `pane` (the user landed on it, so it no longer needs
    /// flagging). Returns whether anything was removed.
    fn clear_pending_for_pane(&mut self, pane: PaneId) -> bool {
        let keys: Vec<FeedKey> = self
            .pending
            .iter()
            .filter(|(key, pending)| self.key_is_local(key) && pending.pane == Some(pane))
            .map(|(key, _)| key.clone())
            .collect();
        for key in &keys {
            self.clear_remote_note_for_key(key);
            self.remove_pending_key(key);
            self.broadcast_dismiss(key);
        }
        !keys.is_empty()
    }

    /// Build the display-ready feed rows for the chrome, newest first.
    fn feed_items(&self) -> Vec<FeedItem> {
        let now = Instant::now();
        let mut rows: Vec<(Instant, FeedItem)> = self
            .pending
            .iter()
            .map(|(key, p)| {
                (
                    p.since,
                    FeedItem {
                        key: key.clone(),
                        tool: p.tool,
                        label: feed_label(&p.host, &p.cwd, p.zellij.as_ref()),
                        message: p.message.clone(),
                        age: human_age(now.saturating_duration_since(p.since)),
                        pane: p.pane,
                        can_activate: p.pane.is_some()
                            || key
                                .instance
                                .as_deref()
                                .is_some_and(|instance| instance != self.instance_id),
                    },
                )
            })
            .collect();
        rows.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
        rows.into_iter().map(|(_, it)| it).collect()
    }

    fn connect_profile_views(&self) -> Vec<ConnectProfileView> {
        let mut rows: Vec<(u64, ConnectProfileView)> = self
            .config
            .profiles
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.host.trim().is_empty())
            .map(|(index, p)| {
                let detail = profile_target(p);
                let label = p
                    .name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(detail.as_str())
                    .to_string();
                (
                    p.last_connected.unwrap_or(0),
                    ConnectProfileView {
                        index,
                        label,
                        detail,
                        use_potty_session: p.use_potty_session,
                    },
                )
            })
            .collect();
        rows.sort_by_key(|(ts, _)| std::cmp::Reverse(*ts));
        rows.into_iter().map(|(_, row)| row).collect()
    }

    fn connect_progress_views(&self) -> Vec<ConnectProgressView> {
        let mut rows: Vec<(&ConnId, &ConnectProgress)> = self.connect_progress.iter().collect();
        rows.sort_by_key(|(_, p)| p.started);
        rows.into_iter()
            .map(|(conn, p)| ConnectProgressView {
                conn: *conn,
                label: p.label.clone(),
                detail: p.detail.clone(),
                elapsed: p.started.elapsed(),
            })
            .collect()
    }

    fn set_connect_progress(&mut self, conn: ConnId, detail: impl Into<String>) {
        if let Some(progress) = self.connect_progress.get_mut(&conn) {
            progress.detail = detail.into();
            self.request_redraw();
        }
    }

    fn use_connect_profile(&mut self, index: usize) {
        let Some(profile) = self.config.profiles.get(index) else {
            return;
        };
        self.connect_host = profile_target(profile);
        self.connect_name = profile.name.clone().unwrap_or_default();
        self.connect_use_session = profile.use_potty_session;
        self.request_redraw();
    }

    fn remember_connection_profile(&mut self, conn: ConnId) {
        let Some(c) = self.connections.get(&conn) else {
            return;
        };
        if c.remembered {
            return;
        }
        let target = c.target.clone();
        let name = c.display_name.clone();
        let use_potty_session = !c.ephemeral;
        let now = unix_secs();

        if let Some(profile) = self
            .config
            .profiles
            .iter_mut()
            .find(|p| p.user == target.user && p.host == target.host && p.port == target.port)
        {
            if name.is_some() {
                profile.name = name;
            }
            profile.use_potty_session = use_potty_session;
            profile.last_connected = Some(now);
        } else {
            self.config.profiles.push(ConnectionProfile {
                name,
                user: target.user,
                host: target.host,
                port: target.port,
                use_potty_session,
                env: Default::default(),
                last_connected: Some(now),
            });
        }
        self.config
            .profiles
            .sort_by_key(|p| std::cmp::Reverse(p.last_connected.unwrap_or(0)));
        self.config.profiles.truncate(32);
        self.config.save(&self.config_path);
        if let Some(c) = self.connections.get_mut(&conn) {
            c.remembered = true;
        }
    }

    fn remote_env_for(&self, target: &RemoteTarget) -> std::collections::BTreeMap<String, String> {
        let mut env = potty::term_env::defaults();
        if let Some(profile_env) = self
            .config
            .profiles
            .iter()
            .find(|p| p.user == target.user && p.host == target.host && p.port == target.port)
            .map(|p| p.env.clone())
        {
            env.extend(profile_env);
        }
        env
    }

    /// Activate a feed row clicked in this process. If the owner is another live potty instance,
    /// ask it to focus its own pane/window; if the owner socket is stale, clear the mirrored row.
    fn activate_note(&mut self, key: FeedKey, pane: Option<PaneId>) {
        if let Some(owner) = key.instance.as_deref()
            && owner != self.instance_id
        {
            let sent = self.send_instance_message_to(
                owner,
                &feed::InstanceMessage::Focus {
                    instance: key.instance.clone(),
                    host: key.host.clone(),
                    session: key.session.clone(),
                    pane,
                },
            );
            if !sent {
                self.dismiss_note(key, true);
            }
            return;
        }
        self.activate_local_note(key, pane, true);
    }

    /// Focus a local pane/window for a feed row. If the pane no longer exists, the row is still
    /// cleared; otherwise stale pane ids become impossible to remove by clicking the card.
    fn activate_local_note(&mut self, key: FeedKey, pane: Option<PaneId>, broadcast: bool) {
        if let Some(pane) = pane
            && let Some(i) = self.workspace.tab_of(pane)
        {
            self.workspace.active = i;
            self.workspace.tabs[i].focus = pane;
        }
        self.raise_window();
        self.dismiss_note(key, broadcast);
        self.request_redraw();
    }

    fn on_peer_focus(
        &mut self,
        instance: Option<String>,
        host: String,
        session: String,
        pane: Option<PaneId>,
    ) {
        let key = FeedKey {
            instance,
            host,
            session,
        };
        let pane = pane.or_else(|| self.pending.get(&key).and_then(|pending| pending.pane));
        self.activate_local_note(key, pane, true);
    }

    fn on_peer_dismiss(&mut self, instance: Option<String>, host: String, session: String) {
        self.dismiss_note(
            FeedKey {
                instance,
                host,
                session,
            },
            false,
        );
    }

    fn raise_window(&self) {
        if let Some(state) = self.state.as_ref() {
            state.window.set_minimized(false);
            state.window.focus_window();
            state
                .window
                .request_user_attention(Some(UserAttentionType::Informational));
        }
    }

    fn broadcast_dismiss(&self, key: &FeedKey) {
        self.broadcast_instance_message(&feed::InstanceMessage::Dismiss {
            instance: key.instance.clone(),
            host: key.host.clone(),
            session: key.session.clone(),
        });
    }

    fn broadcast_instance_message(&self, msg: &feed::InstanceMessage) {
        for path in feed::instance_socket_paths() {
            if self.notify_paths.iter().any(|owned| owned == &path) {
                continue;
            }
            // A socket nobody answers on is a crashed instance's leftover (pipes vanish by
            // themselves).
            if send_instance_message(&path, msg).is_err() {
                #[cfg(unix)]
                let _ = std::fs::remove_file(path);
            }
        }
    }

    fn send_instance_message_to(&self, instance: &str, msg: &feed::InstanceMessage) -> bool {
        let path = feed::instance_socket_path(instance);
        let sent = send_instance_message(&path, msg).is_ok();
        #[cfg(unix)]
        if !sent {
            let _ = std::fs::remove_file(path);
        }
        sent
    }

    /// Flag a pane's render as stale, and ask for a redraw if that pane is on screen.
    fn touch(&mut self, id: PaneId) {
        self.dirty.insert(id);
        if self.visible.contains(&id) {
            self.request_redraw();
        }
    }

    /// A shell-integrated command finished (OSC 133) — pulse the pane's exit-status aura.
    fn on_command_exit(&mut self, id: PaneId, code: i32) {
        if let Some(state) = self.state.as_mut() {
            state.grid.exit_pulse(id, code == 0);
        }
        self.touch(id);
    }

    /// Physical line height for a logical point size.
    fn line_px(&self, size: f32) -> f32 {
        size * 1.2 * self.scale
    }

    /// The focused pane id (the keyboard target).
    fn focus(&self) -> PaneId {
        self.workspace.active_tab().focus
    }

    /// A cloned handle to a pane's grid (cloning the Arc, so callers don't borrow `self.terms`).
    fn arc(&self, id: PaneId) -> Option<SharedTerm> {
        self.terms.get(&id).map(|t| t.term.clone())
    }

    fn focused_arc(&self) -> Option<SharedTerm> {
        self.arc(self.focus())
    }

    fn pane_cwd(&self, id: PaneId) -> Option<PathBuf> {
        match self.terms.get(&id).map(|t| &t.backend) {
            Some(Backend::Local {
                master, child_pid, ..
            }) => pty_cwd(master.as_ref(), *child_pid),
            _ => None,
        }
    }

    /// Spawn a PTY + Term + reader thread for a pane, sized at `dims`.
    fn spawn_terminal(&mut self, id: PaneId, dims: Dims) {
        let cwd = self.pending_cwds.remove(&id).filter(|p| valid_cwd(p));
        let term: SharedTerm = Arc::new(Mutex::new(Term::new(
            term_config(&self.config),
            &dims,
            EventProxy {
                proxy: self.proxy.clone(),
                pane: id,
            },
        )));

        let pty = portable_pty::native_pty_system();
        let pair = pty
            .openpty(portable_pty::PtySize {
                rows: dims.rows as u16,
                cols: dims.cols as u16,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let shell = default_shell(&self.config);
        // Default title until the program sets one: the shell's basename (e.g. "zsh").
        let default_title = std::path::Path::new(&shell)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("shell")
            .to_string();
        let mut cmd = portable_pty::CommandBuilder::new(shell);
        // Declare what we actually emulate so terminfo-driven apps (mc, ncurses) agree with
        // the escape sequences we send (e.g. application cursor keys). COLORTERM is the widely
        // used true-color hint for apps that keep TERM at xterm-256color.
        cmd.env(potty::term_env::TERM_VAR, potty::term_env::TERM_VALUE);
        cmd.env(
            potty::term_env::COLORTERM_VAR,
            potty::term_env::COLORTERM_VALUE,
        );
        // Attention feed: tell child tools where to send notes (`potty-notify` connects here) and
        // which pane they live in (for exact jump-to-focus).
        cmd.env(feed::ENV_SOCK, &self.notify_sock);
        cmd.env(feed::ENV_PANE, id.to_string());
        cmd.env(feed::ENV_INSTANCE, &self.instance_id);
        if let Some(cwd) = &cwd {
            cmd.cwd(cwd.as_os_str());
            cmd.env("PWD", cwd.as_os_str());
        }
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        let child_pid = child.process_id();
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();

        let reader_term = term.clone();
        let proxy = self.proxy.clone();
        let wake_pending = Arc::new(AtomicBool::new(false));
        let reader_wake = wake_pending.clone();
        let marks = Arc::new(Mutex::new(share::Marks::default()));
        let reader_marks = marks.clone();
        thread::spawn(move || {
            let mut parser = Processor::<StdSyncHandler>::new();
            let mut osc = potty::osc133::Scanner::default();
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let codes = share::feed(
                            &mut parser,
                            &reader_term,
                            &mut osc,
                            &reader_marks,
                            &buf[..n],
                        );
                        for code in codes {
                            let _ = proxy.send_event(UserEvent::CommandExit(id, code));
                        }
                        // Only wake the main loop if it hasn't an unhandled wake already —
                        // a flooding program (e.g. `yes`) thus can't spam it one event per read.
                        if !reader_wake.swap(true, Ordering::AcqRel) {
                            let _ = proxy.send_event(UserEvent::Wake(id));
                        }
                    }
                }
            }
        });

        // Close the pane when the shell exits. We wait on the child process rather than the
        // reader's EOF: on Windows ConPTY often keeps the output pipe open after the child
        // exits, so the reader never sees EOF — but the process handle still signals. (On unix
        // this fires at the same time as the reader EOF; PaneExited is idempotent.)
        let exit_proxy = self.proxy.clone();
        thread::spawn(move || {
            let _ = child.wait();
            let _ = exit_proxy.send_event(UserEvent::PaneExited(id));
        });

        self.terms.insert(
            id,
            Terminal {
                term,
                backend: Backend::Local {
                    writer,
                    master: pair.master,
                    child_pid,
                },
                dims,
                title: default_title.clone(),
                default_title,
                wake_pending,
                marks,
            },
        );
        self.dirty.insert(id); // never rendered yet → prepare on first sight
    }

    /// Keep the live terminals in lock-step with the pane tree: spawn one for every leaf that
    /// lacks a terminal, and drop terminals for panes that no longer exist (closing their PTY,
    /// which ends the reader thread). Called after any action that mutates the tree.
    fn reconcile_terms(&mut self) {
        let live = self.workspace.all_leaves();
        for id in &live {
            // Remote panes get their Terminal at connect time — never spawn a local PTY for them.
            if !self.terms.contains_key(id) && !self.remote_panes.contains(id) {
                self.spawn_terminal(*id, self.last_dims);
            }
        }
        // A restore pane has a Terminal and route as soon as `Restore` arrives, but is absent from
        // the workspace until `Ready` — and a live-adopted pane (another client opened it) until
        // the owner's next `LayoutTree` places it. Keep both alive across redraws; otherwise
        // reconciliation sends `Close`, kills the remote process, and drops the whole connection.
        let restoring: std::collections::HashSet<PaneId> = self
            .connections
            .values()
            .flat_map(|c| {
                let pre_ready = (!c.ready).then_some(&c.restore_panes);
                pre_ready
                    .into_iter()
                    .flatten()
                    .map(|(_, local)| *local)
                    .chain(c.adopting.iter().copied())
            })
            .collect();
        let removed = stale_terminal_ids(self.terms.keys().copied(), &live, &restoring);
        for id in removed {
            // A remote pane closed via the UI: tell the remote to kill its shell.
            if let Some(Backend::Remote {
                outbound,
                remote_id,
                ..
            }) = self.terms.get(&id).map(|t| &t.backend)
            {
                let _ = outbound.try_send(Frame::Control(Control::Close { pane: *remote_id }));
            }
            self.drop_remote_route(id);
            self.terms.remove(&id);
            self.remote_panes.remove(&id);
            self.pending_cwds.remove(&id);
            self.dirty.remove(&id);
            self.last_rect.remove(&id);
            if let Some(state) = self.state.as_mut() {
                state.grid.forget_pane(id);
            }
        }
    }

    /// Remove a pane (its local shell exited, its remote pane reported `Exited`, or the UI closed
    /// it). Exits the app once no panes remain.
    fn close_pane(&mut self, event_loop: &ActiveEventLoop, id: PaneId) {
        self.drop_remote_route(id);
        self.terms.remove(&id);
        self.remote_panes.remove(&id);
        self.pending_cwds.remove(&id);
        self.dirty.remove(&id);
        if let Some(state) = self.state.as_mut() {
            state.grid.forget_pane(id);
        }
        self.workspace.remove_pane(id);
        if self.terms.is_empty() {
            event_loop.exit();
        } else {
            self.request_redraw();
        }
    }

    /// Detach the focused pane's remote session, if it is one: drop its tabs/panes locally and
    /// disconnect, but leave the daemon's shells running so the session can be reattached later.
    fn detach_focused_session(&mut self) {
        let focus = self.workspace.active_tab().focus;
        if let Some(Backend::Remote { conn, .. }) = self.terms.get(&focus).map(|t| &t.backend) {
            let conn = *conn;
            self.detach_connection(conn);
        }
    }

    /// Tear down connection `conn` locally *without* killing its remote shells. Unlike closing
    /// panes, we remove each pane's `Terminal` directly (so `reconcile_terms` sends no `Close`) and
    /// drop the `Connection`. With every outbound `Sender` gone, the writer signals channel EOF and
    /// the daemon detaches with its panes intact — ready to reattach. Keeps potty alive with a
    /// fresh local tab if this emptied the workspace.
    /// The Cancel button on a connection in progress: stop its thread, drop anything it already
    /// set up, and ignore whatever it still sends.
    fn cancel_connect(&mut self, conn: ConnId) {
        if let Some(progress) = self.connect_progress.remove(&conn) {
            progress.cancel.store(true, Ordering::Release);
        }
        self.cancelled_conns.insert(conn);
        if self.connections.contains_key(&conn) {
            self.detach_connection(conn);
        }
        // Auth dialogs belong to connections in progress. With none left, close them: dropping
        // their reply channels answers "cancelled" to the waiting thread.
        if self.connect_progress.is_empty() {
            self.auth_prompts.clear();
            self.auth_inputs.clear();
        }
        self.request_redraw();
    }

    fn detach_connection(&mut self, conn: ConnId) {
        let locals: Vec<PaneId> = self
            .connections
            .get(&conn)
            .map(|c| c.routes.values().copied().collect())
            .unwrap_or_default();
        for local in locals {
            self.terms.remove(&local);
            self.remote_panes.remove(&local);
            self.pending_cwds.remove(&local);
            self.dirty.remove(&local);
            self.last_rect.remove(&local);
            if let Some(state) = self.state.as_mut() {
                state.grid.forget_pane(local);
            }
            self.workspace.remove_pane(local);
        }
        self.connections.remove(&conn); // last Sender drops → writer EOFs → daemon keeps its panes
        self.connect_progress.remove(&conn);
        if self.workspace.tabs.is_empty() {
            self.workspace.new_tab();
        }
        self.request_redraw();
    }

    fn focus_connection(&mut self, conn: ConnId) -> bool {
        let locals: Vec<PaneId> = self
            .connections
            .get(&conn)
            .map(|c| c.routes.values().copied().collect())
            .unwrap_or_default();
        for local in locals {
            if let Some(tab) = self.workspace.tab_of(local) {
                self.workspace.active = tab;
                self.workspace.tabs[tab].focus = local;
                self.request_redraw();
                return true;
            }
        }
        false
    }

    fn focus_existing_persistent_target(&mut self, target: &RemoteTarget) -> bool {
        if self
            .connect_progress
            .values()
            .any(|progress| &progress.target == target)
        {
            self.error_msg = Some(format!("Already connecting to {}.", target.label()));
            self.request_redraw();
            return true;
        }
        let conn = self
            .connections
            .iter()
            .find_map(|(conn, c)| (!c.ephemeral && &c.target == target).then_some(*conn));
        let Some(conn) = conn else {
            return false;
        };
        if !self.focus_connection(conn) {
            self.error_msg = Some(format!("Already connecting to {}.", target.label()));
            self.request_redraw();
        }
        true
    }

    /// Spawn the russh client for `cfg` on its own thread (a current-thread tokio runtime). On
    /// success it forwards the remote's frames back to this loop as `UserEvent`s; on failure it
    /// reports `RemoteError`. Per-connection threads mean an auth prompt can block *this*
    /// connection (while the UI keeps rendering the dialog) without stalling anything else.
    /// `use_session` → exec `potty-session` (persistent multiplexing); otherwise a plain SSH shell
    /// (`shell_session`, no persistence). Both speak the same protocol back, so the rest is shared.
    fn connect_remote(
        &mut self,
        cfg: remote::SshConfig,
        auth: Arc<dyn remote::Authenticator>,
        command: String,
        display_name: Option<String>,
        use_session: bool,
    ) {
        let conn = self.next_conn_id;
        self.next_conn_id += 1;
        let target = RemoteTarget {
            user: cfg.user.clone(),
            host: cfg.host.clone(),
            port: cfg.port,
            command: command.clone(),
        };
        let target_label = target.label();
        let cancel = Arc::new(AtomicBool::new(false));
        self.connect_progress.insert(
            conn,
            ConnectProgress {
                target: target.clone(),
                label: display_name.clone().unwrap_or_else(|| target_label.clone()),
                detail: if cfg.host.starts_with("tsh ") {
                    "Teleport: logging in / connecting — complete MFA in your browser".into()
                } else {
                    format!("Connecting to {target_label} over SSH")
                },
                started: Instant::now(),
                cancel: cancel.clone(),
            },
        );
        self.request_redraw();
        let proxy = self.proxy.clone();
        thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = proxy.send_event(UserEvent::RemoteError {
                        conn: Some(conn),
                        msg: format!("could not start SSH runtime: {e}"),
                    });
                    return;
                }
            };
            rt.block_on(async move {
                remote::sshdbg(format!(
                    "gui: connecting to {}:{} (potty-session: {use_session})",
                    cfg.host, cfg.port
                ));
                let result = if cfg.host.starts_with("tsh ") {
                    remote::connect_tsh(&cfg, &command, &cancel)
                } else {
                    let connect = async {
                        if use_session {
                            remote::connect_and_exec(&cfg, auth, &command).await
                        } else {
                            remote::shell_session(&cfg, auth).await
                        }
                    };
                    tokio::select! {
                        r = connect => r,
                        _ = remote::until_cancelled(&cancel) => Err(remote::cancelled()),
                    }
                };
                // Cancelled: say nothing more; dropping the result closes any session.
                if cancel.load(Ordering::Acquire) {
                    remote::sshdbg("gui: connect cancelled");
                    return;
                }
                match result {
                    Ok((session, outbound, mut rx)) => {
                        remote::sshdbg("gui: transport ready — handing to UI thread");
                        // Hand the sole outbound `Sender` to the UI thread. Once it (and the per-pane
                        // clones) drop — the connection's last pane closed — the writer signals EOF
                        // and the remote tears down; this loop then ends as the channel closes.
                        let connected = UserEvent::RemoteConnected {
                            conn,
                            target: target.clone(),
                            display_name: display_name.clone(),
                            outbound,
                            ephemeral: !use_session,
                        };
                        if proxy.send_event(connected).is_err() {
                            return;
                        }
                        // Track whether the remote ever greeted us. If the channel closes before a
                        // `Welcome`, the remote command never ran the protocol — almost always
                        // `potty-session` missing on the host — so surface that instead of silently
                        // leaving a dead, paneless connection.
                        let mut greeted = false;
                        // Cancelling during the handshake or restore stops waiting for frames;
                        // dropping the session then ends the transport (and a `tsh` process).
                        while let Some(frame) = tokio::select! {
                            f = rx.recv() => f,
                            _ = remote::until_cancelled(&cancel) => None,
                        } {
                            greeted |= matches!(frame, Frame::Control(Control::Welcome { .. }));
                            if matches!(frame, Frame::Control(_)) {
                                remote::sshdbg(format!("gui: recv {frame:?}"));
                            }
                            if proxy.send_event(UserEvent::RemoteFrame(conn, frame)).is_err() {
                                break;
                            }
                        }
                        remote::sshdbg(format!(
                            "gui: frame stream ended (greeted: {greeted})"
                        ));
                        if cancel.load(Ordering::Acquire) {
                            return;
                        }
                        if !greeted {
                            let detail = session.stderr();
                            let msg = if detail.is_empty() {
                                format!(
                                    "{}: the session ended before it started — is `potty-session` \
                                     installed and on PATH on the host? (set `remote_command` in the \
                                     config to its path if so)",
                                    cfg.host
                                )
                            } else {
                                format!("{}: could not start the remote session — {detail}", cfg.host)
                            };
                            let _ = proxy.send_event(UserEvent::RemoteError { conn: Some(conn), msg });
                        } else {
                            let _ = proxy.send_event(UserEvent::RemoteDisconnected {
                                conn,
                                msg: format!("{}: remote session disconnected", cfg.host),
                            });
                        }
                        drop(session); // keep the SSH session alive until the stream ends
                    }
                    Err(e) => {
                        remote::sshdbg(format!("gui: connect failed: {e}"));
                        let _ = proxy.send_event(UserEvent::RemoteError {
                            conn: Some(conn),
                            msg: e.to_string(),
                        });
                    }
                }
            });
        });
    }

    /// A connection authenticated: register it and greet the daemon. We then wait for its restore
    /// burst — `Ready` decides whether to open a fresh pane (see `on_remote_frame`).
    fn on_remote_connected(
        &mut self,
        conn: ConnId,
        target: RemoteTarget,
        display_name: Option<String>,
        outbound: tokio::sync::mpsc::Sender<Frame>,
        ephemeral: bool,
    ) {
        remote::sshdbg(format!(
            "gui: RemoteConnected (ephemeral: {ephemeral}) — sending Hello"
        ));
        let _ = outbound.try_send(Frame::Control(Control::Hello {
            version: proto::PROTOCOL_VERSION,
        }));
        self.set_connect_progress(
            conn,
            if ephemeral {
                "Opening remote shell"
            } else {
                "Restoring potty-session"
            },
        );
        self.connections.insert(
            conn,
            Connection {
                target,
                display_name,
                outbound,
                next_remote_id: 1,
                routes: HashMap::new(),
                ephemeral,
                ready: false,
                client_id: 0,
                focus_owner: 0,
                adopting: std::collections::HashSet::new(),
                restore_panes: Vec::new(),
                restore_layout: None,
                pushed_layout: None,
                remembered: false,
            },
        );
    }

    /// Wire a local pane `local` to `conn`'s daemon pane `remote_id`. `open` → the daemon doesn't
    /// have it yet (send `Open`); otherwise we're adopting a restored pane.
    fn wire_remote_pane(
        &mut self,
        conn: ConnId,
        remote_id: u64,
        local: PaneId,
        open: bool,
        cwd_from: Option<u64>,
    ) {
        remote::sshdbg(format!(
            "gui: wiring pane local {local} ↔ remote {remote_id} (open: {open})"
        ));
        let (label, outbound) = match self.connections.get_mut(&conn) {
            Some(c) => {
                c.routes.insert(remote_id, local);
                c.next_remote_id = c.next_remote_id.max(remote_id + 1);
                (
                    c.display_name
                        .clone()
                        .unwrap_or_else(|| c.target.host.clone()),
                    c.outbound.clone(),
                )
            }
            None => return,
        };
        let dims = self.last_dims;
        let term: SharedTerm = Arc::new(Mutex::new(Term::new(
            term_config(&self.config),
            &dims,
            EventProxy {
                proxy: self.proxy.clone(),
                pane: local,
            },
        )));
        self.terms.insert(
            local,
            Terminal {
                term,
                backend: Backend::Remote {
                    conn,
                    remote_id,
                    label,
                    outbound: outbound.clone(),
                    parser: Box::new(Processor::new()),
                    osc: potty::osc133::Scanner::default(),
                },
                dims,
                title: "shell".into(),
                default_title: "shell".into(),
                wake_pending: Arc::new(AtomicBool::new(false)),
                marks: Arc::new(Mutex::new(share::Marks::default())),
            },
        );
        self.remote_panes.insert(local);
        if open {
            let _ = outbound.try_send(Frame::Control(Control::Open {
                pane: remote_id,
                cols: dims.cols as u16,
                rows: dims.rows as u16,
                cwd_from,
            }));
        }
        self.dirty.insert(local);
    }

    /// Open a new pane on `conn` (allocating a fresh daemon id) at local pane `local`.
    fn add_remote_pane(&mut self, conn: ConnId, local: PaneId, cwd_from: Option<u64>) {
        let Some(remote_id) = self.connections.get(&conn).map(|c| c.next_remote_id) else {
            return;
        };
        self.wire_remote_pane(conn, remote_id, local, true, cwd_from);
    }

    /// The connection of the focused pane, if it's remote — so a split or new tab reuses it.
    fn focused_conn(&self) -> Option<ConnId> {
        match self.terms.get(&self.focus()).map(|t| &t.backend) {
            Some(Backend::Remote { conn, .. }) => Some(*conn),
            _ => None,
        }
    }

    /// Split the focused pane. From a remote pane, the new pane is another shell on the *same*
    /// connection; from a local pane, a normal local split (reconcile spawns its PTY).
    fn split_pane(&mut self, split: Split) {
        let focus = self.focus();
        let conn = self.focused_conn();
        let cwd = conn.is_none().then(|| self.pane_cwd(focus)).flatten();
        let cwd_from = conn.and_then(|_| self.remote_id_of(focus));
        self.workspace.split(split);
        let new_id = self.workspace.active_tab().focus;
        if let Some(conn) = conn {
            self.add_remote_pane(conn, new_id, cwd_from);
        } else if let Some(cwd) = cwd {
            self.pending_cwds.insert(new_id, cwd);
        }
    }

    /// New tab. From a remote pane, it's a new tab on the same connection — unless `local` forces
    /// a local shell (the tab bar's "+"); otherwise a local tab inheriting the focused pane's cwd.
    fn new_tab(&mut self, local: bool) {
        let focus = self.focus();
        let conn = if local { None } else { self.focused_conn() };
        let cwd = conn.is_none().then(|| self.pane_cwd(focus)).flatten();
        let cwd_from = conn.and_then(|_| self.remote_id_of(focus));
        self.workspace.new_tab();
        let new_id = self.workspace.active_tab().focus;
        if let Some(conn) = conn {
            self.add_remote_pane(conn, new_id, cwd_from);
        } else if let Some(cwd) = cwd {
            self.pending_cwds.insert(new_id, cwd);
        }
    }

    /// Remove a remote pane's route (and the whole connection once it has no panes left, which
    /// drops its `outbound` and lets the daemon detach). No-op for local panes.
    fn drop_remote_route(&mut self, id: PaneId) {
        let Some(Backend::Remote {
            conn, remote_id, ..
        }) = self.terms.get(&id).map(|t| &t.backend)
        else {
            return;
        };
        let (conn, remote_id) = (*conn, *remote_id);
        if let Some(c) = self.connections.get_mut(&conn) {
            c.routes.remove(&remote_id);
            if c.routes.is_empty() {
                self.connections.remove(&conn);
            }
        }
    }

    /// Feed a frame from connection `conn` into the owning pane, or handle the reattach handshake.
    fn on_remote_frame(&mut self, event_loop: &ActiveEventLoop, conn: ConnId, frame: Frame) {
        match frame {
            Frame::Data {
                pane: remote_id,
                bytes,
            } => {
                let local = self
                    .connections
                    .get(&conn)
                    .and_then(|c| c.routes.get(&remote_id))
                    .copied();
                if let Some(local) = local {
                    let mut codes = Vec::new();
                    if let Some(t) = self.terms.get_mut(&local)
                        && let Backend::Remote { parser, osc, .. } = &mut t.backend
                    {
                        codes = share::feed(parser, &t.term, osc, &t.marks, &bytes);
                    }
                    for code in codes {
                        self.on_command_exit(local, code);
                    }
                    self.touch(local);
                }
            }
            // Adopt an existing daemon pane (its screen replay follows as Data frames). We create
            // its backend now; placement comes from the layout — at `Ready` during the attach
            // restore burst, or from the owner's next `LayoutTree` push for a live adoption
            // (another attached client opened a pane).
            Frame::Control(Control::Restore { pane: remote_id }) => {
                let ready = self.connections.get(&conn).is_some_and(|c| c.ready);
                let local = self.workspace.alloc_pane();
                self.wire_remote_pane(conn, remote_id, local, false, None);
                if let Some(c) = self.connections.get_mut(&conn) {
                    if ready {
                        c.adopting.insert(local);
                    } else {
                        c.restore_panes.push((remote_id, local));
                    }
                }
            }
            // The daemon's layout — stashed and applied at `Ready` during the restore burst, or
            // (once ready) mirrored immediately: another attached client reshaped the session.
            Frame::Control(Control::LayoutTree { json }) => {
                if self.connections.get(&conn).is_some_and(|c| c.ready) {
                    self.apply_remote_layout(conn, &json);
                } else if let Ok(layout) = serde_json::from_str::<proto::Layout>(&json)
                    && let Some(c) = self.connections.get_mut(&conn)
                {
                    c.restore_layout = Some(layout);
                }
            }
            // Uncover a requested saved-context shell only after the daemon confirms it opened.
            Frame::Control(Control::Opened { pane }) => {
                if let Some(local) = self
                    .connections
                    .get(&conn)
                    .and_then(|c| c.routes.get(&pane))
                    && self.context_panes.values().any(|p| p == local)
                    && *local == self.focus()
                    && self.overview.covers_terminal
                {
                    self.overview.open = false;
                    self.request_redraw();
                }
            }
            // Our daemon-assigned client id.
            Frame::Control(Control::Welcome { client, .. }) => {
                if let Some(c) = self.connections.get_mut(&conn) {
                    c.client_id = client;
                }
            }
            // Focus moved (input from some client). If it came to us, the next redraw re-fits our
            // panes to our own geometry; if it left, we stop resizing and follow instead.
            Frame::Control(Control::Focus { owner }) => {
                if let Some(c) = self.connections.get_mut(&conn) {
                    c.focus_owner = owner;
                }
                self.request_redraw();
            }
            // The focused client resized a pane; conform our grid to the PTY (we're a follower —
            // our own `fit_terminal` is suspended while someone else holds focus).
            Frame::Control(Control::Resize {
                pane: remote_id,
                cols,
                rows,
            }) => {
                let local = self
                    .connections
                    .get(&conn)
                    .and_then(|c| c.routes.get(&remote_id))
                    .copied();
                if let Some(local) = local
                    && let Some(t) = self.terms.get_mut(&local)
                {
                    let dims = Dims {
                        cols: (cols as usize).max(1),
                        rows: (rows as usize).max(1),
                    };
                    if t.dims != dims {
                        t.dims = dims;
                        t.term.lock().unwrap().resize(dims);
                        self.dirty.insert(local);
                        self.request_redraw();
                    }
                }
            }
            // Restore burst done: place the restored panes (by layout), or open a fresh pane.
            Frame::Control(Control::Ready) => {
                remote::sshdbg("gui: Ready — placing panes / opening a fresh one");
                self.finish_restore(conn);
                if let Some(c) = self.connections.get_mut(&conn) {
                    c.ready = true;
                }
                self.connect_progress.remove(&conn);
                self.remember_connection_profile(conn);
                self.ensure_remote_connection_has_tab(conn);
                self.request_redraw();
            }
            Frame::Control(Control::Exited { pane: remote_id }) => {
                let local = self
                    .connections
                    .get(&conn)
                    .and_then(|c| c.routes.get(&remote_id))
                    .copied();
                remote::sshdbg(format!(
                    "gui: remote pane {remote_id} exited — closing local pane {local:?}"
                ));
                if let Some(local) = local {
                    self.close_pane(event_loop, local);
                }
            }
            Frame::Control(Control::Notify { json }) => {
                if let Some(message) = potty::contexts::Message::parse(&json) {
                    if !self.config.saved_contexts {
                        return;
                    }
                    match message {
                        potty::contexts::Message::Snapshot { snapshot } => {
                            self.context_remote.insert(snapshot.owner.clone(), conn);
                            self.overview.receive_snapshot(snapshot);
                        }
                        potty::contexts::Message::Error { message } => {
                            self.overview.context_failed(message)
                        }
                        _ => {}
                    }
                    self.request_redraw();
                    return;
                }
                if let Some(record) = potty::agent::Message::parse(&json) {
                    if let Some(local) = self.overview.store.records.get(&record.key())
                        && local.dismissed > record.dismissed
                        && let Some(connection) = self.connections.get(&conn)
                    {
                        let mut dismissal = record.clone();
                        dismissal.dismissed = local.dismissed;
                        let _ = connection
                            .outbound
                            .try_send(Frame::Control(Control::Notify {
                                json: potty::agent::Message::json(dismissal),
                            }));
                    }
                    let key = record.key();
                    self.overview_remote.insert(key.clone(), conn);
                    self.overview.store.merge(record);
                    self.observe_item(&key);
                    self.request_redraw();
                    return;
                }
                if let Ok(remote_note) = serde_json::from_str::<feed::Note>(&json)
                    && remote_note.v == feed::SCHEMA_VERSION
                {
                    let mut note = remote_note.clone();
                    if note.host.is_empty()
                        && let Some(host) =
                            self.connections.get(&conn).map(|c| c.target.host.clone())
                    {
                        note.host = host;
                    }
                    note.pane = note.pane.and_then(|remote_id| {
                        self.connections
                            .get(&conn)
                            .and_then(|c| c.routes.get(&remote_id).copied())
                    });
                    note.instance = Some(self.instance_id.clone());
                    let remote_origin = Some(RemoteNoteOrigin {
                        conn,
                        note: remote_note,
                    });
                    if self.conn_focused(conn) {
                        let note = self.owned_note(note);
                        self.apply_note(note.clone(), remote_origin);
                        self.broadcast_instance_message(&feed::InstanceMessage::Note { note });
                    } else {
                        self.apply_note(note, remote_origin);
                    }
                }
            }
            // Welcome / Opened: nothing to do.
            Frame::Control(_) => {}
        }
    }

    /// Place the panes adopted during the restore burst into tabs: rebuild the original tree from
    /// the replayed layout, then give any leftover (un-laid-out) pane its own tab. A fresh/empty
    /// session (no panes) is handled by `ensure_remote_connection_has_tab` after Ready.
    fn finish_restore(&mut self, conn: ConnId) {
        let (panes, layout) = match self.connections.get_mut(&conn) {
            Some(c) => (
                std::mem::take(&mut c.restore_panes),
                c.restore_layout.take(),
            ),
            None => return,
        };
        if panes.is_empty() {
            return;
        }
        let label = self
            .connections
            .get(&conn)
            .map(|c| {
                c.display_name
                    .clone()
                    .unwrap_or_else(|| c.target.host.clone())
            })
            .unwrap_or_default();
        let map: HashMap<u64, PaneId> = panes.iter().copied().collect();
        let mut placed: std::collections::HashSet<PaneId> = std::collections::HashSet::new();
        if let Some(layout) = layout {
            for ltab in &layout.tabs {
                if let Some(node) = self.build_node(&ltab.root, &map, &mut placed) {
                    let focus = ltab
                        .focus
                        .and_then(|r| map.get(&r).copied())
                        .unwrap_or_else(|| node.first_leaf());
                    self.workspace.push_tab(label.clone(), node, focus);
                }
            }
        }
        // Any restored pane the layout didn't cover (stale/missing layout) → its own tab.
        for (_remote, local) in &panes {
            if !placed.contains(local) {
                self.workspace
                    .push_tab(label.clone(), workspace::Node::Leaf(*local), *local);
            }
        }
    }

    /// Once the handshake reaches Ready, the connection must have at least one local tab. For
    /// persistent remotes this covers a genuinely fresh daemon, an empty daemon after all panes
    /// died while detached, and stale/empty replayed layouts. For ephemeral (plain-shell)
    /// connections it opens the one and only pane — they always arrive at Ready with nothing
    /// restored, so excluding them here (as 97c8847 did) means the connect finishes into thin
    /// air: no pane, no tab, no error.
    fn ensure_remote_connection_has_tab(&mut self, conn: ConnId) {
        let Some(c) = self.connections.get(&conn) else {
            return;
        };
        if !c.ready {
            return;
        }
        let owns_tab = self.workspace.tabs.iter().any(|tab| {
            matches!(
                self.terms.get(&tab.layout.first_leaf()).map(|t| &t.backend),
                Some(Backend::Remote { conn: c, .. }) if *c == conn
            )
        });
        if owns_tab {
            return;
        }
        self.workspace.new_tab();
        let local = self.workspace.active_tab().focus;
        self.add_remote_pane(conn, local, None);
    }

    /// Rebuild a workspace `Node` from a replayed layout node, mapping daemon pane ids to the local
    /// ids created during restore. Missing leaves (a pane that died while detached) collapse to
    /// their surviving sibling. Records which locals it placed.
    fn build_node(
        &mut self,
        ln: &proto::LayoutNode,
        map: &HashMap<u64, PaneId>,
        placed: &mut std::collections::HashSet<PaneId>,
    ) -> Option<workspace::Node> {
        match ln {
            proto::LayoutNode::Leaf { pane } => map.get(pane).map(|&local| {
                placed.insert(local);
                workspace::Node::Leaf(local)
            }),
            proto::LayoutNode::Split { cols, ratio, a, b } => {
                let a = self.build_node(a, map, placed);
                let b = self.build_node(b, map, placed);
                match (a, b) {
                    (Some(a), Some(b)) => Some(workspace::Node::Branch {
                        id: self.workspace.alloc_pane(),
                        split: if *cols { Split::Cols } else { Split::Rows },
                        ratio: *ratio,
                        a: Box::new(a),
                        b: Box::new(b),
                    }),
                    (Some(n), None) | (None, Some(n)) => Some(n), // collapse to the survivor
                    (None, None) => None,
                }
            }
        }
    }

    /// True when we may drive `conn`'s layout and pane sizes: we hold the daemon's focus, or the
    /// daemon never said otherwise (plain shells; v1 daemons — both ids stay 0). Focus follows
    /// input, so typing into the session is what makes this true again.
    fn conn_focused(&self, conn: ConnId) -> bool {
        self.connections
            .get(&conn)
            .is_none_or(|c| c.client_id == c.focus_owner)
    }

    /// Mirror a layout change made by another attached client (the focus owner): rebuild this
    /// connection's tabs in place, placing freshly-adopted panes and locally dropping panes the
    /// layout no longer references. The owner already closed those shells, so nothing is sent
    /// back (a `Close` would also steal the focus).
    fn apply_remote_layout(&mut self, conn: ConnId, json: &str) {
        let Ok(layout) = serde_json::from_str::<proto::Layout>(json) else {
            return;
        };
        // Already in sync (e.g. an `Exited` reshaped us the same way): just record the push so
        // `sync_layouts` won't echo it back once we regain focus.
        let current = serde_json::to_string(&self.layout_for(conn)).unwrap_or_default();
        if current == json {
            if let Some(c) = self.connections.get_mut(&conn) {
                c.pushed_layout = Some(json.to_string());
            }
            return;
        }
        let (map, label) = match self.connections.get(&conn) {
            Some(c) => (
                c.routes.clone(),
                c.display_name
                    .clone()
                    .unwrap_or_else(|| c.target.host.clone()),
            ),
            None => return,
        };
        // Where the user is looking, to put them back after the rebuild.
        let focus_before = self.workspace.active_tab().focus;

        // Take this connection's tabs out, remembering where they started so the rebuilt set
        // lands in the same spot in the tab bar.
        let mine: Vec<usize> = self
            .workspace
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| {
                matches!(
                    self.terms.get(&tab.layout.first_leaf()).map(|t| &t.backend),
                    Some(Backend::Remote { conn: c, .. }) if *c == conn
                )
            })
            .map(|(i, _)| i)
            .collect();
        let insert_at = mine.first().copied().unwrap_or(self.workspace.tabs.len());
        for &i in mine.iter().rev() {
            self.workspace.tabs.remove(i);
        }
        let mut placed: std::collections::HashSet<PaneId> = std::collections::HashSet::new();
        let mut rebuilt: Vec<workspace::Tab> = Vec::new();
        for ltab in &layout.tabs {
            if let Some(node) = self.build_node(&ltab.root, &map, &mut placed) {
                let focus = ltab
                    .focus
                    .and_then(|r| map.get(&r).copied())
                    .unwrap_or_else(|| node.first_leaf());
                rebuilt.push(workspace::Tab {
                    title: label.clone(),
                    layout: node,
                    focus,
                });
            }
        }
        self.workspace.tabs.splice(insert_at..insert_at, rebuilt);

        // Panes the new layout doesn't reference were closed by the owner — drop them locally.
        // Panes still awaiting placement (`adopting`) survive until a layout mentions them.
        let adopting = self
            .connections
            .get(&conn)
            .map(|c| c.adopting.clone())
            .unwrap_or_default();
        for (remote_id, local) in &map {
            if placed.contains(local) || adopting.contains(local) {
                continue;
            }
            self.terms.remove(local);
            self.remote_panes.remove(local);
            self.pending_cwds.remove(local);
            self.dirty.remove(local);
            self.last_rect.remove(local);
            if let Some(state) = self.state.as_mut() {
                state.grid.forget_pane(*local);
            }
            if let Some(c) = self.connections.get_mut(&conn) {
                c.routes.remove(remote_id);
            }
        }
        let mut drop_conn = false;
        if let Some(c) = self.connections.get_mut(&conn) {
            c.adopting.retain(|p| !placed.contains(p));
            c.pushed_layout = Some(json.to_string());
            // The owner closed every pane: the session emptied under us.
            drop_conn = c.routes.is_empty() && c.adopting.is_empty();
        }
        if drop_conn {
            // Like `drop_remote_route`: dropping the last outbound Sender detaches us.
            self.connections.remove(&conn);
            self.connect_progress.remove(&conn);
        }

        if self.workspace.tabs.is_empty() {
            self.workspace.new_tab();
        }
        if let Some(tab) = self.workspace.tab_of(focus_before) {
            self.workspace.active = tab;
            self.workspace.tabs[tab].focus = focus_before;
        } else {
            self.workspace.active = self
                .workspace
                .active
                .min(self.workspace.tabs.len().saturating_sub(1));
        }
        self.request_redraw();
    }

    /// Push each ready connection's current tab/pane tree to its daemon, so a reattach can restore
    /// it. Deduplicated against the last push. Called after structural changes (see the redraw).
    /// A follower (someone else holds the focus) pushes nothing: it mirrors instead.
    fn sync_layouts(&mut self) {
        let conns: Vec<ConnId> = self.connections.keys().copied().collect();
        for conn in conns {
            if !self
                .connections
                .get(&conn)
                .is_some_and(|c| c.ready && !c.ephemeral && c.client_id == c.focus_owner)
            {
                continue; // mid-restore, ephemeral (no daemon), or following another client
            }
            let json = serde_json::to_string(&self.layout_for(conn)).unwrap_or_default();
            if let Some(c) = self.connections.get_mut(&conn)
                && c.pushed_layout.as_deref() != Some(json.as_str())
            {
                c.pushed_layout = Some(json.clone());
                let _ = c
                    .outbound
                    .try_send(Frame::Control(Control::LayoutTree { json }));
            }
        }
    }

    /// The serializable layout of `conn`'s tabs (those whose panes are remote on this connection).
    fn layout_for(&self, conn: ConnId) -> proto::Layout {
        let mut tabs = Vec::new();
        for tab in &self.workspace.tabs {
            // A tab belongs to `conn` if its first leaf is a remote pane on it (all panes in a tab
            // share a connection).
            let on_conn = matches!(
                self.terms.get(&tab.layout.first_leaf()).map(|t| &t.backend),
                Some(Backend::Remote { conn: c, .. }) if *c == conn
            );
            if !on_conn {
                continue;
            }
            if let Some(root) = self.node_to_layout(&tab.layout) {
                let focus = self.remote_id_of(tab.focus);
                tabs.push(proto::LayoutTab { root, focus });
            }
        }
        proto::Layout { tabs }
    }

    /// Convert a workspace `Node` (local pane ids) into a layout node (daemon pane ids). `None` if a
    /// leaf isn't a remote pane (shouldn't happen within a remote tab).
    fn node_to_layout(&self, node: &workspace::Node) -> Option<proto::LayoutNode> {
        match node {
            workspace::Node::Leaf(local) => self
                .remote_id_of(*local)
                .map(|pane| proto::LayoutNode::Leaf { pane }),
            workspace::Node::Branch {
                split, ratio, a, b, ..
            } => Some(proto::LayoutNode::Split {
                cols: matches!(split, Split::Cols),
                ratio: *ratio,
                a: Box::new(self.node_to_layout(a)?),
                b: Box::new(self.node_to_layout(b)?),
            }),
        }
    }

    /// The daemon pane id a local pane maps to, if it's remote.
    fn remote_id_of(&self, local: PaneId) -> Option<u64> {
        match self.terms.get(&local).map(|t| &t.backend) {
            Some(Backend::Remote { remote_id, .. }) => Some(*remote_id),
            _ => None,
        }
    }

    /// Answer the active host-key prompt, unblocking the connection thread waiting on it.
    fn answer_auth(&mut self, accept: bool) {
        if let Some(AuthPrompt::HostKey { .. }) = self.auth_prompts.first() {
            if let AuthPrompt::HostKey { reply, .. } = self.auth_prompts.remove(0) {
                let _ = reply.send(accept);
            }
            self.request_redraw();
        }
    }

    /// Answer the active text prompt (passphrase/keyboard-interactive/password). `submit` sends the
    /// typed fields; otherwise the method is cancelled.
    fn answer_auth_text(&mut self, submit: bool) {
        if let Some(AuthPrompt::Text { .. }) = self.auth_prompts.first() {
            if let AuthPrompt::Text { reply, .. } = self.auth_prompts.remove(0) {
                let answer = submit.then(|| std::mem::take(&mut self.auth_inputs));
                let _ = reply.send(answer);
            }
            self.auth_inputs.clear();
            self.request_redraw();
        }
    }

    /// Start a connection from the "Connect to host…" dialog input (`[user@]host[:port]`).
    fn start_connect(&mut self, input: &str, name: &str) {
        if input.trim().starts_with("tsh ") {
            // Teleport's first transport supports persistent multiplexing only.
            self.connect_use_session = true;
        }
        let (user, host, port) = parse_host(input);
        if host.is_empty() {
            return;
        }
        let command = self.config.remote_command.clone();
        let display_name = clean_profile_name(name);
        let target = RemoteTarget {
            user: user.clone(),
            host: host.clone(),
            port,
            command: command.clone(),
        };
        if self.connect_use_session && self.focus_existing_persistent_target(&target) {
            self.show_connect = false;
            self.connect_host.clear();
            self.connect_name.clear();
            return;
        }
        let cfg = remote::SshConfig {
            host,
            port,
            user,
            env: self.remote_env_for(&target),
            keys: default_keys(),
            known_hosts: None,
            use_agent: true,
            agent_sock: None,
            connect_timeout: remote::DEFAULT_CONNECT_TIMEOUT,
        };
        let auth = Arc::new(GuiAuth::new(self.proxy.clone()));
        self.connect_remote(cfg, auth, command, display_name, self.connect_use_session);
        self.show_connect = false;
        self.connect_host.clear();
        self.connect_name.clear();
    }

    /// Whether an egui text field (connect dialog or a text auth prompt) is capturing keyboard —
    /// if so, keys go to egui rather than the focused pane.
    fn text_input_active(&self) -> bool {
        self.show_connect
            || self.overview.text_input_active()
            || matches!(self.auth_prompts.first(), Some(AuthPrompt::Text { .. }))
    }

    fn shortcut_action(&self, ev: &KeyEvent) -> Option<MenuAction> {
        if ev.state != ElementState::Pressed {
            return None;
        }
        let mods = self.mods.state();
        let standard_mod_only = if cfg!(target_os = "macos") {
            mods.super_key() && !mods.control_key()
        } else {
            mods.control_key() && !mods.super_key()
        };
        if !standard_mod_only || mods.alt_key() {
            return None;
        }
        let key = char_key(ev)?;
        SHORTCUTS
            .iter()
            .find(|s| {
                let binding = binding_from_config(&self.config, s.action);
                binding.key.eq_ignore_ascii_case(&key) && binding.shift == mods.shift_key()
            })
            .map(|s| s.action)
    }

    fn capture_binding_from_key(&self, ev: &KeyEvent) -> Option<ShortcutBinding> {
        if ev.state != ElementState::Pressed {
            return None;
        }
        let mods = self.mods.state();
        let standard_mod_only = if cfg!(target_os = "macos") {
            mods.super_key() && !mods.control_key()
        } else {
            mods.control_key() && !mods.super_key()
        };
        if !standard_mod_only || mods.alt_key() {
            return None;
        }
        Some(ShortcutBinding {
            key: char_key(ev)?.to_ascii_uppercase(),
            shift: mods.shift_key(),
        })
    }

    fn set_shortcut(&mut self, action: MenuAction, binding: ShortcutBinding) {
        let id = action_id(action).to_string();
        if binding == default_binding(action) {
            self.config.hotkeys.remove(&id);
        } else {
            self.config.hotkeys.insert(id, shortcut_hint(&binding));
        }
        self.shortcut_capture = None;
        self.config.save(&self.config_path);
        self.request_redraw();
    }

    fn reset_shortcut(&mut self, action: MenuAction) {
        self.config.hotkeys.remove(action_id(action));
        if self.shortcut_capture == Some(action) {
            self.shortcut_capture = None;
        }
        self.config.save(&self.config_path);
        self.request_redraw();
    }

    fn run_shortcut(&mut self, action: MenuAction) {
        match action {
            MenuAction::NewTab => self.new_tab(false),
            MenuAction::SplitRight => self.split_pane(Split::Cols),
            MenuAction::SplitDown => self.split_pane(Split::Rows),
            MenuAction::ClosePane => self.workspace.close_focused(),
            MenuAction::Connect => {
                self.show_connect = true;
            }
            MenuAction::DetachSession => self.detach_focused_session(),
            MenuAction::Settings => {
                self.show_settings = true;
            }
        }
        self.reconcile_terms();
        self.sync_layouts();
        self.request_redraw();
    }

    /// SPIKE SCAFFOLDING: auto-connect to a host from `$POTTY_TEST_*` env on startup, to exercise
    /// the remote path before the `+`/menu connect flow exists. To be removed once that lands.
    fn maybe_test_connect(&mut self) {
        let Ok(host) = std::env::var("POTTY_TEST_HOST") else {
            return;
        };
        let cfg = remote::SshConfig {
            host,
            port: std::env::var("POTTY_TEST_PORT")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(22),
            user: std::env::var("POTTY_TEST_USER").unwrap_or_default(),
            env: Default::default(),
            keys: std::env::var("POTTY_TEST_KEY")
                .ok()
                .map(std::path::PathBuf::from)
                .into_iter()
                .collect(),
            known_hosts: std::env::var("POTTY_TEST_KNOWN_HOSTS")
                .ok()
                .map(std::path::PathBuf::from),
            // Off by default for the spike so the test doesn't offer the dev's real agent keys to a
            // throwaway sshd (which can exhaust MaxAuthTries before the test key is tried).
            use_agent: std::env::var("POTTY_TEST_AGENT").is_ok(),
            agent_sock: None,
            connect_timeout: remote::DEFAULT_CONNECT_TIMEOUT,
        };
        let command =
            std::env::var("POTTY_TEST_SESSION_BIN").unwrap_or_else(|_| "potty-session".into());
        self.connect_remote(
            cfg,
            Arc::new(GuiAuth::new(self.proxy.clone())),
            command,
            None,
            true,
        );
    }

    /// Rebuild the entire GPU stack after the device was lost.
    ///
    /// A lost device is not a lost *surface*: the adapter, device, queue, every pipeline, buffer,
    /// texture and bind group built on it are dead, and so is egui's texture atlas. wgpu's own
    /// guidance for this case is to recreate the device and all resources, which is what this
    /// does. The terminals themselves — PTYs, grids, scrollback — are untouched; only the
    /// rendering of them is rebuilt, so the user sees a blink rather than losing their session.
    ///
    /// On Windows this is reached on the ordinary path out of Modern Standby (lid close), and
    /// also after a TDR or a driver update.
    fn rebuild_gpu(&mut self) {
        let (Some(window), Some(display)) = (self.window.clone(), self.display_handle.clone())
        else {
            return;
        };
        // Drop the dead stack *before* asking for a new one: DXGI refuses a second swapchain on
        // an HWND that still has one, so the old surface must be gone first. egui's renderer and
        // winit glue hold device-derived resources too.
        self.state = None;
        self.egui_renderer = None;
        self.egui_state = None;

        // A GPU that dies again the moment it returns would otherwise spin through full rebuilds,
        // each of which re-rasterises the glyph atlas. One attempt per `GPU_RETRY` at most; with
        // no `state` the app just doesn't paint until the next attempt, rather than burning CPU.
        let now = Instant::now();
        if let Some(prev) = self.last_rebuild
            && now.duration_since(prev) < GPU_RETRY
        {
            self.gpu_retry_at = Some(prev + GPU_RETRY);
            return;
        }
        self.last_rebuild = Some(now);

        // `build_gpu` makes a *new* instance every attempt. Reusing the old one is what turns a
        // recoverable device loss into a permanent one — see `WindowState::new`.
        let scale = window.scale_factor() as f32;
        let mut state = match build_gpu(window.clone(), &display, &self.config, scale) {
            Ok(s) => s,
            Err(e) => {
                // Not back yet. Keep every terminal running and try again later, backing off so
                // a driver that's gone for minutes isn't probed twice a second. The log records
                // the first failure and then thins out, so a long outage stays readable.
                self.gpu_fail_streak += 1;
                if self.gpu_fail_streak.is_power_of_two() {
                    log_diag(&format!(
                        "GPU rebuild attempt {} failed ({e}); retrying in {:?}",
                        self.gpu_fail_streak, self.gpu_backoff
                    ));
                }
                if self.gpu_fail_streak == 1 {
                    // No renderer means no repaint, so the title bar is the only thing left that
                    // can tell the user what's going on.
                    window.set_title("potty — GPU device lost, recovering…");
                }
                self.gpu_retry_at = Some(Instant::now() + self.gpu_backoff);
                self.gpu_backoff = (self.gpu_backoff * 2).min(GPU_RETRY_MAX);
                return;
            }
        };
        if self.gpu_fail_streak > 0 {
            log_diag(&format!(
                "GPU stack recovered after {} failed attempts",
                self.gpu_fail_streak
            ));
        }
        self.gpu_retry_at = None;
        self.gpu_backoff = GPU_RETRY;
        self.gpu_fail_streak = 0;
        // Force `redraw` to re-apply the real title over the "recovering" one.
        self.window_title.clear();
        self.scale = scale;
        self.font_families = state.grid.families().to_vec();

        // The window may have been resized while we had no surface (lid close can hand us a
        // different size, or a different monitor's scale, on the way back).
        let size = window.inner_size();
        state.surface_config.width = size.width.max(1);
        state.surface_config.height = size.height.max(1);
        state
            .surface
            .configure(&state.device, &state.surface_config);
        apply_gpu_config(&mut state, &self.config, scale);
        let m = state.grid.metrics();
        self.cell_w = m.w;
        self.cell_h = m.h;

        // egui's font atlas lived on the dead device. A fresh `Renderer` starts with no textures,
        // and the old `Context` would only ever send *incremental* texture deltas — so the atlas
        // would never be re-uploaded and egui-wgpu would fail on the first missing id. Starting a
        // new Context makes it allocate the atlas again on the next frame. The cost is egui's own
        // widget memory (window positions, scroll offsets); potty keeps its UI state in `App`.
        self.egui_ctx = egui::Context::default();
        self.egui_state = Some(egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            window.as_ref(),
            Some(scale),
            Some(winit::window::Theme::Dark),
            Some(state.device.limits().max_texture_dimension_2d as usize),
        ));
        self.egui_renderer = Some(egui_wgpu::Renderer::new(
            &state.device,
            state.surface_config.format,
            egui_wgpu::RendererOptions::default(),
        ));
        self.state = Some(state);

        // Nothing cached survives a new device: drop the damage-tracking bookkeeping so every
        // visible pane is re-prepared (and its backbuffer re-created) on the next frame.
        self.last_rect.clear();
        self.visible.clear();
        self.dirty.extend(self.terms.keys().copied());
        window.request_redraw();
        log_diag("GPU stack rebuilt after device loss");
    }

    /// Apply a (possibly new) config: repaint the palette always; rebuild the font only when
    /// family/size changed (and then force a refit of every terminal, since the cell box moved).
    fn apply_config(&mut self, new: Config) {
        let contexts_changed = new.saved_contexts != self.config.saved_contexts;
        let items_changed = new.work_items != self.config.work_items;
        let font_changed =
            new.font_family != self.config.font_family || new.font_size != self.config.font_size;
        self.config = new;
        if items_changed {
            self.configure_items();
        }
        if contexts_changed {
            self.configure_contexts();
        }
        // Hot-reload the OSC 52 clipboard policy on every live terminal.
        for t in self.terms.values() {
            t.term
                .lock()
                .unwrap()
                .set_options(term_config(&self.config));
        }
        // Palette / font changes affect every pane's render.
        self.dirty.extend(self.terms.keys().copied());
        let (family, size, scale) = (
            self.config.font_family.clone(),
            self.config.font_size,
            self.scale,
        );
        let palette = self.config.palette();
        let line = self.line_px(size);
        if let Some(state) = self.state.as_mut() {
            state.grid.set_palette(palette);
            state.grid.set_fade(self.config.text_fade);
            state.grid.set_phosphor(self.config.phosphor);
            state.grid.set_smear(self.config.cursor_smear);
            state.grid.set_focus_dim(self.config.focus_dim);
            state.grid.set_smooth_scroll(self.config.smooth_scroll);
            state
                .grid
                .set_crt(self.config.crt_scanlines, self.config.crt_glow);
            state.grid.set_visual_bell(self.config.visual_bell);
            state.grid.set_copy_flash(self.config.copy_flash);
            state.grid.set_exit_aura(self.config.exit_aura);
            if font_changed {
                state.grid.set_font(family, size * scale, line);
                let m = state.grid.metrics();
                self.cell_w = m.w;
                self.cell_h = m.h;
                // Invalidate every terminal's size so the next redraw refits it.
                for t in self.terms.values_mut() {
                    t.dims = Dims { cols: 0, rows: 0 };
                }
            }
            state.window.request_redraw();
        }
    }

    fn configure_items(&mut self) {
        if !self.config.work_items {
            self.items = None;
            self.watcher = None;
            self.overview.set_items(None);
            return;
        }
        if self.watcher.is_none() {
            let proxy = self.proxy.clone();
            self.watcher = Some(potty::services::Watcher::spawn(
                self.config_path.with_file_name("services.toml"),
                move |update| {
                    let _ = proxy.send_event(UserEvent::Observed(Box::new(update)));
                },
            ));
        }
        if self.items.is_none() {
            match potty::items::Repository::open_default() {
                Ok(repo) => self.items = Some(repo),
                Err(err) => self.overview.context_error = Some(format!("Work items: {err}")),
            }
        }
        if let Some(repo) = &self.items {
            self.overview.set_items(Some(repo.snapshot.clone()));
            // Sessions that reported before the store opened still get their items.
            let keys: Vec<String> = self.overview.store.records.keys().cloned().collect();
            for key in keys {
                self.observe_item(&key);
            }
        }
        self.sync_watch();
    }

    /// Tell the watcher which branches and tickets the open items have, and which of those
    /// items have a session that is still listed.
    fn sync_watch(&self) {
        use potty::services::Target;
        let (Some(watcher), Some(repo)) = (&self.watcher, &self.items) else {
            return;
        };
        let live: Vec<potty::items::Session> = self
            .overview
            .store
            .records
            .values()
            .filter(|r| r.listed() && r.state != potty::agent::State::Ended)
            .map(potty::items::Session::of)
            .collect();
        let mut targets = Vec::new();
        for item in repo.snapshot.items.values().filter(|item| !item.closed) {
            let active = item.members.iter().any(|m| live.contains(&m.id));
            let branches = item.branches.iter().cloned().map(Target::Branch);
            let links = item.links.iter().cloned().map(Target::Link);
            let tickets = item.tickets.iter().cloned().map(Target::Ticket);
            let all = branches.chain(links).chain(tickets);
            targets.extend(all.map(|target| (target, active)));
        }
        watcher.set_targets(targets);
    }

    /// Apply the automatic work-item rules to a session's merged record.
    fn observe_item(&mut self, key: &str) {
        let (Some(repo), Some(record)) = (&mut self.items, self.overview.store.records.get(key))
        else {
            return;
        };
        match repo.observe(record) {
            Ok(true) => self.overview.set_items(Some(repo.snapshot.clone())),
            Ok(false) => {}
            Err(err) => self.overview.context_error = Some(format!("Work items: {err}")),
        }
        // Even with the items unchanged, a session starting or ending changes what is live.
        self.sync_watch();
        self.check_nudges();
    }

    /// See whether a pipeline some idle session waits for has finished, and tell it or offer
    /// to. Runs whenever a session or the observed state changes.
    fn check_nudges(&mut self) {
        let (Some(auto), Some(repo)) = (self.config.nudge_mode(), &self.items) else {
            self.overview.nudges.clear();
            return;
        };
        let mut found = Vec::new();
        for record in self.overview.store.records.values() {
            if !self.overview.session_owns_pane(&record.key()) {
                continue;
            }
            let session = potty::items::Session::of(record);
            let Some(item) = repo.snapshot.item_of(&session) else {
                continue;
            };
            let branches = self.overview.observed_branches_for(item);
            let links = self.overview.observed_links_for(item);
            found.extend(self.nudges.check(record, &branches, &links));
        }
        self.nudges.retain(self.overview.store.records.values());
        self.overview.lapse_nudges();
        for nudge in found {
            match self.nudge_pane(&nudge) {
                // Unasked only into a pane the user is not looking at: text arriving in the
                // focused pane would land in whatever they are typing.
                Some(pane) if auto && pane != self.workspace.active_tab().focus => {
                    self.send_nudge(pane, &nudge);
                }
                Some(_) => self.overview.nudges.push(nudge),
                None => {}
            }
        }
    }

    /// The pane to type a nudge into, if it is still safe to: the wait stands, the pane is
    /// open, and, where it can be checked, the agent's process is still alive.
    fn nudge_pane(&self, nudge: &potty::nudge::Nudge) -> Option<PaneId> {
        if !self.config.work_items || self.config.nudge_mode().is_none() {
            return None;
        }
        let record = self.overview.store.records.get(&nudge.session)?;
        if !potty::nudge::Tracker::stands(nudge, record)
            || !self.overview.session_owns_pane(&nudge.session)
        {
            return None;
        }
        let pane = *self.overview.locations.get(&nudge.session)?;
        if !self.terms.contains_key(&pane) {
            return None;
        }
        // If a local agent has exited without saying so, its pane now holds a shell.
        #[cfg(target_os = "linux")]
        if !self.overview_remote.contains_key(&nudge.session)
            && record.lineage.settled
            && let Some(agent) = record.lineage.pids.first()
            && !std::path::Path::new("/proc")
                .join(agent.to_string())
                .exists()
        {
            return None;
        }
        Some(pane)
    }

    fn send_nudge(&mut self, pane: PaneId, nudge: &potty::nudge::Nudge) {
        self.write_pty(pane, nudge.text().as_bytes());
        // An agent's prompt takes text and Enter arriving together as a paste, so Enter is
        // pressed separately, a moment later.
        let proxy = self.proxy.clone();
        let nudge = nudge.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let _ = proxy.send_event(UserEvent::NudgeEnter(pane, nudge));
        });
    }

    fn configure_contexts(&mut self) {
        self.overview
            .set_contexts_enabled(self.config.saved_contexts);
        if !self.config.saved_contexts {
            self.contexts = None;
            self.context_remote.clear();
            self.context_panes.clear();
            return;
        }
        if self.contexts.is_none() {
            match potty::contexts::Repository::open_default() {
                Ok(repo) => {
                    self.overview.receive_snapshot(repo.snapshot.clone());
                    self.contexts = Some(repo);
                }
                Err(err) => self.overview.context_failed(err.to_string()),
            }
        }
        self.overview
            .actions
            .push(overview::OverviewAction::RefreshContexts);
    }

    fn set_font_family(&mut self, family: Option<String>) {
        let mut c = self.config.clone();
        c.font_family = family;
        c.save(&self.config_path);
        self.apply_config(c);
    }

    fn set_font_size(&mut self, size: f32) {
        let mut c = self.config.clone();
        c.font_size = size.clamp(6.0, 48.0);
        c.save(&self.config_path);
        self.apply_config(c);
    }

    fn set_colors(&mut self, colors: config::Colors) {
        let mut c = self.config.clone();
        c.colors = colors;
        c.save(&self.config_path);
        self.apply_config(c);
    }

    /// Lend `pane` to an agent, or change the mode of its share. A new share copies its ID.
    fn share_pane(&mut self, pane: PaneId, mode: share::Mode) {
        let Some(t) = self.terms.get(&pane) else {
            return;
        };
        let (term, marks) = (t.term.clone(), t.marks.clone());
        let fresh = !self.shares.list().contains_key(&pane);
        match self.shares.share(pane, mode, term, marks) {
            Ok(_) if fresh => self.copy_share_id(pane),
            Ok(_) => {}
            Err(e) => self.error_msg = Some(format!("Could not share the pane: {e}")),
        }
        self.request_redraw();
    }

    fn copy_share_id(&mut self, pane: PaneId) {
        if let Some((id, _)) = self.shares.list().remove(&pane)
            && let Some(cb) = &self.clipboard
        {
            cb.store(id);
            self.share_activity
                .insert(pane, (Instant::now(), "Share ID copied"));
            self.request_redraw();
        }
    }

    /// Badges for this frame. Also drops shares of closed panes and keeps titles current.
    fn share_ui(&mut self) -> ShareUi {
        self.shares.retain(|p| self.terms.contains_key(&p));
        let list = self.shares.list();
        self.share_activity
            .retain(|p, (at, what)| list.contains_key(p) && at.elapsed() < share_flash(what));
        let mut ui = ShareUi::default();
        for (pane, (_, mode)) in list {
            if let Some(t) = self.terms.get(&pane) {
                self.shares.set_title(pane, &t.title);
            }
            let activity = self.share_activity.get(&pane).map(|(at, what)| {
                let left = share_flash(what).saturating_sub(at.elapsed());
                ui.repaint_in = Some(ui.repaint_in.map_or(left, |d| d.min(left)));
                *what
            });
            let pending = self.shares.pending(pane);
            ui.badges.insert(
                pane,
                ShareBadge {
                    mode,
                    activity,
                    pending,
                },
            );
        }
        ui
    }

    /// Write raw bytes to a pane: its local PTY, or the remote session as an input `Data` frame.
    fn write_pty(&mut self, id: PaneId, bytes: &[u8]) {
        if let Some(t) = self.terms.get_mut(&id) {
            match &mut t.backend {
                Backend::Local { writer, .. } => {
                    let _ = writer.write_all(bytes);
                    let _ = writer.flush();
                }
                Backend::Remote {
                    outbound,
                    remote_id,
                    ..
                } => {
                    let _ = outbound.try_send(Frame::Data {
                        pane: *remote_id,
                        bytes: bytes.to_vec(),
                    });
                }
            }
        }
    }

    /// DECCKM (application cursor keys) state of a pane — decides SS3 vs CSI.
    fn app_cursor(&self, id: PaneId) -> bool {
        self.arc(id)
            .is_some_and(|t| t.lock().unwrap().mode().contains(TermMode::APP_CURSOR))
    }

    /// (alternate screen, alternate-scroll requested) for a pane — wheel behaves differently.
    fn alt_modes(&self, id: PaneId) -> (bool, bool) {
        self.arc(id).map_or((false, false), |t| {
            let guard = t.lock().unwrap();
            let m = guard.mode();
            (
                m.contains(TermMode::ALT_SCREEN),
                m.contains(TermMode::ALTERNATE_SCROLL),
            )
        })
    }

    /// Scroll a pane's history viewport. No-op on the alternate screen (it has no scrollback).
    fn scroll(&mut self, id: PaneId, s: Scroll) {
        if let Some(term) = self.arc(id) {
            let mut t = term.lock().unwrap();
            if t.mode().contains(TermMode::ALT_SCREEN) {
                return;
            }
            t.scroll_display(s);
        }
        self.touch(id);
    }

    /// Mouse wheel over a pane (lines > 0 = up/into history). The primary screen scrolls
    /// scrollback; the alternate screen emits arrow keys when the app asked for alternate-scroll.
    fn on_wheel(&mut self, id: PaneId, lines: i32) {
        let (alt, alt_scroll) = self.alt_modes(id);
        if alt {
            if alt_scroll {
                let final_byte = if lines > 0 { b'A' } else { b'B' };
                let seq = [
                    0x1b,
                    if self.app_cursor(id) { b'O' } else { b'[' },
                    final_byte,
                ];
                for _ in 0..lines.unsigned_abs() {
                    self.write_pty(id, &seq);
                }
            }
        } else {
            self.scroll(id, Scroll::Delta(lines));
        }
    }

    fn request_redraw(&self) {
        // Via the window, not `state`: during a GPU rebuild there is no `state`, but redraw
        // requests must still land or nothing would repaint once it comes back.
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn display_offset(&self, id: PaneId) -> i32 {
        self.arc(id)
            .map_or(0, |t| t.lock().unwrap().grid().display_offset() as i32)
    }

    /// Is a physical-pixel position over a split divider's grab region? (egui owns those drags.)
    fn on_divider(&self, px: f64, py: f64) -> bool {
        let (px, py) = (px as f32, py as f32);
        self.divider_px
            .iter()
            .any(|(ox, oy, w, h)| px >= *ox && px < ox + w && py >= *oy && py < oy + h)
    }

    /// The pane under a physical-pixel position (active tab only), if any.
    fn pane_at(&self, px: f64, py: f64) -> Option<PaneId> {
        let (px, py) = (px as f32, py as f32);
        // Check the last rendered panel geometry directly: a pointer move and click can arrive
        // before another redraw has updated menu_open. Floating panels overlap live panes.
        if self
            .overview
            .blocks_pointer(egui::pos2(px / self.scale, py / self.scale))
        {
            return None;
        }
        self.pane_px
            .iter()
            .find(|(_, ox, oy, w, h)| px >= *ox && px < ox + w && py >= *oy && py < oy + h)
            .map(|(id, ..)| *id)
    }

    /// A pane's pixel rect (origin x, y, width, height).
    fn rect_of(&self, id: PaneId) -> Option<(f32, f32, f32, f32)> {
        self.pane_px
            .iter()
            .find(|(p, ..)| *p == id)
            .map(|(_, ox, oy, w, h)| (*ox, *oy, *w, *h))
    }

    /// Map a physical-pixel position to a grid point in pane `id` (absolute line, incl.
    /// scrollback) and which half of the cell it falls on.
    fn point_at(&self, id: PaneId, px: f64, py: f64) -> Option<(Point, Side)> {
        let (ox, oy, w, h) = self.rect_of(id)?;
        let dims = self.terms.get(&id)?.dims;
        let relx = (px as f32 - ox).clamp(0.0, (w - 1.0).max(0.0));
        let rely = (py as f32 - oy).clamp(0.0, (h - 1.0).max(0.0));
        let col = ((relx / self.cell_w) as usize).min(dims.cols.saturating_sub(1));
        let vis_row = ((rely / self.cell_h) as i32)
            .min(dims.rows as i32 - 1)
            .max(0);
        let line = vis_row - self.display_offset(id);
        let side = if (relx / self.cell_w).fract() > 0.5 {
            Side::Right
        } else {
            Side::Left
        };
        Some((Point::new(Line(line), Column(col)), side))
    }

    /// Mouse-reporting flags of a pane: (any reporting on, SGR encoding, any-motion 1003,
    /// button-drag 1002).
    fn mouse_modes(&self, id: PaneId) -> (bool, bool, bool, bool) {
        self.arc(id).map_or((false, false, false, false), |t| {
            let guard = t.lock().unwrap();
            let m = guard.mode();
            (
                m.intersects(TermMode::MOUSE_MODE),
                m.contains(TermMode::SGR_MOUSE),
                m.contains(TermMode::MOUSE_MOTION),
                m.contains(TermMode::MOUSE_DRAG),
            )
        })
    }

    /// 1-based viewport cell (column, row) under a position within pane `id`, for mouse reports.
    fn cell_vp(&self, id: PaneId, px: f64, py: f64) -> Option<(i64, i64)> {
        let (ox, oy, w, h) = self.rect_of(id)?;
        let relx = (px as f32 - ox).clamp(0.0, (w - 1.0).max(0.0));
        let rely = (py as f32 - oy).clamp(0.0, (h - 1.0).max(0.0));
        Some((
            (relx / self.cell_w) as i64 + 1,
            (rely / self.cell_h) as i64 + 1,
        ))
    }

    /// Encode a mouse event and write it to a pane's PTY (SGR-1006 when negotiated, else X10).
    fn report_mouse(&mut self, id: PaneId, cb: u8, pressed: bool, col: i64, row: i64, sgr: bool) {
        let bytes = if sgr {
            format!(
                "\x1b[<{};{};{}{}",
                cb,
                col,
                row,
                if pressed { 'M' } else { 'm' }
            )
            .into_bytes()
        } else {
            // X10: button+32, coords clamped to 223 and offset by 32; release is button 3.
            let b = if pressed { cb } else { 3 };
            vec![
                0x1b,
                b'[',
                b'M',
                32 + b,
                (col.min(223) + 32) as u8,
                (row.min(223) + 32) as u8,
            ]
        };
        self.write_pty(id, &bytes);
    }

    /// Report motion for the held button (or 3 = no button) in pane `id`, deduped to cell changes.
    fn report_motion(&mut self, id: PaneId, cb: u8, sgr: bool) {
        let Some((col, row)) = self.cell_vp(id, self.mouse_px.0, self.mouse_px.1) else {
            return;
        };
        if self.last_report_cell == Some((col, row)) {
            return;
        }
        self.last_report_cell = Some((col, row));
        self.report_mouse(id, cb + 32, true, col, row, sgr);
    }

    /// Begin a selection in `self.mouse_pane`, choosing simple/word/line by click count.
    fn start_selection(&mut self) {
        let Some(id) = self.mouse_pane else { return };
        let (px, py) = self.mouse_px;
        let Some((point, side)) = self.point_at(id, px, py) else {
            return;
        };

        let now = Instant::now();
        let recent = self
            .last_click
            .is_some_and(|(t, p)| now.duration_since(t) < Duration::from_millis(350) && p == point);
        self.click_count = if recent {
            (self.click_count % 3) + 1
        } else {
            1
        };
        self.last_click = Some((now, point));

        let ty = match self.click_count {
            2 => SelectionType::Semantic, // word
            3 => SelectionType::Lines,    // whole line
            _ => SelectionType::Simple,
        };
        if let Some(term) = self.arc(id) {
            term.lock().unwrap().selection = Some(Selection::new(ty, point, side));
        }
        self.selecting = true;
        self.touch(id);
    }

    /// Extend the in-progress selection to the mouse.
    fn update_selection(&mut self) {
        let Some(id) = self.mouse_pane else { return };
        let (px, py) = self.mouse_px;
        let Some((point, side)) = self.point_at(id, px, py) else {
            return;
        };
        if let Some(term) = self.arc(id)
            && let Some(sel) = term.lock().unwrap().selection.as_mut()
        {
            sel.update(point, side);
        }
        self.touch(id);
    }

    /// Finish selecting; a plain click (empty selection) clears any highlight, otherwise the
    /// selection is published to the primary selection (middle-click paste source on Linux).
    fn end_selection(&mut self) {
        self.selecting = false;
        let id = self.mouse_pane.take();
        let mut selected = None;
        if let Some(term) = id.and_then(|id| self.arc(id)) {
            let mut t = term.lock().unwrap();
            if t.selection.as_ref().is_some_and(|s| s.is_empty()) {
                t.selection = None;
            } else {
                selected = t.selection_to_string();
            }
        }
        if let (Some(cb), Some(s)) = (&self.clipboard, selected)
            && !s.is_empty()
        {
            cb.store_primary(s);
        }
        if let Some(id) = id {
            self.touch(id);
        }
    }

    /// Clear the focused pane's selection (used when typing into it).
    fn clear_selection(&mut self) {
        if let Some(term) = self.focused_arc() {
            term.lock().unwrap().selection = None;
        }
        let id = self.focus();
        self.touch(id);
    }

    /// Copy the focused pane's selection to the clipboard and clear it. Returns whether anything
    /// was copied.
    fn copy(&mut self) -> bool {
        let id = self.focus();
        let (text, range) = match self.focused_arc() {
            Some(t) => {
                let t = t.lock().unwrap();
                (
                    t.selection_to_string(),
                    t.selection.as_ref().and_then(|s| s.to_range(&t)),
                )
            }
            None => (None, None),
        };
        match text {
            Some(s) if !s.is_empty() => {
                if let Some(cb) = &self.clipboard {
                    cb.store(s);
                }
                self.clear_selection();
                // The vacated region glimmers briefly as copy feedback.
                if let Some(range) = range
                    && let Some(state) = self.state.as_mut()
                {
                    state.grid.flash_selection(id, range);
                }
                self.touch(id);
                true
            }
            _ => false,
        }
    }

    /// Write text to a pane's PTY, wrapped in bracketed-paste markers when the app enabled them.
    fn paste_text(&mut self, id: PaneId, text: &str) {
        if text.is_empty() {
            return;
        }
        let bracketed = self
            .arc(id)
            .is_some_and(|t| t.lock().unwrap().mode().contains(TermMode::BRACKETED_PASTE));
        let mut out = Vec::new();
        if bracketed {
            out.extend_from_slice(b"\x1b[200~");
        }
        out.extend_from_slice(text.as_bytes());
        if bracketed {
            out.extend_from_slice(b"\x1b[201~");
        }
        self.write_pty(id, &out);
    }

    fn paste(&mut self) {
        let text = self.clipboard.as_ref().and_then(|cb| cb.load());
        if let Some(t) = text {
            self.paste_text(self.focus(), &t);
        }
    }

    fn on_key(&mut self, ev: &KeyEvent) {
        // A dialog text field owns the keyboard while open — let egui handle it.
        if self.text_input_active() {
            return;
        }
        if let Some(action) = self.shortcut_capture {
            if ev.state != ElementState::Pressed {
                return;
            }
            if matches!(ev.logical_key, Key::Named(NamedKey::Escape)) {
                self.shortcut_capture = None;
                self.request_redraw();
                return;
            }
            if let Some(binding) = self.capture_binding_from_key(ev) {
                self.set_shortcut(action, binding);
            }
            return;
        }
        // Esc closes the Settings window (during shortcut capture, the branch above eats it
        // to cancel just the capture). Other keys keep going to the focused pane.
        if self.show_settings
            && ev.state == ElementState::Pressed
            && matches!(ev.logical_key, Key::Named(NamedKey::Escape))
        {
            self.show_settings = false;
            self.request_redraw();
            return;
        }
        if self.overview.closes_on_escape()
            && ev.state == ElementState::Pressed
            && matches!(ev.logical_key, Key::Named(NamedKey::Escape))
        {
            self.overview.open = false;
            self.request_redraw();
            return;
        }
        if self.overview.covers_terminal {
            return;
        }
        if ev.state != ElementState::Pressed || self.terms.is_empty() {
            return;
        }
        if let Some(action) = self.shortcut_action(ev) {
            self.run_shortcut(action);
            return;
        }
        // Typing keeps the cursor solid and restarts the blink cycle.
        self.reset_blink();
        let focus = self.focus();
        // Engaging with a pane (a keystroke) clears any attention note it raised.
        if self.clear_pending_for_pane(focus) {
            self.request_redraw();
        }
        // On Windows AltGr is reported as Ctrl+Alt; excluding Alt keeps AltGr symbols
        // (`@ { [ ] } \\ | ~ €` on the German layout) out of the Ctrl-shortcut / control-code path.
        let ctrl = self.mods.state().control_key() && !self.mods.state().alt_key();
        let shift = self.mods.state().shift_key();
        // Same reasoning from the other side: an AltGr press is not an Alt press.
        let alt = alt_modifier(self.mods.state().control_key(), self.mods.state().alt_key());
        // xterm modifier for cursor/editing/function keys, so e.g. Ctrl-Left sends `ESC [ 1 ; 5 D`
        // (word motion) rather than a bare arrow indistinguishable from an unmodified press.
        let modifier = xterm_modifier(shift, alt, ctrl);

        // Shift+nav scrolls the focused pane's history viewport (and is not sent to the PTY).
        if shift {
            match &ev.logical_key {
                Key::Named(NamedKey::PageUp) => return self.scroll(focus, Scroll::PageUp),
                Key::Named(NamedKey::PageDown) => return self.scroll(focus, Scroll::PageDown),
                Key::Named(NamedKey::Home) => return self.scroll(focus, Scroll::Top),
                Key::Named(NamedKey::End) => return self.scroll(focus, Scroll::Bottom),
                _ => {}
            }
        }

        // Clipboard shortcuts. Ctrl-C copies only when a selection exists (else it falls
        // through to ^C / SIGINT); Ctrl-Shift-C always copies; Ctrl-V / Ctrl-Shift-V paste;
        // Ctrl-Insert copies, Shift-Insert pastes.
        match &ev.logical_key {
            Key::Character(s) if ctrl => match s.to_lowercase().as_str() {
                "c" => {
                    if shift {
                        self.copy();
                        return;
                    }
                    if self.copy() {
                        return; // had a selection → copied; otherwise fall through to ^C
                    }
                }
                "v" => return self.paste(),
                _ => {}
            },
            Key::Named(NamedKey::Insert) if ctrl => {
                self.copy();
                return;
            }
            Key::Named(NamedKey::Insert) if shift => return self.paste(),
            _ => {}
        }
        // Cursor keys: `ESC O x` in application mode, else `ESC [ x`; with a modifier held, the CSI
        // `ESC [ 1 ; mod x` form. mc (ncurses) relies on the app-mode form; vim is lenient and
        // accepts CSI either way — which is why unmodified arrows "worked".
        let cur = |b: u8| cursor_key(b, modifier, self.app_cursor(focus));

        let mut out: Vec<u8> = Vec::new();
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => out.extend_from_slice(b"\r"),
            Key::Named(NamedKey::Backspace) => out.push(0x7f),
            Key::Named(NamedKey::Tab) => out.push(b'\t'),
            Key::Named(NamedKey::Escape) => out.push(0x1b),
            Key::Named(NamedKey::Space) => out.push(b' '),

            Key::Named(NamedKey::ArrowUp) => out = cur(b'A'),
            Key::Named(NamedKey::ArrowDown) => out = cur(b'B'),
            Key::Named(NamedKey::ArrowRight) => out = cur(b'C'),
            Key::Named(NamedKey::ArrowLeft) => out = cur(b'D'),
            Key::Named(NamedKey::Home) => out = cur(b'H'),
            Key::Named(NamedKey::End) => out = cur(b'F'),

            // Editing/paging keys (CSI ~ form, independent of DECCKM; modifier as `code ; mod ~`).
            Key::Named(NamedKey::Insert) => out = csi_tilde(2, modifier),
            Key::Named(NamedKey::Delete) => out = csi_tilde(3, modifier),
            Key::Named(NamedKey::PageUp) => out = csi_tilde(5, modifier),
            Key::Named(NamedKey::PageDown) => out = csi_tilde(6, modifier),

            // Function keys (xterm encoding, matching xterm-256color terminfo). The modifier goes
            // into the sequence just as it does for the cursor keys: without it Alt-F1 is byte-for
            // -byte a bare F1, which is why Far Manager's Alt-F1 drive menu never opened.
            Key::Named(NamedKey::F1) => out = fn_key(b'P', modifier),
            Key::Named(NamedKey::F2) => out = fn_key(b'Q', modifier),
            Key::Named(NamedKey::F3) => out = fn_key(b'R', modifier),
            Key::Named(NamedKey::F4) => out = fn_key(b'S', modifier),
            Key::Named(NamedKey::F5) => out = csi_tilde(15, modifier),
            Key::Named(NamedKey::F6) => out = csi_tilde(17, modifier),
            Key::Named(NamedKey::F7) => out = csi_tilde(18, modifier),
            Key::Named(NamedKey::F8) => out = csi_tilde(19, modifier),
            Key::Named(NamedKey::F9) => out = csi_tilde(20, modifier),
            Key::Named(NamedKey::F10) => out = csi_tilde(21, modifier),
            Key::Named(NamedKey::F11) => out = csi_tilde(23, modifier),
            Key::Named(NamedKey::F12) => out = csi_tilde(24, modifier),

            _ => {
                if let Some(t) = &ev.text {
                    if ctrl && t.len() == 1 && t.as_bytes()[0].is_ascii_alphabetic() {
                        out.push(t.as_bytes()[0].to_ascii_uppercase() & 0x1f);
                    } else {
                        out.extend_from_slice(t.as_bytes());
                    }
                }
            }
        }
        // Everything the match above left as plain bytes (text, Enter, Tab, Backspace, Escape)
        // takes Alt as xterm's ESC prefix; the CSI/SS3 arms already carry it and are left alone.
        let out = meta_prefixed(out, alt_is_meta(alt));
        if !out.is_empty() {
            // Typing clears the focused selection and returns its viewport to the prompt.
            self.clear_selection();
            self.scroll(focus, Scroll::Bottom);
            self.write_pty(focus, &out);
        }
    }

    /// Resize a pane's terminal + PTY to `dims` (no-op if unchanged).
    fn fit_terminal(&mut self, id: PaneId, dims: Dims) {
        // A follower doesn't fit remote panes to its own rects: the focus owner's geometry drives
        // the PTY size, and we conform via the daemon's `Resize` broadcasts instead.
        if let Some(Backend::Remote { conn, .. }) = self.terms.get(&id).map(|t| &t.backend)
            && !self.conn_focused(*conn)
        {
            return;
        }
        if let Some(t) = self.terms.get_mut(&id) {
            if t.dims == dims {
                return;
            }
            t.dims = dims;
            self.last_dims = dims;
            t.term.lock().unwrap().resize(dims);
            match &t.backend {
                Backend::Local { master, .. } => {
                    let _ = master.resize(portable_pty::PtySize {
                        rows: dims.rows as u16,
                        cols: dims.cols as u16,
                        pixel_width: 0,
                        pixel_height: 0,
                    });
                }
                Backend::Remote {
                    outbound,
                    remote_id,
                    ..
                } => {
                    let _ = outbound.try_send(Frame::Control(Control::Resize {
                        pane: *remote_id,
                        cols: dims.cols as u16,
                        rows: dims.rows as u16,
                    }));
                }
            }
            self.dirty.insert(id);
        }
    }

    #[allow(deprecated)] // egui_ctx.run → run_ui migration, see build_ui note
    fn redraw(&mut self) {
        self.egui_repaint_at = None;
        // A device lost since the last frame (standby, TDR, driver update) has invalidated every
        // GPU object we hold — rebuild before touching any of them.
        if self.state.as_ref().is_some_and(|s| s.is_lost()) {
            self.rebuild_gpu();
        }
        // Nothing to draw once the last terminal is gone (we're exiting), or while a rebuild is
        // still waiting for the adapter to come back.
        if self.state.is_none() || self.terms.is_empty() {
            return;
        }
        let window = self.state.as_ref().unwrap().window.clone();

        // Window title follows the active (focused) pane's title.
        let active_title = self
            .terms
            .get(&self.focus())
            .map(|t| t.title.clone())
            .unwrap_or_default();
        let desired = if active_title.is_empty() {
            "potty".to_string()
        } else {
            format!("{active_title} — potty")
        };
        if self.window_title != desired {
            self.window_title = desired.clone();
            window.set_title(&desired);
        }

        // Each tab's label is its focused pane's title (falling back to the tab number).
        let tab_titles: Vec<String> = self
            .workspace
            .tabs
            .iter()
            .map(|t| {
                let Some(term) = self.terms.get(&t.focus) else {
                    return t.title.clone();
                };
                let title = if term.title.is_empty() {
                    t.title.clone()
                } else {
                    term.title.clone()
                };
                // Remote tabs carry a host prefix so they're distinguishable at a glance.
                match &term.backend {
                    Backend::Remote { label, .. } => format!("{label}: {title}"),
                    Backend::Local { .. } => title,
                }
            })
            .collect();

        // Apply the configurable chrome font size plus potty's shared menu/dialog style.
        apply_chrome_style(&self.egui_ctx, self.config.ui_font_size);

        let raw = self.egui_state.as_mut().unwrap().take_egui_input(&window);
        let mut actions = Vec::new();
        let mut leaves: Vec<(PaneId, egui::Rect)> = Vec::new();
        let mut dividers: Vec<egui::Rect> = Vec::new();
        let mut show_settings = self.show_settings;
        let mut settings_page = self.settings_page;
        let shortcut_capture = self.shortcut_capture;
        let b = self.config.border();
        let border_color = egui::Color32::from_rgb(b.r, b.g, b.b);
        let pane_padding = self.config.pane_padding;
        let feed_items = self.feed_items();
        let mut feed_active = false;
        let chrome_latched = self.chrome_latched;
        let feed_open = self.feed_open;
        let auth_view = self.auth_prompts.first().map(|p| match p {
            AuthPrompt::HostKey {
                host,
                fingerprint,
                status,
                ..
            } => AuthView::HostKey {
                host: host.clone(),
                fingerprint: fingerprint.clone(),
                status: *status,
            },
            AuthPrompt::Text { title, fields, .. } => AuthView::Text {
                title: title.clone(),
                fields: fields.clone(),
            },
        });
        let show_connect = self.show_connect;
        let error = self.error_msg.clone();
        let connect_profiles = self.connect_profile_views();
        let connect_progress = self.connect_progress_views();
        let context_menu_pane = self.context_menu_pane.take();
        // Panes whose connection is a persistent (potty-session) remote — the only ones that can be
        // detached. Computed fresh (owned) so it doesn't tangle with the borrows below.
        let detachable_panes: std::collections::HashSet<PaneId> = self
            .connections
            .values()
            .filter(|c| !c.ephemeral)
            .flat_map(|c| c.routes.values().copied())
            .collect();
        let mut share_ui = self.share_ui();
        self.overview_remote
            .retain(|key, _| self.overview.store.records.contains_key(key));
        self.overview.locations.clear();
        self.context_panes
            .retain(|_, pane| self.workspace.tab_of(*pane).is_some());
        for ((owner, id), pane) in &self.context_panes {
            self.overview
                .locations
                .insert(format!("context:{owner}:{id}"), *pane);
        }
        self.overview.context_refs.clear();
        self.overview.writable_owners.clear();
        if let Some(repo) = &self.contexts {
            self.overview
                .writable_owners
                .insert(repo.snapshot.owner.clone());
        }
        for (owner, conn) in &self.context_remote {
            if self.connections.contains_key(conn) {
                self.overview.writable_owners.insert(owner.clone());
            }
        }
        for (key, record) in &self.overview.store.records {
            let owner = if let Some(conn) = self.overview_remote.get(key) {
                self.context_remote
                    .iter()
                    .find_map(|(owner, id)| (id == conn).then_some(owner))
            } else {
                self.contexts.as_ref().map(|r| &r.snapshot.owner)
            };
            if let Some(owner) = owner
                && let Some(context) = self
                    .overview
                    .snapshots
                    .get(owner)
                    .and_then(|s| s.for_record(record))
            {
                self.overview
                    .context_refs
                    .insert(key.clone(), (owner.clone(), context.id.clone()));
            }
            if record.state == potty::agent::State::Ended {
                continue;
            }
            let pane = if let Some(conn) = self.overview_remote.get(key) {
                self.connections
                    .get(conn)
                    .and_then(|c| record.pane.and_then(|id| c.routes.get(&id).copied()))
            } else {
                record.pane
            };
            if let Some(pane) = pane.filter(|p| self.workspace.tab_of(*p).is_some()) {
                self.overview.locations.insert(key.clone(), pane);
            }
        }
        // A newly attached session had no location when its replayed record arrived. Check
        // after routing is rebuilt, so a finished pipeline is not lost during reconnection.
        self.check_nudges();
        let auth_inputs = &mut self.auth_inputs;
        let mut connect_progress_active = false;
        let connect_host = &mut self.connect_host;
        let connect_name = &mut self.connect_name;
        let connect_use_session = &mut self.connect_use_session;
        let ui_started = Instant::now();
        let full = {
            let ws = &self.workspace;
            let families = &self.font_families;
            let cur_family = self.config.font_family.as_deref();
            let cur_size = self.config.font_size;
            self.egui_ctx.run(raw, |ctx| {
                build_ui(
                    ctx,
                    &mut self.overview,
                    &self.config,
                    ws,
                    families,
                    cur_family,
                    cur_size,
                    &tab_titles,
                    border_color,
                    pane_padding,
                    &mut show_settings,
                    &mut settings_page,
                    shortcut_capture,
                    &mut actions,
                    &mut leaves,
                    &mut dividers,
                    &feed_items,
                    &mut feed_active,
                    chrome_latched,
                    feed_open,
                    auth_view.as_ref(),
                    auth_inputs,
                    show_connect,
                    connect_host,
                    connect_name,
                    connect_use_session,
                    &connect_profiles,
                    &connect_progress,
                    &mut connect_progress_active,
                    error.as_deref(),
                    &detachable_panes,
                    context_menu_pane,
                    &mut share_ui,
                )
            })
        };
        self.egui_repaint_at = egui_repaint_deadline(&full, ui_started);
        self.show_settings = show_settings;
        self.settings_page = settings_page;
        if !self.show_settings {
            self.shortcut_capture = None;
        }
        // Remember whether a popup/menu is open so the next frame's clicks don't leak through
        // the menu into the terminal underneath.
        // The feed overlay isn't a popup, so OR in whether the pointer is over it — otherwise a
        // click on the feed would also start a selection in the terminal beneath it. The auth
        // dialog likewise suppresses terminal mouse handling.
        self.menu_open = self.egui_ctx.memory(|m| m.any_popup_open())
            || feed_active
            || connect_progress_active
            || self.overview.pointer_over
            || share_ui.pointer_over
            || auth_view.is_some()
            || self.show_settings
            || self.show_connect
            || self.error_msg.is_some();
        for a in actions {
            match a {
                Action::SetFontFamily(f) => self.set_font_family(f),
                Action::SetColors(c) => self.set_colors(c),
                Action::SetFontSize(s) => self.set_font_size(s),
                Action::ShowSettings => self.show_settings = true,
                Action::ToggleOverview => {
                    self.overview.toggle();
                    if self.overview.open {
                        self.feed_open = false;
                    }
                    self.request_redraw();
                }
                Action::CaptureShortcut(action) => {
                    self.shortcut_capture = Some(action);
                    self.request_redraw();
                }
                Action::ResetShortcut(action) => self.reset_shortcut(action),
                Action::ActivateNote(key, pane) => self.activate_note(key, pane),
                Action::DismissNote(key) => self.dismiss_note(key, true),
                Action::ShowFeed(open) => {
                    self.feed_open = open;
                    self.request_redraw();
                }
                Action::DismissFeed => {
                    self.feed_open = false;
                    self.chrome_latched = false;
                    self.request_redraw();
                }
                Action::AuthAnswer(accept) => self.answer_auth(accept),
                Action::AuthText(submit) => self.answer_auth_text(submit),
                Action::OpenConnect => {
                    self.show_connect = true;
                    self.request_redraw();
                }
                Action::CloseConnect => {
                    self.show_connect = false;
                    self.request_redraw();
                }
                Action::Connect(host, name) => self.start_connect(&host, &name),
                Action::UseProfile(index) => self.use_connect_profile(index),
                Action::DismissError => {
                    self.error_msg = None;
                    self.request_redraw();
                }
                Action::DetachSession => self.detach_focused_session(),
                Action::CancelConnect(conn) => self.cancel_connect(conn),
                Action::SharePane(pane, mode) => self.share_pane(pane, mode),
                Action::UnsharePane(pane) => {
                    self.shares.unshare(pane);
                    self.share_activity.remove(&pane);
                    self.request_redraw();
                }
                Action::CopyShareId(pane) => self.copy_share_id(pane),
                Action::ShareDecide(pane, id, allow) => {
                    self.shares.decide(pane, id, allow);
                    self.request_redraw();
                }
                // Remote-aware: a split/new-tab from a remote pane stays on its connection; the
                // tab bar's "+" always opens a local shell.
                Action::Split(s) => self.split_pane(s),
                Action::NewTab => self.new_tab(false),
                Action::NewLocalTab => self.new_tab(true),
                a => apply(&mut self.workspace, a),
            }
        }
        for action in std::mem::take(&mut self.overview.actions) {
            if !self.config.saved_contexts
                && matches!(
                    action,
                    overview::OverviewAction::RefreshContexts
                        | overview::OverviewAction::EditContext(_)
                        | overview::OverviewAction::OpenContext { .. }
                )
            {
                continue;
            }
            match action {
                overview::OverviewAction::OpenContext { owner, id } => {
                    self.overview.context_error = None;
                    let mut opened_local = false;
                    let context = self
                        .overview
                        .snapshots
                        .get(&owner)
                        .and_then(|s| s.contexts.get(&id));
                    let cwd = context
                        .and_then(|c| c.sessions.last())
                        .map(|r| PathBuf::from(&r.cwd));
                    if let Some(repo) = &mut self.contexts
                        && repo.snapshot.owner == owner
                    {
                        if let Some(cwd) = cwd.filter(|p| valid_cwd(p)) {
                            self.workspace.new_tab();
                            let pane = self.workspace.active_tab().focus;
                            self.pending_cwds.insert(pane, cwd);
                            repo.bind(&id, self.notify_sock.to_string_lossy().into_owned(), pane);
                            self.context_panes.insert((owner, id), pane);
                            opened_local = true;
                        } else {
                            self.overview
                                .context_failed("The recorded directory no longer exists".into());
                        }
                    } else if let Some(&conn) = self
                        .context_remote
                        .get(&owner)
                        .filter(|conn| self.connections.contains_key(conn))
                    {
                        let remote = self.connections[&conn].next_remote_id;
                        let message = potty::contexts::Message::Open {
                            owner: owner.clone(),
                            id: id.clone(),
                            pane: remote,
                            cols: self.last_dims.cols as u16,
                            rows: self.last_dims.rows as u16,
                        };
                        if self.connections[&conn]
                            .outbound
                            .try_send(Frame::Control(Control::Notify {
                                json: message.json(),
                            }))
                            .is_ok()
                        {
                            self.workspace.new_tab();
                            let pane = self.workspace.active_tab().focus;
                            self.wire_remote_pane(conn, remote, pane, false, None);
                            self.context_panes.insert((owner, id), pane);
                        } else {
                            self.overview
                                .context_failed("Could not request a remote shell".into());
                        }
                    } else {
                        self.overview
                            .context_failed("Reconnect to this host before opening a shell".into());
                    }
                    if opened_local && self.overview.covers_terminal {
                        self.overview.open = false;
                    }
                }
                overview::OverviewAction::RefreshItems => {
                    if let Some(repo) = &mut self.items {
                        match repo.refresh() {
                            Ok(()) => self.overview.set_items(Some(repo.snapshot.clone())),
                            Err(err) => {
                                self.overview.context_error = Some(format!("Work items: {err}"))
                            }
                        }
                    }
                    self.sync_watch();
                }
                overview::OverviewAction::Nudge { nudge, send } => {
                    self.overview.nudges.retain(|n| n != &nudge);
                    if send && let Some(pane) = self.nudge_pane(&nudge) {
                        self.send_nudge(pane, &nudge);
                    }
                }
                overview::OverviewAction::RefreshObserved => {
                    if let Some(watcher) = &self.watcher {
                        watcher.refresh();
                    }
                }
                overview::OverviewAction::Item(edit) => {
                    if let Some(repo) = &mut self.items {
                        if let Err(err) = repo.apply(&edit) {
                            self.overview.context_error = Some(format!("Work items: {err}"));
                            // The edit may have lost to another window; show what is stored.
                            let _ = repo.refresh();
                        }
                        self.overview.set_items(Some(repo.snapshot.clone()));
                    }
                    // What the session already reported goes to its new item now, not only with
                    // its next report.
                    if let potty::items::Edit::Assign { session, .. } = &edit {
                        let records = self.overview.store.records.values();
                        let keys: Vec<String> = records
                            .filter(|r| potty::items::Session::of(r) == *session)
                            .map(|r| r.key())
                            .collect();
                        for key in keys {
                            self.observe_item(&key);
                        }
                    }
                    self.sync_watch();
                }
                overview::OverviewAction::RefreshContexts => {
                    if let Some(repo) = &mut self.contexts {
                        match repo.refresh() {
                            Ok(()) => self.overview.receive_snapshot(repo.snapshot.clone()),
                            Err(err) => self.overview.context_failed(err.to_string()),
                        }
                    }
                    for conn in self.connections.values().filter(|c| !c.ephemeral) {
                        let _ = conn.outbound.try_send(Frame::Control(Control::Notify {
                            json: potty::contexts::Message::Refresh.json(),
                        }));
                    }
                }
                overview::OverviewAction::EditContext(message) => {
                    if let potty::contexts::Message::Edit { owner, .. }
                    | potty::contexts::Message::Dock { owner, .. }
                    | potty::contexts::Message::Forget { owner, .. } = &message
                    {
                        if let Some(repo) = &mut self.contexts
                            && &repo.snapshot.owner == owner
                        {
                            match repo.apply(&message) {
                                Ok(()) => self.overview.receive_snapshot(repo.snapshot.clone()),
                                Err(err) => {
                                    self.overview.context_failed(err.to_string());
                                    if repo.refresh().is_ok() {
                                        self.overview.receive_snapshot(repo.snapshot.clone());
                                    }
                                }
                            }
                        } else if let Some(conn) = self
                            .context_remote
                            .get(owner)
                            .and_then(|id| self.connections.get(id))
                        {
                            if conn
                                .outbound
                                .try_send(Frame::Control(Control::Notify {
                                    json: message.json(),
                                }))
                                .is_err()
                            {
                                self.overview.context_failed(
                                    "Could not send the saved context update".into(),
                                );
                            }
                        } else {
                            self.overview.context_failed(
                                "Reconnect to this host before editing its contexts".into(),
                            );
                        }
                    }
                }
                overview::OverviewAction::Open(key) => {
                    if let Some(&pane) = self.overview.locations.get(&key)
                        && let Some(tab) = self.workspace.tab_of(pane)
                    {
                        self.workspace.active = tab;
                        self.workspace.tabs[tab].focus = pane;
                        // A full-width overview must uncover the selected terminal.
                        if self.overview.covers_terminal {
                            self.overview.open = false;
                        }
                    }
                }
                overview::OverviewAction::Dismiss(record) => {
                    if let Some(conn) = self
                        .overview_remote
                        .get(&record.key())
                        .and_then(|id| self.connections.get(id))
                    {
                        let _ = conn.outbound.try_send(Frame::Control(Control::Notify {
                            json: potty::agent::Message::json(*record),
                        }));
                    }
                }
            }
            self.request_redraw();
        }
        // Actions may have created/destroyed panes — keep a terminal per leaf. (The `leaves`
        // rects reflect the pre-action layout for this frame; egui requests a repaint after the
        // interaction, so the new layout lands next frame.)
        self.reconcile_terms();
        // Push any changed remote layout to its daemon, so a reattach can restore the tree.
        self.sync_layouts();

        let egui::FullOutput {
            platform_output,
            textures_delta,
            shapes,
            pixels_per_point,
            ..
        } = full;
        // Copy/cut in a dialog field goes to Potty's clipboard (egui has none of its own).
        if let Some(cb) = &self.clipboard {
            for command in &platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    cb.store(text.clone());
                }
            }
        }
        self.egui_state
            .as_mut()
            .unwrap()
            .handle_platform_output(&window, platform_output);

        let ppp = pixels_per_point;
        // Fit each active-tab terminal to its pane (may mark it dirty), and remember pane rects
        // for hit-testing. Track the visible set so background output doesn't force redraws.
        for (id, r) in &leaves {
            let dims = dims_for(r.width() * ppp, r.height() * ppp, self.cell_w, self.cell_h);
            self.fit_terminal(*id, dims);
        }
        self.pane_px = leaves
            .iter()
            .map(|(id, r)| {
                (
                    *id,
                    r.min.x * ppp,
                    r.min.y * ppp,
                    r.width() * ppp,
                    r.height() * ppp,
                )
            })
            .collect();
        // A changed visible set means a split/close/tab-switch rearranged panes — their rects
        // may have moved without a dims change, so rebuild all of them this frame.
        let new_visible: std::collections::HashSet<PaneId> =
            leaves.iter().map(|(id, _)| *id).collect();
        if new_visible != self.visible {
            self.dirty.extend(new_visible.iter().copied());
        }
        self.visible = new_visible;
        // A full-window overview hides every terminal. Hidden animations cannot advance in
        // prepare_pane, so retire them here rather than scheduling frames indefinitely.
        self.animating.retain(|id| self.visible.contains(id));

        // Geometry damage: any pane whose pixel rect moved/resized (drag-resize a divider, window
        // resize) has its cached buffers positioned for the old rect — rebuild it.
        for (id, ox, oy, w, h) in &self.pane_px {
            let cur = (*ox, *oy, *w, *h);
            if self.last_rect.get(id) != Some(&cur) {
                self.dirty.insert(*id);
                self.last_rect.insert(*id, cur);
            }
        }
        // Divider grab regions → physical px, for the mouse handler to yield to egui.
        self.divider_px = dividers
            .iter()
            .map(|r| {
                (
                    r.min.x * ppp,
                    r.min.y * ppp,
                    r.width() * ppp,
                    r.height() * ppp,
                )
            })
            .collect();

        let prims = self.egui_ctx.tessellate(shapes, ppp);

        // Damage tracking: re-prepare only the visible panes flagged dirty; the rest render from
        // their cached buffers. We lock each dirty pane just long enough to rebuild it.
        let focus = self.focus();
        // A focus move re-prepares both panes involved so focus dimming can transition.
        if self.last_focus != focus {
            if self.terms.contains_key(&self.last_focus) {
                self.dirty.insert(self.last_focus);
            }
            self.dirty.insert(focus);
            self.last_focus = focus;
        }
        let cursor_thickness = self.config.cursor_thickness;
        let now = Instant::now();
        // Panes whose content was rebuilt this frame — their backbuffers need re-rendering.
        let mut rendered: Vec<u64> = Vec::new();
        for (id, r) in &leaves {
            if self.dirty.remove(id)
                && let Some(term) = self.arc(*id)
            {
                let view_px = (
                    (r.width() * ppp).round().max(1.0) as u32,
                    (r.height() * ppp).round().max(1.0) as u32,
                );
                // Only the focused pane's cursor blinks; suppress it during the off phase.
                let show_cursor = *id != focus || self.blink_on;
                let guard = term.lock().unwrap();
                let anim = self.state.as_mut().unwrap().prepare_pane(
                    *id,
                    &guard,
                    view_px,
                    show_cursor,
                    cursor_thickness,
                    now,
                    *id == focus,
                );
                rendered.push(*id);
                if anim {
                    self.animating.insert(*id);
                } else {
                    self.animating.remove(id);
                }
            }
        }
        // A pane that went off-screen mid-fade would otherwise pin the frame loop forever.
        self.animating.retain(|id| self.visible.contains(id));

        let panes: Vec<(egui::Rect, u64)> = leaves.iter().map(|(id, r)| (*r, (*id))).collect();
        let renderer = self.egui_renderer.as_mut().unwrap();
        if let Some(state) = self.state.as_mut() {
            // egui-wgpu reports a dead device by panicking, not by erroring: half a dozen sites
            // in `update_buffers` / `update_texture` unwrap what a lost device turns into `None`
            // ("Failed to create staging buffer for index data…"). `render` bails out on a loss
            // it can see beforehand, but the device can equally die *inside* one of those calls,
            // and then no prior check can help — the panic is the first notice we get.
            //
            // Catching it is sound here rather than merely expedient: everything the unwind
            // could leave inconsistent — the egui renderer, the device, every buffer and texture
            // on it — is exactly what `rebuild_gpu` throws away and builds again. Nothing that
            // survives the frame is device-derived, and no terminal lock is held this far into
            // it (the panes were prepared and unlocked above), so no `Mutex` can be poisoned.
            let painted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                state.render(renderer, &textures_delta, &prims, ppp, &panes, &rendered);
            }));
            if painted.is_err() {
                // Already logged by the panic hook. Recovery is the same as for any lost device:
                // the next frame rebuilds. Should the panic prove to be our own bug rather than a
                // dying driver it will simply recur, and the backoff in `rebuild_gpu` keeps that
                // to one attempt per interval — a slow, logged, survivable loop instead of a
                // process that disappears mid-session.
                state.mark_lost("panic while painting");
            } else if state.is_lost() {
                // The device died part-way through the frame without panicking. That frame is
                // lost, but the next one rebuilds — and `set_device_lost_callback` has no window
                // to poke, so ask here.
                state.window.request_redraw();
            }
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Keyed on the window, not the GPU state: a rebuild after device loss can leave `state`
        // empty for a moment, and a second `resumed` must not open a second window.
        if self.window.is_some() {
            return;
        }

        let icon = winit::window::Icon::from_rgba(WINDOW_ICON_RGBA.to_vec(), 64, 64).ok();
        let attrs = Window::default_attributes()
            .with_title("potty")
            .with_inner_size(LogicalSize::new(960.0, 600.0))
            .with_window_icon(icon);
        // Wayland has no per-window icon protocol — set the app_id so KWin matches the installed
        // `.desktop` (and its Icon=) instead. (Shadow rather than `mut` so Windows stays warning-free.)
        #[cfg(target_os = "linux")]
        let attrs = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attrs.with_name(APP_ID, "potty")
        };
        let window = Arc::new(event_loop.create_window(attrs).unwrap());

        let size = window.inner_size();
        let scale = window.scale_factor() as f32;
        self.scale = scale;
        self.window = Some(window.clone());

        // Load config (writing a default file on first run) before touching the GPU — the
        // backend to use comes from it.
        if !self.config_path.exists() {
            Config::default().save(&self.config_path);
        }
        self.config = Config::load(&self.config_path);
        self.configure_contexts();
        self.configure_items();

        // The handle (not the instance) is what's kept: a rebuild after device loss needs a
        // brand-new instance, and by then the `ActiveEventLoop` is no longer in hand.
        let display = event_loop.owned_display_handle();
        self.display_handle = Some(display.clone());

        let mut state = match build_gpu(window.clone(), &display, &self.config, scale) {
            Ok(s) => s,
            Err(e) => {
                log_diag(&format!("no usable GPU at startup ({e}) - exiting"));
                event_loop.exit();
                return;
            }
        };
        self.font_families = state.grid.families().to_vec();
        apply_gpu_config(&mut state, &self.config, scale);
        let m = state.grid.metrics();
        self.cell_w = m.w;
        self.cell_h = m.h;

        // Watch the config directory; any change triggers a reload (robust to write-rename).
        if let Some(dir) = self.config_path.parent().map(|p| p.to_path_buf()) {
            let _ = std::fs::create_dir_all(&dir);
            let proxy = self.proxy.clone();
            if let Ok(mut w) =
                notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                    if let Ok(event) = res {
                        // Only react to real content changes. Reacting to reads (Access) or
                        // atime/permission churn (Modify::Metadata) creates a feedback loop —
                        // ReloadConfig re-reads the file, which trips the watcher again — and two
                        // instances watching the same dir ping-pong each other's reads to 100% CPU.
                        let ignore = matches!(
                            event.kind,
                            notify::EventKind::Access(_)
                                | notify::EventKind::Modify(notify::event::ModifyKind::Metadata(_))
                        );
                        if !ignore {
                            let _ = proxy.send_event(UserEvent::ReloadConfig);
                        }
                    }
                })
                && w.watch(&dir, notify::RecursiveMode::NonRecursive).is_ok()
            {
                self._watcher = Some(w);
            }
        }

        // Initial grid size from the content area (window minus the top bar). New panes spawn
        // at this size until the first redraw fits them to their actual rect.
        self.last_dims = dims_for(
            size.width as f32,
            size.height as f32 - TOPBAR * scale,
            self.cell_w,
            self.cell_h,
        );

        // egui plumbing.
        let egui_state = egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            window.as_ref(),
            Some(scale),
            Some(winit::window::Theme::Dark),
            Some(state.device.limits().max_texture_dimension_2d as usize),
        );
        // Accept IME commits so an active ibus/fcitx can't swallow input (layout-agnostic safety net).
        window.set_ime_allowed(true);

        // Platform clipboard (Wayland seat on Linux, Win32 on Windows). See `clip`.
        self.clipboard = clip::Clipboard::new(&window);
        match &self.clipboard {
            Some(cb) => eprintln!("potty: clipboard backend: {}", cb.backend()),
            None => {
                eprintln!("potty: no clipboard available for this display; copy and paste are off")
            }
        }
        let egui_renderer = egui_wgpu::Renderer::new(
            &state.device,
            state.surface_config.format,
            egui_wgpu::RendererOptions::default(),
        );

        self.state = Some(state);
        self.egui_state = Some(egui_state);
        self.egui_renderer = Some(egui_renderer);

        // Spawn the home terminal (and any other leaves, though there's only one at startup).
        self.reconcile_terms();
        // Kick the first frame — `visible` is still empty, so an early Wake wouldn't.
        self.request_redraw();
        // Spike: optionally auto-connect to a remote test host (see `maybe_test_connect`), or open
        // the connect dialog (for testing the UI without clicking the menu).
        self.maybe_test_connect();
        if std::env::var_os("POTTY_TEST_CONNECT").is_some() {
            self.show_connect = true;
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Drop the clipboard before the Wayland connection is torn down — its worker thread
        // holds the wl_display, and using it after teardown segfaults.
        self.clipboard = None;
        for path in &self.notify_paths {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Sleep until UI repaint deadlines or cursor blinks; terminal animations keep frames coming
    /// only while in flight. With none of these active, wait for input or terminal output.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        use winit::event_loop::ControlFlow;
        // A GPU rebuild that found no adapter retries on a timer. Without this the app would sit
        // idle with no renderer and nothing to wake it, which looks exactly like a hang.
        if let Some(at) = self.gpu_retry_at {
            if Instant::now() >= at {
                self.gpu_retry_at = None;
                self.rebuild_gpu();
            }
            if let Some(next) = self.gpu_retry_at {
                event_loop.set_control_flow(ControlFlow::WaitUntil(next));
                return;
            }
        }
        // During teardown the workspace is empty; `focus()` would index an empty leaf vec and
        // panic — and unwinding back through winit's C frames becomes a segfault.
        if self.state.is_none() || self.terms.is_empty() {
            return;
        }
        let now = Instant::now();
        if self.egui_repaint_at.is_some_and(|at| now >= at) {
            // Consume the deadline before requesting a frame, so it cannot cause a busy wait
            // while the platform is still delivering that redraw.
            self.egui_repaint_at = None;
            self.request_redraw();
        }
        let mut deadline = self.egui_repaint_at;
        if self.visible.contains(&self.focus()) && self.focused_cursor_blinks() {
            let next = *self.blink_next.get_or_insert(now + BLINK_INTERVAL);
            if now >= next {
                self.blink_on = !self.blink_on;
                self.blink_next = Some(now + BLINK_INTERVAL);
                let focus = self.focus();
                self.dirty.insert(focus);
                self.request_redraw();
            }
            let blink_next = self.blink_next.unwrap_or(now + BLINK_INTERVAL);
            deadline = Some(deadline.map_or(blink_next, |d| d.min(blink_next)));
        } else {
            // Not blinking: make sure the cursor is shown.
            if !self.blink_on {
                self.blink_on = true;
                self.dirty.insert(self.focus());
                self.request_redraw();
            }
            self.blink_next = None;
        }
        // Glyph fades in flight: keep those panes re-preparing every frame. The redraw request
        // is what actually paces the loop (vsync via Fifo); the timer is only a fallback wake.
        if !self.animating.is_empty() {
            self.animating.retain(|id| self.terms.contains_key(id));
            self.dirty.extend(self.animating.iter().copied());
            self.request_redraw();
            let anim_next = now + Duration::from_millis(8);
            deadline = Some(deadline.map_or(anim_next, |d| d.min(anim_next)));
        }
        event_loop.set_control_flow(match deadline {
            Some(d) => ControlFlow::WaitUntil(d),
            None => ControlFlow::Wait,
        });
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            // PTY output: mark the pane dirty; redraw only if it's on screen (a background
            // pane's output is absorbed until its tab is shown). Re-arm the reader's coalescing
            // flag so further output sends a fresh wake.
            UserEvent::Wake(id) => {
                if let Some(t) = self.terms.get(&id) {
                    t.wake_pending.store(false, Ordering::Release);
                }
                // Output in the focused pane keeps its cursor solid (and restarts the blink cycle).
                if !self.terms.is_empty() && id == self.focus() {
                    self.reset_blink();
                }
                self.touch(id);
            }
            UserEvent::Share(share::Event::Input { pane, bytes }) => {
                // The mode may have changed since the server checked it.
                let allowed = self
                    .shares
                    .list()
                    .get(&pane)
                    .is_some_and(|(_, mode)| *mode != share::Mode::ReadOnly);
                if allowed {
                    self.scroll(pane, Scroll::Bottom);
                    self.write_pty(pane, &bytes);
                    self.share_activity
                        .insert(pane, (Instant::now(), "Agent typing"));
                    self.request_redraw();
                }
            }
            UserEvent::Share(share::Event::Pending { .. }) => {
                // Bring the question to the user's attention, like a waiting agent session.
                if let Some(state) = &self.state
                    && !state.window.has_focus()
                {
                    state
                        .window
                        .request_user_attention(Some(UserAttentionType::Informational));
                }
                self.request_redraw();
            }
            UserEvent::Share(share::Event::Refused { pane }) => {
                self.share_activity
                    .insert(pane, (Instant::now(), SHARE_REFUSED));
                self.request_redraw();
            }
            UserEvent::Share(share::Event::Read { pane }) => {
                // A read is the least telling activity: don't cover typing or a refusal.
                let busy = self.share_activity.get(&pane).is_some_and(|(at, what)| {
                    *what != "Agent reading" && at.elapsed() < share_flash(what)
                });
                if !busy {
                    self.share_activity
                        .insert(pane, (Instant::now(), "Agent reading"));
                }
                self.request_redraw();
            }
            UserEvent::Bell(id) => {
                if let Some(state) = self.state.as_mut() {
                    state.grid.bell(id);
                }
                self.touch(id);
            }
            UserEvent::CommandExit(id, code) => self.on_command_exit(id, code),
            UserEvent::ReloadConfig => {
                let cfg = Config::load(&self.config_path);
                self.apply_config(cfg);
            }
            // OSC 52: app wrote the system clipboard.
            UserEvent::ClipboardStore(text) => {
                if let Some(cb) = &self.clipboard {
                    cb.store(text);
                }
            }
            // OSC 52: app reads the clipboard; format the response and send it to that pane.
            UserEvent::ClipboardLoad(pane, fmt) => {
                let text = self.clipboard.as_ref().and_then(|cb| cb.load());
                if let Some(t) = text {
                    let response = fmt(&t);
                    self.write_pty(pane, response.as_bytes());
                }
            }
            // Terminal query response (DSR, DA, cursor position, …).
            UserEvent::PtyWrite(pane, text) => self.write_pty(pane, text.as_bytes()),
            UserEvent::NudgeEnter(pane, nudge) => {
                if self.nudge_pane(&nudge) == Some(pane) {
                    self.write_pty(pane, b"\r");
                }
            }
            // The pane's program set / reset its title — redraw to refresh tab + window title.
            UserEvent::Title(pane, title) => {
                if let Some(t) = self.terms.get_mut(&pane) {
                    t.title = title;
                }
                self.request_redraw();
            }
            UserEvent::ResetTitle(pane) => {
                if let Some(t) = self.terms.get_mut(&pane) {
                    t.title = t.default_title.clone();
                }
                self.request_redraw();
            }
            // A shell exited — close its pane. Exit the app once no terminals remain.
            UserEvent::PaneExited(id) => self.close_pane(event_loop, id),
            // An agentic CLI (via `potty-notify`) raised/cleared an attention note.
            UserEvent::Notify(note) => self.on_local_note(note),
            UserEvent::OverviewRecord(record) => {
                let key = record.key();
                self.overview.store.merge(*record);
                if let Some(repo) = &mut self.contexts
                    && let Some(record) = self.overview.store.records.get(&key)
                {
                    match repo.observe(record) {
                        Ok(true) => self.overview.receive_snapshot(repo.snapshot.clone()),
                        Ok(false) => {}
                        Err(err) => self.overview.context_failed(err.to_string()),
                    }
                }
                self.observe_item(&key);
                self.request_redraw();
            }
            UserEvent::Observed(update) => {
                self.overview.observed(*update);
                self.check_nudges();
                self.request_redraw();
            }
            UserEvent::PeerNotify(note) => self.on_peer_note(note),
            UserEvent::PeerFocus {
                instance,
                host,
                session,
                pane,
            } => self.on_peer_focus(instance, host, session, pane),
            UserEvent::PeerDismiss {
                instance,
                host,
                session,
            } => self.on_peer_dismiss(instance, host, session),
            // A remote session connected — give it a tab with one shell pane.
            // A cancelled connection's late events: dropping `outbound` closes the transport.
            UserEvent::RemoteConnected { conn, .. }
            | UserEvent::RemoteFrame(conn, _)
            | UserEvent::RemoteDisconnected { conn, .. }
            | UserEvent::RemoteError {
                conn: Some(conn), ..
            } if self.cancelled_conns.contains(&conn) => {}
            UserEvent::RemoteConnected {
                conn,
                target,
                display_name,
                outbound,
                ephemeral,
            } => self.on_remote_connected(conn, target, display_name, outbound, ephemeral),
            // Output / lifecycle from a remote session.
            UserEvent::RemoteFrame(conn, frame) => self.on_remote_frame(event_loop, conn, frame),
            UserEvent::RemoteDisconnected { conn, msg } => {
                self.connect_progress.remove(&conn);
                if self.connections.contains_key(&conn) {
                    self.detach_connection(conn);
                    self.error_msg = Some(msg);
                    self.request_redraw();
                }
            }
            UserEvent::RemoteError { conn, msg } => {
                remote::sshdbg(format!("gui: showing error dialog: {msg}"));
                // Drop a registered-but-paneless connection (a handshake that never completed), so
                // it doesn't linger in the map.
                if let Some(conn) = conn {
                    self.connect_progress.remove(&conn);
                }
                if let Some(conn) = conn
                    && self
                        .connections
                        .get(&conn)
                        .is_some_and(|c| c.routes.is_empty())
                {
                    self.connections.remove(&conn);
                }
                self.error_msg = Some(msg);
                self.request_redraw();
            }
            // A connection needs the user — queue it and show the dialog.
            UserEvent::Auth(prompt) => {
                self.auth_prompts.push(prompt);
                self.request_redraw();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        // Decide what NOT to hand egui:
        //  - All keyboard input: the chrome is mouse-only by design, so egui must not steal keys
        //    (Tab navigating widgets, Space/Enter activating a focused tab) from the terminal.
        //  - A plain right-click over a mouse-reporting pane: it belongs to the app, not our
        //    context menu (shift, or a non-reporting pane, lets egui open the menu as usual).
        //  - macOS reports Control-click as a primary click; Potty treats it as a menu trigger
        //    instead of letting egui see a normal left click.
        let withhold_from_egui = match &event {
            // Keys normally go to the focused pane, not egui — except while a dialog text field is
            // open, when egui needs them.
            WindowEvent::KeyboardInput { .. } => !self.text_input_active(),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => {
                let mods = self.mods.state();
                let shift = mods.shift_key();
                let control = mods.control_key();
                self.pane_at(self.mouse_px.0, self.mouse_px.1)
                    .is_some_and(|id| {
                        let (report, ..) = self.mouse_modes(id);
                        terminal_mouse_claims_context_click(*button, report, shift)
                            || macos_pane_context_click(*button, control)
                    })
            }
            _ => false,
        };

        let bare_text_commit = matches!(&event, WindowEvent::Ime(Ime::Commit(_)))
            && ime_commit_needs_text_fallback(self.text_input_active(), self.ime_had_preedit);
        let mut egui_consumed = false;
        if let Some(window) = self.state.as_ref().map(|s| s.window.clone())
            && let Some(es) = self.egui_state.as_mut()
        {
            if bare_text_commit {
                // KDE/Wayland can switch from `KeyboardInput.text` to bare IME commits after
                // the first character. A bare commit is plain text, not a composition event.
                if let WindowEvent::Ime(Ime::Commit(text)) = &event {
                    es.egui_input_mut()
                        .events
                        .push(egui::Event::Text(text.clone()));
                }
                egui_consumed = true;
                window.request_redraw();
            } else if !withhold_from_egui {
                // egui has no clipboard of its own (see Cargo.toml): hand it ours just before a
                // paste shortcut, which it then reads back as its clipboard text.
                if let WindowEvent::KeyboardInput { event: key, .. } = &event
                    && key.state == ElementState::Pressed
                    && is_paste_shortcut(&key.logical_key, &key.physical_key, self.mods.state())
                    && let Some(text) = self.clipboard.as_ref().and_then(|c| c.load())
                {
                    es.set_clipboard_text(text);
                }
                let resp = es.on_window_event(&window, &event);
                egui_consumed = resp.consumed;
                // This event is already being painted below. Scheduling it again creates an
                // endless redraw loop; UI follow-up frames come from viewport repaint_delay.
                if resp.repaint && !matches!(event, WindowEvent::RedrawRequested) {
                    window.request_redraw();
                }
            }
        }

        // Keep a preedit latched through `Preedit(_, None)`: several IMEs end the visible
        // preedit immediately before sending its Commit. Commit/Disabled finish the composition.
        match &event {
            WindowEvent::Ime(Ime::Preedit(text, Some(_))) => {
                // An empty positioned preedit means a cancelled/cleared composition. A commit
                // that finalizes a composition arrives after `Preedit(_, None)` instead.
                self.ime_had_preedit = !text.is_empty();
            }
            WindowEvent::Ime(Ime::Commit(_)) | WindowEvent::Ime(Ime::Disabled) => {
                self.ime_had_preedit = false;
            }
            _ => {}
        }

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse_px = (position.x, position.y);
                let shift = self.mods.state().shift_key();
                if let Some(id) = self.mouse_pane {
                    // An interaction is in progress — it stays with its origin pane.
                    let (report, sgr, motion, drag) = self.mouse_modes(id);
                    if report && !shift {
                        match self.mouse_held {
                            Some(cb) if drag || motion => self.report_motion(id, cb, sgr),
                            _ => {}
                        }
                    } else if self.selecting {
                        self.update_selection();
                    }
                } else if let Some(id) = self.pane_at(position.x, position.y) {
                    // Hover motion (no button): only meaningful for any-motion tracking (1003).
                    let (report, sgr, motion, _) = self.mouse_modes(id);
                    if report && !shift && motion {
                        self.report_motion(id, 3, sgr); // 3 = no button
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                // A menu/popup, the settings window, or a divider grab — let egui own this click.
                if self.menu_open
                    || self.show_settings
                    || self.on_divider(self.mouse_px.0, self.mouse_px.1)
                {
                    return;
                }
                let shift = self.mods.state().shift_key();
                let Some(id) = self.pane_at(self.mouse_px.0, self.mouse_px.1) else {
                    return;
                };
                let (report, sgr, ..) = self.mouse_modes(id);
                let pressed = state == ElementState::Pressed;
                let control = self.mods.state().control_key();
                let context_click = macos_pane_context_click(button, control);
                if context_click && !terminal_mouse_claims_context_click(button, report, shift) {
                    if pressed {
                        self.workspace.focus(id);
                        self.context_menu_pane = Some(id);
                        self.request_redraw();
                    }
                    return;
                }
                let cb = match button {
                    MouseButton::Left => Some(0),
                    MouseButton::Middle => Some(1),
                    MouseButton::Right => Some(2),
                    _ => None,
                };
                // App mouse mode (and no Shift) → forward to the app (Zellij/vim/htop select).
                // Shift bypasses reporting and forces our local selection — the standard override.
                if report && !shift {
                    if pressed {
                        self.workspace.focus(id);
                    }
                    if let Some(cb) = cb
                        && let Some((col, row)) = self.cell_vp(id, self.mouse_px.0, self.mouse_px.1)
                    {
                        self.mouse_held = if pressed { Some(cb) } else { None };
                        self.mouse_pane = if pressed { Some(id) } else { None };
                        self.last_report_cell = Some((col, row));
                        self.report_mouse(id, cb, pressed, col, row, sgr);
                    }
                    self.request_redraw();
                } else {
                    match (button, state) {
                        (MouseButton::Left, ElementState::Pressed) => {
                            self.workspace.focus(id);
                            self.mouse_pane = Some(id);
                            self.start_selection();
                        }
                        (MouseButton::Left, ElementState::Released) if self.selecting => {
                            self.end_selection()
                        }
                        (MouseButton::Middle, ElementState::Pressed) => {
                            let text = self.clipboard.as_ref().and_then(|cb| cb.load_primary());
                            if let Some(t) = text {
                                self.paste_text(id, &t);
                            }
                        }
                        _ => {}
                    }
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m,
            WindowEvent::KeyboardInput { event, .. } => self.on_key(&event),
            // IME commit (composed text, or text from an active input-method framework).
            WindowEvent::Ime(Ime::Commit(text))
                if terminal_should_receive_ime_commit(
                    !self.terms.is_empty(),
                    self.text_input_active() || self.overview.covers_terminal,
                    egui_consumed,
                ) =>
            {
                let focus = self.focus();
                self.write_pty(focus, text.as_bytes());
            }
            WindowEvent::MouseWheel { delta, .. } if !self.menu_open && !self.show_settings => {
                // Positive = up / into history. 3 lines per wheel notch; touchpad by pixels.
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => {
                        wheel_lines(&mut self.wheel_rest, y as f64 * 3.0)
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        wheel_lines(&mut self.wheel_rest, p.y / self.cell_h.max(1.0) as f64)
                    }
                };
                if lines != 0 {
                    let Some(id) = self.pane_at(self.mouse_px.0, self.mouse_px.1) else {
                        return;
                    };
                    let (report, sgr, ..) = self.mouse_modes(id);
                    if report && !self.mods.state().shift_key() {
                        // Forward as wheel buttons (64 = up, 65 = down) so the app scrolls.
                        let cb = if lines > 0 { 64 } else { 65 };
                        if let Some((col, row)) = self.cell_vp(id, self.mouse_px.0, self.mouse_px.1)
                        {
                            for _ in 0..lines.unsigned_abs() {
                                self.report_mouse(id, cb, true, col, row, sgr);
                            }
                        }
                    } else {
                        self.on_wheel(id, lines);
                    }
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(state) = &mut self.state {
                    state.surface_config.width = size.width.max(1);
                    state.surface_config.height = size.height.max(1);
                    state
                        .surface
                        .configure(&state.device, &state.surface_config);
                    state.window.request_redraw();
                }
                // Every pane's pixel rect (and the surface uniform) changed — rebuild all.
                self.dirty.extend(self.terms.keys().copied());
            }
            WindowEvent::RedrawRequested => self.redraw(),
            _ => {}
        }
    }
}

/// Listen on this instance's attention-feed sockets and forward each message into the event loop.
/// Raw `Note` JSON is the public helper contract; wrapped `InstanceMessage` JSON is the private
/// fan-out/focus protocol between live GUI instances. Unix sockets, or named pipes on Windows.
fn spawn_notify_listener(proxy: EventLoopProxy<UserEvent>, instance_path: &Path) -> Vec<PathBuf> {
    use interprocess::local_socket::Listener;
    use std::io::{BufRead, BufReader, Read};

    #[cfg(unix)]
    fn prepare_socket_dir(path: &Path) {
        let Some(dir) = path.parent() else {
            return;
        };
        let _ = std::fs::create_dir_all(dir);
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    // Named pipes need no directory and leave nothing stale behind.
    #[cfg(not(unix))]
    fn prepare_socket_dir(_path: &Path) {}

    fn bind_unique(path: &Path) -> Option<Listener> {
        prepare_socket_dir(path);
        #[cfg(unix)]
        let _ = std::fs::remove_file(path);
        match feed::listen(path) {
            Ok(listener) => Some(listener),
            Err(err) => {
                eprintln!(
                    "potty: attention feed disabled (socket {}: {err})",
                    path.display()
                );
                None
            }
        }
    }

    fn bind_compat(path: &Path) -> Option<Listener> {
        prepare_socket_dir(path);
        match feed::listen(path) {
            Ok(listener) => Some(listener),
            Err(_) if feed::connect(path).is_ok() => None,
            #[cfg(unix)]
            Err(_) => {
                let _ = std::fs::remove_file(path);
                feed::listen(path).ok()
            }
            #[cfg(not(unix))]
            Err(_) => None,
        }
    }

    fn spawn_acceptor(proxy: EventLoopProxy<UserEvent>, listener: Listener) {
        use interprocess::local_socket::prelude::*;
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_recv_timeout(Some(Duration::from_secs(1)));
                // Cap the read so a rogue client can't make us allocate unbounded.
                let mut line = String::new();
                if BufReader::new(stream.take(64 * 1024))
                    .read_line(&mut line)
                    .is_err()
                {
                    continue;
                }
                handle_notify_line(&proxy, line.trim());
            }
        });
    }

    let mut owned = Vec::new();
    if let Some(listener) = bind_unique(instance_path) {
        owned.push(instance_path.to_path_buf());
        spawn_acceptor(proxy.clone(), listener);
    }

    // Compatibility path for older shells/hooks that still target the fixed default socket. Only
    // bind it if no live process answers there; do not steal it from another running instance.
    let compat = feed::default_socket_path();
    if let Some(listener) = bind_compat(&compat) {
        owned.push(compat);
        spawn_acceptor(proxy, listener);
    }
    owned
}

fn handle_notify_line(proxy: &EventLoopProxy<UserEvent>, line: &str) {
    if let Some(record) = potty::agent::Message::parse(line) {
        let _ = proxy.send_event(UserEvent::OverviewRecord(Box::new(record)));
        return;
    }
    if let Ok(msg) = serde_json::from_str::<feed::InstanceMessage>(line) {
        let event = match msg {
            feed::InstanceMessage::Note { note } => UserEvent::PeerNotify(note),
            feed::InstanceMessage::Focus {
                instance,
                host,
                session,
                pane,
            } => UserEvent::PeerFocus {
                instance,
                host,
                session,
                pane,
            },
            feed::InstanceMessage::Dismiss {
                instance,
                host,
                session,
            } => UserEvent::PeerDismiss {
                instance,
                host,
                session,
            },
        };
        let _ = proxy.send_event(event);
        return;
    }

    if let Ok(note) = serde_json::from_str::<feed::Note>(line)
        && note.v == feed::SCHEMA_VERSION
    {
        let _ = proxy.send_event(UserEvent::Notify(note));
    }
}

fn send_instance_message(path: &Path, msg: &feed::InstanceMessage) -> std::io::Result<()> {
    feed::send_line(
        path,
        &serde_json::to_string(msg).map_err(std::io::Error::other)?,
    )
}

/// Whole lines to scroll for a wheel event of `delta` lines, carrying the fraction in `rest`.
/// Touchpads (and high-resolution wheels) send many events worth a fraction of a line each; on
/// Wayland a touchpad event is a few pixels. Truncating each one on its own dropped nearly all of
/// them. A change of direction discards the leftover so the reversal responds at once.
fn wheel_lines(rest: &mut f64, delta: f64) -> i32 {
    if *rest * delta < 0.0 {
        *rest = 0.0;
    }
    *rest += delta;
    let lines = rest.trunc();
    *rest -= lines;
    lines as i32
}

/// The shortcuts egui treats as paste: Ctrl/Cmd+V (with or without Shift; the physical V key for
/// layouts without Latin letters) and Shift+Insert.
fn is_paste_shortcut(
    logical: &Key,
    physical: &winit::keyboard::PhysicalKey,
    mods: winit::keyboard::ModifiersState,
) -> bool {
    use winit::keyboard::{KeyCode, PhysicalKey};
    let command = if cfg!(target_os = "macos") {
        mods.super_key()
    } else {
        mods.control_key()
    };
    let v = matches!(logical, Key::Character(c) if c.eq_ignore_ascii_case("v"))
        || *physical == PhysicalKey::Code(KeyCode::KeyV);
    (command && v) || (mods.shift_key() && matches!(logical, Key::Named(NamedKey::Insert)))
}

fn new_instance_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

fn main() {
    install_panic_hook();
    let event_loop = EventLoop::<UserEvent>::with_user_event().build().unwrap();
    let proxy = event_loop.create_proxy();
    let instance_id = new_instance_id();
    let notify_sock = feed::instance_socket_path(&instance_id);
    let notify_paths = spawn_notify_listener(proxy.clone(), &notify_sock);
    let mut app = App::new(proxy, instance_id, notify_sock, notify_paths);
    if std::env::args_os().any(|arg| arg == "--overview-demo") {
        app.overview = overview::Overview::demo();
    }
    event_loop.run_app(&mut app).unwrap();
}

#[cfg(test)]
mod tests {
    use super::{
        alt_is_meta, alt_modifier, backend_chain, csi_tilde, cursor_key, egui_repaint_deadline,
        fn_key, ime_commit_needs_text_fallback, macos_control_click, macos_pane_context_click,
        meta_prefixed, stale_terminal_ids, terminal_mouse_claims_context_click,
        terminal_should_receive_ime_commit, xterm_modifier,
    };
    use crate::config::Config;
    use std::collections::HashSet;
    use winit::event::MouseButton;

    #[test]
    fn touchpad_pixels_add_up_to_lines() {
        use super::wheel_lines;
        // 24 px cells, a GNOME touchpad swipe in 6 px steps: each step alone is a quarter line.
        let mut rest = 0.0;
        let lines: i32 = (0..8).map(|_| wheel_lines(&mut rest, 6.0 / 24.0)).sum();
        assert_eq!(lines, 2);
        // Reversing drops the leftover instead of spending it against the new direction.
        let mut rest = 0.0;
        assert_eq!(wheel_lines(&mut rest, 0.9), 0);
        assert_eq!(wheel_lines(&mut rest, -0.5), 0);
        assert_eq!(wheel_lines(&mut rest, -0.5), -1);
        // A wheel notch stays three lines.
        let mut rest = 0.0;
        assert_eq!(wheel_lines(&mut rest, 3.0), 3);
        assert_eq!(wheel_lines(&mut rest, -3.0), -3);
    }

    #[test]
    fn paste_shortcuts_for_dialog_fields() {
        use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
        let v = PhysicalKey::Code(KeyCode::KeyV);
        let ins = PhysicalKey::Code(KeyCode::Insert);
        let cmd = if cfg!(target_os = "macos") {
            ModifiersState::SUPER
        } else {
            ModifiersState::CONTROL
        };
        let paste = |k: Key, p, m| super::is_paste_shortcut(&k, &p, m);
        assert!(paste(Key::Character("v".into()), v, cmd));
        assert!(paste(
            Key::Character("V".into()),
            v,
            cmd | ModifiersState::SHIFT
        ));
        // A layout without Latin letters still pastes with the physical V key.
        assert!(paste(Key::Character("м".into()), v, cmd));
        assert!(paste(
            Key::Named(NamedKey::Insert),
            ins,
            ModifiersState::SHIFT
        ));
        assert!(!paste(
            Key::Character("v".into()),
            v,
            ModifiersState::empty()
        ));
        assert!(!paste(
            Key::Character("c".into()),
            PhysicalKey::Code(KeyCode::KeyC),
            cmd
        ));
    }

    /// A waiting input shows on its badge even when not hovered, and as a notice when its pane
    /// is on another tab; the buttons answer it.
    #[test]
    #[allow(deprecated)]
    fn confirm_prompt_shows_without_hover_and_from_other_tabs() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config as TermConfig, Term, test::TermSize};
        use potty::share::{Mode, Registry};
        use std::sync::{Arc, Mutex};

        let registry = Arc::new(Registry::new("1-1"));
        let term = Arc::new(Mutex::new(Term::new(
            TermConfig::default(),
            &TermSize::new(40, 5),
            VoidListener,
        )));
        let mut ws = crate::workspace::Workspace::new();
        let pane = ws.active_tab().focus;
        registry
            .share(pane, Mode::Confirm, term, Default::default())
            .unwrap();
        let asker = {
            let registry = registry.clone();
            std::thread::spawn(move || {
                registry.confirm(
                    pane,
                    "$ systemctl restart nginx".into(),
                    std::time::Duration::from_secs(5),
                    &|_| {},
                )
            })
        };
        while registry.pending(pane).is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let ctx = egui::Context::default();
        super::apply_chrome_style(&ctx, 13.0);
        let frame = |ws: &crate::workspace::Workspace| {
            let mut share_ui = super::ShareUi::default();
            share_ui.badges.insert(
                pane,
                super::ShareBadge {
                    mode: Mode::Confirm,
                    activity: None,
                    pending: registry.pending(pane),
                },
            );
            let mut overview = crate::overview::Overview::live();
            let titles = vec!["shell".to_owned(); ws.tabs.len()];
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 700.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    super::build_ui(
                        ctx,
                        &mut overview,
                        &Config::default(),
                        ws,
                        &[],
                        None,
                        13.0,
                        &titles,
                        super::chrome_accent(),
                        0.0,
                        &mut false,
                        &mut super::SettingsPage::Font,
                        None,
                        &mut Vec::new(),
                        &mut Vec::new(),
                        &mut Vec::new(),
                        &[],
                        &mut false,
                        false,
                        false,
                        None,
                        &mut Vec::new(),
                        false,
                        &mut String::new(),
                        &mut String::new(),
                        &mut true,
                        &[],
                        &[],
                        &mut false,
                        None,
                        &HashSet::new(),
                        None,
                        &mut share_ui,
                    );
                },
            );
            fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
                match shape {
                    egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for s in &output.shapes {
                collect(&s.shape, &mut out);
            }
            out
        };
        frame(&ws);
        let shown = frame(&ws);
        assert!(
            shown.iter().any(|t| t == "$ systemctl restart nginx"),
            "{shown:?}"
        );
        assert!(shown.iter().any(|t| t == "Allow") && shown.iter().any(|t| t == "Deny"));
        ws.new_tab();
        frame(&ws);
        let elsewhere = frame(&ws);
        assert!(
            elsewhere
                .iter()
                .any(|t| t == "● Agent wants to type in tab 1"),
            "{elsewhere:?}"
        );
        let id = registry.pending(pane)[0].id;
        registry.decide(pane, id, true);
        assert_eq!(asker.join().unwrap(), Ok(()));
    }

    #[test]
    #[allow(deprecated)]
    fn tabbar_controls_do_not_flash_when_tabs_close_or_overview_hides() {
        let ctx = egui::Context::default();
        super::apply_chrome_style(&ctx, 13.0);
        #[cfg(debug_assertions)]
        ctx.style_mut(|style| style.debug.warn_if_rect_changes_id = true);
        let mut ws = crate::workspace::Workspace::new();
        ws.new_tab();
        ws.new_tab();
        let mut overview = crate::overview::Overview::demo();
        overview.open = false;
        let frame = |ws: &crate::workspace::Workspace,
                     overview: &mut crate::overview::Overview,
                     width: f32| {
            let mut actions = Vec::new();
            let titles = vec!["shell".to_owned(); ws.tabs.len()];
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 700.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    super::build_ui(
                        ctx,
                        overview,
                        &Config::default(),
                        ws,
                        &[],
                        None,
                        13.0,
                        &titles,
                        super::chrome_accent(),
                        0.0,
                        &mut false,
                        &mut super::SettingsPage::Font,
                        None,
                        &mut actions,
                        &mut Vec::new(),
                        &mut Vec::new(),
                        &[],
                        &mut false,
                        true,
                        false,
                        None,
                        &mut Vec::new(),
                        false,
                        &mut String::new(),
                        &mut String::new(),
                        &mut true,
                        &[],
                        &[],
                        &mut false,
                        None,
                        &HashSet::new(),
                        None,
                        &mut super::ShareUi::default(),
                    );
                },
            )
        };
        for step in 0..5 {
            for _ in 0..3 {
                let output = frame(&ws, &mut overview, 1000.0);
                assert!(!output.shapes.iter().any(|s| matches!(&s.shape,
                    egui::Shape::Rect(r) if r.stroke.color == egui::Color32::RED && r.rect.right() > 850.0)),
                    "toolbar widget IDs changed at step {step}");
            }
            match step {
                0 | 1 => ws.remove_pane(ws.active_tab().focus),
                2 => overview = crate::overview::Overview::live(),
                3 => {
                    overview = crate::overview::Overview::demo();
                    overview.open = false;
                }
                _ => {}
            }
        }
        for _ in 0..40 {
            ws.new_tab();
        }
        for width in [240.0, 320.0, 600.0, 1280.0] {
            for _ in 0..3 {
                let output = frame(&ws, &mut overview, width);
                let text_rect = |label: &str| {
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
                let menu = text_rect("\u{2630}");
                let bell = text_rect("\u{1f514}");
                let new_tab = text_rect("+");
                assert!(menu.right() < width && menu.bottom() < 50.0);
                assert!(bell.right() < menu.left());
                assert!(new_tab.right() < bell.left());
                for shape in &output.shapes {
                    if let egui::Shape::Text(t) = &shape.shape
                        && t.galley.job.text == "shell"
                    {
                        assert!(shape.clip_rect.right() < new_tab.left());
                    }
                }
            }
        }
    }

    #[test]
    #[allow(deprecated)]
    fn overview_icon_is_drawn_at_a_fixed_size_and_button_is_clickable() {
        for scale in [1.0, 2.0] {
            for open in [false, true] {
                let ctx = egui::Context::default();
                ctx.set_pixels_per_point(scale);
                let frame = |events| {
                    let mut rect = egui::Rect::NOTHING;
                    let mut clicked = false;
                    let output = ctx.run(
                        egui::RawInput {
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                let response = super::overview_button(ui, open);
                                rect = response.rect;
                                clicked = response.clicked();
                            });
                        },
                    );
                    assert_eq!(rect.size(), egui::vec2(24.0, 24.0));
                    assert!(
                        output.shapes.iter().all(|s| match &s.shape {
                            egui::Shape::Text(t) => t.galley.job.text.is_empty(),
                            _ => true,
                        }),
                        "the icon must not depend on font glyphs"
                    );
                    let lines: Vec<_> = output
                        .shapes
                        .iter()
                        .filter_map(|s| match &s.shape {
                            egui::Shape::LineSegment { points, .. } => Some(points),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(lines.len(), 4);
                    assert!(
                        lines
                            .iter()
                            .all(|points| points.iter().all(|p| rect.contains(*p)))
                    );
                    (rect.center(), clicked)
                };
                let (pos, _) = frame(vec![]);
                frame(vec![egui::Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    let (_, clicked) = frame(vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::default(),
                    }]);
                    assert_eq!(clicked, !pressed);
                }
                let output = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        super::menu_item(ui, "[]", "Sessions", None);
                    });
                });
                assert!(output.shapes.iter().all(|s| match &s.shape {
                    egui::Shape::Text(t) => t.galley.job.text != "[]",
                    _ => true,
                }));
                assert_eq!(
                    output
                        .shapes
                        .iter()
                        .filter(|s| matches!(s.shape, egui::Shape::LineSegment { .. }))
                        .count(),
                    4
                );
            }
        }
    }

    #[test]
    #[allow(deprecated)]
    fn idle_egui_frames_stop_requesting_repaints() {
        let ctx = egui::Context::default();
        let now = std::time::Instant::now();
        for _ in 0..10 {
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.label("Idle terminal");
                });
            });
            if egui_repaint_deadline(&output, now).is_none() {
                return;
            }
        }
        panic!("idle UI never stopped requesting repaints");
    }

    #[test]
    #[allow(deprecated)]
    fn egui_repaint_deadlines_handle_immediate_delayed_and_idle_frames() {
        use std::time::{Duration, Instant};

        let ctx = egui::Context::default();
        let mut output = ctx.run(egui::RawInput::default(), |_| {});
        let now = Instant::now();
        let viewport = output
            .viewport_output
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap();
        viewport.repaint_delay = Duration::ZERO;
        assert_eq!(egui_repaint_deadline(&output, now), Some(now));

        output
            .viewport_output
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .repaint_delay = Duration::from_millis(100);
        assert_eq!(
            egui_repaint_deadline(&output, now),
            Some(now + Duration::from_millis(100))
        );
        output
            .viewport_output
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .repaint_delay = Duration::MAX;
        assert_eq!(egui_repaint_deadline(&output, now), None);
        output.viewport_output.clear();
        assert_eq!(egui_repaint_deadline(&output, now), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires an isolated X11 server and GPU/software renderer"]
    fn x11_redraws_settle_with_terminal_and_settings_idle() {
        redraws_settle_with_terminal_and_settings_idle(true, false);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires an isolated Wayland compositor and GPU/software renderer"]
    fn wayland_redraws_settle_with_terminal_and_settings_idle() {
        redraws_settle_with_terminal_and_settings_idle(false, false);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires an isolated X11 server and GPU/software renderer"]
    fn overview_hides_terminal_without_input_or_repaint_leaks() {
        redraws_settle_with_terminal_and_settings_idle(true, true);
    }

    #[cfg(target_os = "linux")]
    fn redraws_settle_with_terminal_and_settings_idle(x11: bool, overview: bool) {
        use super::{App, UserEvent};
        use std::time::{Duration, Instant};
        use winit::application::ApplicationHandler;
        use winit::event::WindowEvent;
        use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
        use winit::platform::wayland::EventLoopBuilderExtWayland;
        use winit::platform::x11::EventLoopBuilderExtX11;
        use winit::window::WindowId;

        struct IdleTest {
            app: App,
            frames: usize,
            settled_frames: usize,
            phase: usize,
            check_at: Instant,
            overview: bool,
            hidden_cursor: Option<alacritty_terminal::index::Point>,
        }

        impl ApplicationHandler<UserEvent> for IdleTest {
            fn resumed(&mut self, event_loop: &ActiveEventLoop) {
                self.app.resumed(event_loop);
                assert!(self.app.state.is_some(), "renderer must initialize");
                self.check_at = Instant::now() + Duration::from_secs(3);
            }

            fn window_event(
                &mut self,
                event_loop: &ActiveEventLoop,
                id: WindowId,
                event: WindowEvent,
            ) {
                if matches!(event, WindowEvent::RedrawRequested) {
                    self.frames += 1;
                }
                self.app.window_event(event_loop, id, event);
            }

            fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
                self.app.user_event(event_loop, event);
            }

            fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
                self.app.about_to_wait(event_loop);
                if Instant::now() >= self.check_at {
                    if self.phase % 2 == 0 {
                        assert!(self.frames > 0, "test must actually render");
                        if self.phase == 4 {
                            assert!(
                                self.frames > self.settled_frames,
                                "delayed repaint never fired"
                            );
                            if self.overview {
                                assert!(self.app.overview.covers_terminal);
                                assert!(self.app.visible.is_empty());
                                self.hidden_cursor = Some(
                                    self.app
                                        .focused_arc()
                                        .unwrap()
                                        .lock()
                                        .unwrap()
                                        .grid()
                                        .cursor
                                        .point,
                                );
                                let window_id = self.app.window.as_ref().unwrap().id();
                                self.app.window_event(
                                    event_loop,
                                    window_id,
                                    WindowEvent::Ime(winit::event::Ime::Commit(
                                        "hidden-shell-input-probe".into(),
                                    )),
                                );
                            }
                        }
                        self.settled_frames = self.frames;
                    } else {
                        // The injected IME event itself requests a UI repaint. Allow it to
                        // settle before measuring the full-window overview's idle frames.
                        if !(self.overview && self.phase == 5) {
                            assert_eq!(
                                self.frames, self.settled_frames,
                                "idle frames keep redrawing"
                            );
                        }
                        assert!(self.app.egui_repaint_at.is_none());
                        assert!(self.app.animating.is_empty());
                        assert_eq!(event_loop.control_flow(), ControlFlow::Wait);
                        if self.phase == if self.overview { 7 } else { 5 } {
                            if let Some(cursor) = self.hidden_cursor {
                                assert_eq!(
                                    self.app
                                        .focused_arc()
                                        .unwrap()
                                        .lock()
                                        .unwrap()
                                        .grid()
                                        .cursor
                                        .point,
                                    cursor,
                                    "input leaked to the hidden shell"
                                );
                            }
                            event_loop.exit();
                            return;
                        }
                        if self.phase == 1 {
                            if self.overview {
                                self.app.overview = crate::overview::Overview::demo();
                            } else {
                                self.app.show_settings = true;
                            }
                            self.app.request_redraw();
                        } else if self.phase == 3 {
                            if self.overview {
                                self.app.animating.insert(self.app.focus());
                                let _ =
                                    self.app.window.as_ref().unwrap().request_inner_size(
                                        winit::dpi::LogicalSize::new(420.0, 700.0),
                                    );
                            }
                            self.app.egui_repaint_at =
                                Some(Instant::now() + Duration::from_millis(100));
                        }
                    }
                    self.phase += 1;
                    self.check_at = Instant::now() + Duration::from_secs(1);
                    self.app.about_to_wait(event_loop);
                }
                let next = match event_loop.control_flow() {
                    ControlFlow::WaitUntil(at) => at.min(self.check_at),
                    _ => self.check_at,
                };
                event_loop.set_control_flow(ControlFlow::WaitUntil(next));
            }

            fn exiting(&mut self, event_loop: &ActiveEventLoop) {
                self.app.exiting(event_loop);
            }
        }

        let mut builder = EventLoop::<UserEvent>::with_user_event();
        EventLoopBuilderExtX11::with_any_thread(&mut builder, true);
        if x11 {
            builder.with_x11();
        } else {
            builder.with_wayland();
        }
        let event_loop = builder.build().unwrap();
        let id = super::new_instance_id();
        let dir = std::env::temp_dir().join(format!("potty-idle-test-{id}"));
        std::fs::create_dir(&dir).unwrap();
        let mut app = App::new(
            event_loop.create_proxy(),
            id,
            dir.join("notify.sock"),
            Vec::new(),
        );
        app.config_path = dir.join("potty.toml");
        let cfg = Config {
            shell: Some("/bin/sh".into()),
            ..Config::default()
        };
        cfg.save(&app.config_path);
        let mut test = IdleTest {
            app,
            frames: 0,
            settled_frames: 0,
            phase: 0,
            check_at: Instant::now(),
            overview,
            hidden_cursor: None,
        };
        event_loop.run_app(&mut test).unwrap();
        assert_eq!(
            test.phase,
            if overview { 7 } else { 5 },
            "test must finish all idle and delayed repaint checks"
        );
        drop(test);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Recovering from a mid-frame device loss depends on unwinding: egui-wgpu panics rather
    /// than erroring on a dead device, and `App::redraw` catches that to rebuild the GPU stack.
    /// `panic = "abort"` anywhere in the profile would silently turn every driver hiccup back
    /// into a lost session, so assert the strategy rather than trusting the default.
    #[test]
    fn panics_unwind_so_the_renderer_can_recover() {
        let caught = std::panic::catch_unwind(|| {
            std::panic::set_hook(Box::new(|_| {})); // keep the expected panic off the test output
            panic!("boom");
        });
        let _ = std::panic::take_hook();
        assert!(
            caught.is_err(),
            "catch_unwind must catch — is panic=abort set?"
        );
    }

    #[test]
    fn backend_preference_always_falls_back_to_every_backend() {
        let mut cfg = Config::default();
        for (name, want_first) in [
            ("dx12", Some(wgpu::Backends::DX12)),
            ("vulkan", Some(wgpu::Backends::VULKAN)),
            ("gl", Some(wgpu::Backends::GL)),
            ("auto", None),
            ("nonsense", None),
        ] {
            cfg.gpu_backend = name.into();
            let chain = backend_chain(&cfg);
            // Whatever the preference, trying everything is always the last resort — a backend
            // that can't produce a device must never stop potty from starting.
            assert_eq!(chain.last(), Some(&wgpu::Backends::all()), "{name}");
            match want_first {
                Some(b) => assert_eq!(chain.first(), Some(&b), "{name}"),
                None => assert_eq!(chain.len(), 1, "{name} should not add a preference"),
            }
        }
    }

    #[test]
    fn modifier_parameter() {
        assert_eq!(xterm_modifier(false, false, false), 1); // none
        assert_eq!(xterm_modifier(true, false, false), 2); // shift
        assert_eq!(xterm_modifier(false, true, false), 3); // alt
        assert_eq!(xterm_modifier(false, false, true), 5); // ctrl
        assert_eq!(xterm_modifier(true, false, true), 6); // ctrl+shift
        assert_eq!(xterm_modifier(true, true, true), 8); // all
    }

    #[test]
    fn macos_pane_context_clicks_include_secondary_and_control_click() {
        assert_eq!(
            macos_pane_context_click(MouseButton::Right, false),
            cfg!(target_os = "macos")
        );
        assert!(!macos_pane_context_click(MouseButton::Left, false));
        assert_eq!(
            macos_control_click(MouseButton::Left, true),
            cfg!(target_os = "macos")
        );
        assert_eq!(
            macos_pane_context_click(MouseButton::Left, true),
            cfg!(target_os = "macos")
        );
    }

    #[test]
    fn terminal_mouse_claims_plain_unshifted_right_click() {
        assert!(terminal_mouse_claims_context_click(
            MouseButton::Right,
            true,
            false
        ));
        assert!(!terminal_mouse_claims_context_click(
            MouseButton::Right,
            true,
            true
        ));
        assert!(!terminal_mouse_claims_context_click(
            MouseButton::Right,
            false,
            false
        ));
        assert!(!terminal_mouse_claims_context_click(
            MouseButton::Left,
            true,
            false
        ));
    }

    #[test]
    fn unmodified_cursor_keys_honour_app_mode() {
        assert_eq!(cursor_key(b'A', 1, false), b"\x1b[A"); // normal
        assert_eq!(cursor_key(b'A', 1, true), b"\x1bOA"); // application-cursor mode
        assert_eq!(cursor_key(b'D', 1, false), b"\x1b[D");
    }

    #[test]
    fn modified_cursor_keys_use_csi_regardless_of_app_mode() {
        assert_eq!(cursor_key(b'D', 5, false), b"\x1b[1;5D"); // Ctrl-Left = word left
        assert_eq!(cursor_key(b'C', 5, true), b"\x1b[1;5C"); // app mode ignored when modified
        assert_eq!(cursor_key(b'A', 2, false), b"\x1b[1;2A"); // Shift-Up
        assert_eq!(cursor_key(b'F', 3, false), b"\x1b[1;3F"); // Alt-End
    }

    #[test]
    fn function_keys_carry_their_modifier() {
        // Bare F1 keeps the SS3 form every terminfo expects.
        assert_eq!(fn_key(b'P', 1), b"\x1bOP");
        // Alt-F1 (Far Manager's left drive menu) must not be byte-identical to F1.
        assert_eq!(fn_key(b'P', 3), b"\x1b[1;3P");
        assert_ne!(fn_key(b'P', 3), fn_key(b'P', 1));
        assert_eq!(fn_key(b'Q', 3), b"\x1b[1;3Q"); // Alt-F2, the right drive menu
        assert_eq!(fn_key(b'S', 5), b"\x1b[1;5S"); // Ctrl-F4
        assert_eq!(csi_tilde(15, 1), b"\x1b[15~"); // F5
        assert_eq!(csi_tilde(15, 3), b"\x1b[15;3~"); // Alt-F5
        assert_eq!(csi_tilde(24, 2), b"\x1b[24;2~"); // Shift-F12
    }

    #[test]
    fn alt_becomes_a_meta_prefix_only_where_the_key_has_nowhere_else_to_put_it() {
        // Plain bytes take the ESC prefix.
        assert_eq!(meta_prefixed(b"x".to_vec(), true), b"\x1bx");
        assert_eq!(meta_prefixed(b"\r".to_vec(), true), b"\x1b\r");
        assert_eq!(meta_prefixed(vec![0x7f], true), b"\x1b\x7f");
        // Escape is one byte, so Alt-Escape doubles it the way xterm does.
        assert_eq!(meta_prefixed(vec![0x1b], true), b"\x1b\x1b");
        // Sequences already carrying the modifier in a parameter are left alone.
        assert_eq!(
            meta_prefixed(cursor_key(b'D', 3, false), true),
            b"\x1b[1;3D"
        );
        assert_eq!(meta_prefixed(fn_key(b'P', 3), true), b"\x1b[1;3P");
        // Without Alt, nothing changes; an empty encoding stays empty.
        assert_eq!(meta_prefixed(b"x".to_vec(), false), b"x");
        assert!(meta_prefixed(Vec::new(), true).is_empty());
    }

    #[test]
    fn altgr_is_not_alt_on_windows() {
        assert!(alt_modifier(false, true)); // plain Alt
        assert!(!alt_modifier(false, false));
        // Ctrl+Alt is how Windows reports AltGr, so the character wins over the chord there.
        assert_eq!(alt_modifier(true, true), !cfg!(target_os = "windows"));
        // Option composes on macOS, so it never turns into a meta prefix.
        assert_eq!(alt_is_meta(true), !cfg!(target_os = "macos"));
        assert!(!alt_is_meta(false));
    }

    #[test]
    fn editing_keys_tilde_form() {
        assert_eq!(csi_tilde(3, 1), b"\x1b[3~"); // Delete
        assert_eq!(csi_tilde(3, 5), b"\x1b[3;5~"); // Ctrl-Delete
        assert_eq!(csi_tilde(5, 6), b"\x1b[5;6~"); // Ctrl-Shift-PageUp
    }

    #[test]
    fn ime_commit_goes_to_terminal_only_when_egui_does_not_own_text() {
        assert!(terminal_should_receive_ime_commit(true, false, false));
        assert!(!terminal_should_receive_ime_commit(true, true, false));
        assert!(!terminal_should_receive_ime_commit(true, false, true));
        assert!(!terminal_should_receive_ime_commit(false, false, false));
    }

    #[test]
    fn bare_ime_commit_is_plain_text_only_for_an_active_editor() {
        assert_eq!(
            ime_commit_needs_text_fallback(true, false),
            cfg!(target_os = "linux")
        );
        assert!(!ime_commit_needs_text_fallback(true, true));
        assert!(!ime_commit_needs_text_fallback(false, false));
    }

    #[test]
    fn reconciliation_keeps_panes_until_restore_reaches_ready() {
        let workspace_live = vec![0];
        let restoring = HashSet::from([2]);

        assert_eq!(
            stale_terminal_ids([0, 2, 3], &workspace_live, &restoring),
            vec![3]
        );
    }
}
