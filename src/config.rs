//! User configuration: font family/size + color scheme, persisted as TOML and hot-reloaded.
//!
//! Font family/size are also editable visually (the "Aa" menu writes them back here, so a
//! visual change survives restart). Colors can be picked from the presets in Settings (also
//! written back here) or fine-tuned by hand in the file. Lives at
//! $XDG_CONFIG_HOME/potty/potty.toml (or ~/.config/potty/potty.toml).

use std::collections::BTreeMap;
use std::path::PathBuf;

use alacritty_terminal::vte::ansi::{CursorShape, Rgb};
use serde::{Deserialize, Serialize};

use crate::gridr::{BASE16, Palette, default_ansi};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Saved/Recent overview views and local context persistence; live overview stays available.
    pub saved_contexts: bool,
    /// Work items: the Items overview view and its local store; sessions stay listed without it.
    pub work_items: bool,
    /// Telling an idle agent that the pipeline it waits for has finished, by typing into its
    /// pane: "ask" (default: offer a button), "auto" (type it unasked), or "off".
    pub nudges: String,
    /// None → generic monospace; otherwise a specific family name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Shell to spawn; None → platform default ($SHELL on unix, %COMSPEC% on Windows).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    pub font_size: f32,
    /// Point size for the chrome (tab bar + menus). The terminal grid uses `font_size`.
    pub ui_font_size: f32,
    /// OSC 52 clipboard policy: "copy" (default, safe), "copy-paste", "paste", or "disabled".
    /// "paste"/"copy-paste" let programs READ your clipboard via escape sequence — including
    /// remote hosts over SSH. Enable read deliberately.
    pub osc52: String,
    /// Inner padding (logical px) between a pane's border and its terminal cells. Only applies
    /// when a tab has more than one pane (a lone pane draws no border and fills its area).
    pub pane_padding: f32,
    /// Default cursor shape: "block", "underline" (or "underscore"), or "beam" (or "bar").
    /// Programs may override this at runtime via DECSCUSR (`CSI Ps SP q`).
    pub cursor_shape: String,
    /// Default cursor blinking. Programs may override via DECSCUSR. The blink only consumes CPU
    /// while the *focused* pane's cursor is actually blinking and idle.
    pub cursor_blink: bool,
    /// Thickness of the underline/beam cursor as a fraction of the cell (height for underline,
    /// width for beam). Bump it for a fatter underscore. Ignored for the block cursor.
    pub cursor_thickness: f32,
    /// Fade glyphs in/out as they appear/disappear (a quick, slightly overshooting pop on the
    /// way in). Bulk changes — scrolling, full redraws, resizes — are never animated.
    pub text_fade: bool,
    /// Departing glyphs decay like CRT phosphor: cooling toward an amber afterglow with a
    /// longer tail, instead of the plain quick fade. Only meaningful while `text_fade` is on.
    pub phosphor: bool,
    /// The cursor leaves a brief comet trail when it jumps to a new position. Off by default —
    /// a matter of taste.
    pub cursor_smear: bool,
    /// How strongly unfocused panes fade (0.0 disables). A per-pixel filter on the pane, not a
    /// text-color tweak: colors desaturate (2× this) and contrast compresses toward the
    /// background (1× this) — 0.15 reads as a gentle recede. Transitions are eased, ~300 ms.
    pub focus_dim: f32,
    /// Scrolling glides instead of jumping line-by-line — both scrollback (wheel) and output
    /// scrolling at the live bottom. Bursts bigger than a few lines snap instantly.
    pub smooth_scroll: bool,
    /// CRT scanlines: a soft raster pattern fixed to the screen, this dark at its deepest
    /// (0.0 disables). 0.15–0.3 reads as a subtle tube; applied per pane at composite time.
    pub crt_scanlines: f32,
    /// CRT phosphor glow (halation): bright pixels bleed a soft halo into their neighborhood
    /// (0.0 disables; 0.4–0.8 is a gentle glow). Not to be confused with `phosphor`, the
    /// afterglow of departing glyphs — this one glows while the text is *on*.
    pub crt_glow: f32,
    /// Visual bell: BEL flashes the pane toward the theme accent (`colors.border`) at this
    /// peak strength, decaying in ~350 ms (0.0 disables). The whole pane shifts, so a little
    /// goes a long way — 0.03 reads as a polite blink.
    pub visual_bell: f32,
    /// Flash the just-copied region briefly when a selection is copied to the clipboard.
    pub copy_flash: bool,
    /// Exit-status aura: when a shell-integrated command finishes (OSC 133 marks — fish emits
    /// them natively, zsh/bash need the snippet from the README), the pane's edges briefly
    /// glow ANSI red on failure or a much quieter green on success, at this peak strength
    /// (0.0 disables). Failure glows at full strength, success at a quarter of it.
    pub exit_aura: f32,
    /// Which wgpu backend to render with: "auto", "dx12", "vulkan", or "gl".
    ///
    /// Defaults to "dx12" on Windows and "auto" everywhere else. The default is not a
    /// performance choice: on Snapdragon X (Adreno X1) the Qualcomm *Vulkan* user-mode driver
    /// faults inside itself after a Modern Standby resume, taking potty's process with it —
    /// an access violation in foreign code, so nothing on the Rust side can catch or log it.
    /// D3D12 is the far better-exercised path on Windows for every vendor. If the chosen
    /// backend can't produce a device, potty falls back to trying all of them, so a wrong
    /// value here can't stop it starting. `WGPU_BACKEND` overrides this.
    pub gpu_backend: String,
    /// Command run on a remote host by "Connect to host…" to start the multiplexer backend. Must
    /// be on the remote's PATH, or an absolute path (until bootstrapping installs it for you).
    pub remote_command: String,
    /// Saved SSH connection profiles and recents. The canonical target fields identify the
    /// connection; `name` is only a display label.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<ConnectionProfile>,
    /// Keyboard shortcut overrides, keyed by action id. Missing or invalid entries use defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hotkeys: BTreeMap<String, String>,
    pub colors: Colors,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionProfile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub user: String,
    pub host: String,
    pub port: u16,
    pub use_potty_session: bool,
    /// Environment variables to inject into remote sessions for this target.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Colors {
    pub foreground: String,
    pub background: String,
    pub cursor: String,
    /// Mouse-selection highlight background.
    pub selection: String,
    /// Active (focused) pane border, when a tab has more than one pane.
    pub border: String,
    /// The 16 base ANSI colors as `#rrggbb`. Missing/short entries fall back to defaults.
    pub ansi: Vec<String>,
}

/// A named, hardcoded color scheme selectable in Settings. Applying one overwrites the whole
/// `[colors]` table; hand-tuning individual entries in the file still works afterwards (the
/// preset list then just shows nothing selected). Potty's own scheme (`Colors::default()`) is
/// offered by the UI separately.
pub struct ColorPreset {
    pub name: &'static str,
    foreground: &'static str,
    background: &'static str,
    cursor: &'static str,
    selection: &'static str,
    border: &'static str,
    ansi: [&'static str; 16],
}

impl ColorPreset {
    pub fn colors(&self) -> Colors {
        Colors {
            foreground: self.foreground.into(),
            background: self.background.into(),
            cursor: self.cursor.into(),
            selection: self.selection.into(),
            border: self.border.into(),
            ansi: self.ansi.iter().map(|s| (*s).to_string()).collect(),
        }
    }
}

/// Dark variants of common schemes. ANSI order: the 8 normal then the 8 bright colors,
/// black red green yellow blue magenta cyan white. Cursor follows the foreground; the border
/// (focused-pane accent) uses each scheme's signature accent color.
pub const COLOR_PRESETS: &[ColorPreset] = &[
    ColorPreset {
        name: "Adwaita Dark",
        foreground: "#d0cfcc",
        background: "#171421",
        cursor: "#d0cfcc",
        selection: "#26436e",
        border: "#51a1ff",
        ansi: [
            "#241f31", "#c01c28", "#2ec27e", "#f5c211", "#1e78e4", "#9841bb", "#0ab9dc", "#c0bfbc",
            "#5e5c64", "#ed333b", "#57e389", "#f8e45c", "#51a1ff", "#c061cb", "#4fd2fd", "#f6f5f4",
        ],
    },
    ColorPreset {
        name: "Monokai",
        foreground: "#f8f8f2",
        background: "#272822",
        cursor: "#f8f8f2",
        selection: "#49483e",
        border: "#f92672",
        ansi: [
            "#272822", "#f92672", "#a6e22e", "#e6db74", "#66d9ef", "#ae81ff", "#a1efe4", "#f8f8f2",
            "#75715e", "#f92672", "#a6e22e", "#e6db74", "#66d9ef", "#ae81ff", "#a1efe4", "#f9f8f5",
        ],
    },
    ColorPreset {
        name: "Gruvbox Dark",
        foreground: "#ebdbb2",
        background: "#282828",
        cursor: "#ebdbb2",
        selection: "#504945",
        border: "#fe8019",
        ansi: [
            "#282828", "#cc241d", "#98971a", "#d79921", "#458588", "#b16286", "#689d6a", "#a89984",
            "#928374", "#fb4934", "#b8bb26", "#fabd2f", "#83a598", "#d3869b", "#8ec07c", "#ebdbb2",
        ],
    },
    ColorPreset {
        name: "Solarized Dark",
        foreground: "#839496",
        background: "#002b36",
        cursor: "#839496",
        selection: "#073642",
        border: "#268bd2",
        ansi: [
            "#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198", "#eee8d5",
            "#002b36", "#cb4b16", "#586e75", "#657b83", "#839496", "#6c71c4", "#93a1a1", "#fdf6e3",
        ],
    },
    ColorPreset {
        name: "One Dark",
        foreground: "#abb2bf",
        background: "#282c34",
        cursor: "#abb2bf",
        selection: "#3e4451",
        border: "#61afef",
        ansi: [
            "#282c34", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#abb2bf",
            "#5c6370", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#ffffff",
        ],
    },
];

impl Default for Config {
    fn default() -> Self {
        Self {
            saved_contexts: true,
            work_items: true,
            nudges: "ask".into(),
            font_family: None,
            shell: None,
            font_size: 15.0,
            ui_font_size: 13.0,
            osc52: "copy".into(),
            pane_padding: 5.0,
            cursor_shape: "block".into(),
            cursor_blink: false,
            cursor_thickness: 0.15,
            text_fade: true,
            phosphor: true,
            cursor_smear: false,
            focus_dim: 0.15,
            smooth_scroll: true,
            crt_scanlines: 0.0,
            crt_glow: 0.0,
            visual_bell: 0.03,
            copy_flash: true,
            exit_aura: 0.15,
            gpu_backend: if cfg!(windows) {
                "dx12".into()
            } else {
                "auto".into()
            },
            remote_command: "potty-session".into(),
            profiles: Vec::new(),
            hotkeys: BTreeMap::new(),
            colors: Colors::default(),
        }
    }
}

impl Default for ConnectionProfile {
    fn default() -> Self {
        Self {
            name: None,
            user: String::new(),
            host: String::new(),
            port: 22,
            use_potty_session: false,
            env: BTreeMap::new(),
            last_connected: None,
        }
    }
}

impl Default for Colors {
    fn default() -> Self {
        Self {
            foreground: "#cccccc".into(),
            background: "#0d0d10".into(),
            cursor: "#cccccc".into(),
            selection: "#334a6b".into(),
            border: "#78a0ff".into(),
            ansi: BASE16
                .iter()
                .map(|(r, g, b)| format!("#{r:02x}{g:02x}{b:02x}"))
                .collect(),
        }
    }
}

impl Config {
    /// Fall back to defaults, but don't enable history on unreadable or invalid configuration.
    pub fn load(path: &PathBuf) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|_| Self {
                saved_contexts: false,
                work_items: false,
                ..Self::default()
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(_) => Self {
                saved_contexts: false,
                work_items: false,
                ..Self::default()
            },
        }
    }

    /// Whether nudges are on, and if so whether they are sent unasked. Anything but the two
    /// known words turns them off.
    pub fn nudge_mode(&self) -> Option<bool> {
        match self.nudges.as_str() {
            "ask" => Some(false),
            "auto" => Some(true),
            _ => None,
        }
    }

    /// Write to disk (creating the parent dir). Best-effort.
    pub fn save(&self, path: &PathBuf) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = toml::to_string_pretty(self) {
            let _ = std::fs::write(path, s);
        }
    }

    /// Resolve the color scheme into the renderer's palette.
    pub fn palette(&self) -> Palette {
        let mut ansi = default_ansi();
        for (slot, hex) in ansi.iter_mut().zip(self.colors.ansi.iter()) {
            if let Some(c) = parse_hex(hex) {
                *slot = c;
            }
        }
        Palette {
            fg: parse_hex(&self.colors.foreground).unwrap_or(Rgb {
                r: 0xcc,
                g: 0xcc,
                b: 0xcc,
            }),
            bg: parse_hex(&self.colors.background).unwrap_or(Rgb {
                r: 0x0d,
                g: 0x0d,
                b: 0x10,
            }),
            cursor: parse_hex(&self.colors.cursor).unwrap_or(Rgb {
                r: 0xcc,
                g: 0xcc,
                b: 0xcc,
            }),
            selection: parse_hex(&self.colors.selection).unwrap_or(Rgb {
                r: 0x33,
                g: 0x4a,
                b: 0x6b,
            }),
            accent: parse_hex(&self.colors.border).unwrap_or(Rgb {
                r: 0x78,
                g: 0xa0,
                b: 0xff,
            }),
            ansi,
        }
    }

    /// The configured default cursor shape (the starting style before any program issues
    /// DECSCUSR). Unknown values fall back to a block.
    pub fn cursor_shape(&self) -> CursorShape {
        match self.cursor_shape.trim().to_ascii_lowercase().as_str() {
            "underline" | "underscore" => CursorShape::Underline,
            "beam" | "bar" => CursorShape::Beam,
            _ => CursorShape::Block,
        }
    }

    /// Active pane border colour for the chrome.
    pub fn border(&self) -> Rgb {
        parse_hex(&self.colors.border).unwrap_or(Rgb {
            r: 0x78,
            g: 0xa0,
            b: 0xff,
        })
    }
}

/// Config file location: `%APPDATA%\potty\potty.toml` on Windows, else
/// `$XDG_CONFIG_HOME/potty/potty.toml` falling back to `~/.config/...`.
pub fn config_path() -> PathBuf {
    potty::settings::config_path()
}

pub(crate) fn parse_hex(s: &str) -> Option<Rgb> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    Some(Rgb {
        r: u8::from_str_radix(&s[0..2], 16).ok()?,
        g: u8::from_str_radix(&s[2..4], 16).ok()?,
        b: u8::from_str_radix(&s[4..6], 16).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn saved_contexts_are_default_on_and_round_trip_when_disabled() {
        assert!(Config::default().saved_contexts);
        assert!(
            toml::from_str::<Config>("font_size = 14")
                .unwrap()
                .saved_contexts
        );
        let cfg: Config = toml::from_str("saved_contexts = false").unwrap();
        assert!(!cfg.saved_contexts);
        assert!(
            !toml::from_str::<Config>(&toml::to_string(&cfg).unwrap())
                .unwrap()
                .saved_contexts
        );
    }

    #[test]
    fn work_items_are_default_on_and_round_trip_when_disabled() {
        assert!(Config::default().work_items);
        assert!(
            toml::from_str::<Config>("font_size = 14")
                .unwrap()
                .work_items
        );
        let cfg: Config = toml::from_str("work_items = false").unwrap();
        assert!(!cfg.work_items && cfg.saved_contexts);
        assert!(
            !toml::from_str::<Config>(&toml::to_string(&cfg).unwrap())
                .unwrap()
                .work_items
        );
    }

    #[test]
    fn nudges_ask_by_default_and_never_act_on_an_unknown_setting() {
        assert_eq!(Config::default().nudge_mode(), Some(false));
        let mode = |text: &str| toml::from_str::<Config>(text).unwrap().nudge_mode();
        assert_eq!(mode("font_size = 14"), Some(false));
        assert_eq!(mode("nudges = \"auto\""), Some(true));
        assert_eq!(mode("nudges = \"off\""), None);
        assert_eq!(
            mode("nudges = \"Auto\""),
            None,
            "a typo must not type into panes"
        );
    }

    #[test]
    fn invalid_config_does_not_silently_enable_persistence() {
        let path = std::env::temp_dir().join(format!(
            "potty-config-{}-{}.toml",
            std::process::id(),
            potty::agent::now()
        ));
        assert!(Config::load(&path).saved_contexts);
        for text in [
            "saved_contexts = false",
            "saved_contexts = 'false'",
            "[broken",
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(!Config::load(&path).saved_contexts);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn connection_profile_env_deserializes_from_toml() {
        let cfg: Config = toml::from_str(
            r#"
[[profiles]]
name = "work"
user = "alice"
host = "example.test"
port = 2222
use_potty_session = true
env = { POTTY_CONTEXT = "codex", EMPTY_OK = "" }
"#,
        )
        .expect("config parses");

        let profile = &cfg.profiles[0];
        assert_eq!(profile.env["POTTY_CONTEXT"], "codex");
        assert_eq!(profile.env["EMPTY_OK"], "");
    }
}
