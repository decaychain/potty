<div align="center">
  <img src="assets/icon.png" alt="potty" width="128">
  <h1>potty</h1>
  <p><em>A GPU-accelerated terminal emulator in Rust, with a deliberately visual, pointer-driven take on tabs and panes.</em></p>

  <p>
    <a href="https://copr.fedorainfracloud.org/coprs/decaychain/potty/"><img src="https://copr.fedorainfracloud.org/coprs/decaychain/potty/package/potty/status_image/last_build.png" alt="COPR build status"></a>
    <a href="https://github.com/decaychain/potty/releases/latest"><img src="https://img.shields.io/github/v/release/decaychain/potty" alt="Latest release"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
  </p>
</div>

A research spike — built for fun and to learn the stack — that grew into something genuinely
usable. Wayland-native (developed on KWin) and ported to Windows. Where most Rust terminals are
keyboard-purist, potty leans on the **mouse**: click to focus, drag dividers to resize, right-click
for the menu.

> Status: a **personal tool**, scoped to the author's own machines (Linux + Windows). Not a
> general-purpose product — but it runs real shells, multiplexes, and behaves well.

## Install

**Fedora** (via [COPR](https://copr.fedorainfracloud.org/coprs/decaychain/potty/) — updates come
with `dnf upgrade`):

```sh
sudo dnf copr enable decaychain/potty
sudo dnf install potty
```

**Ubuntu 24.04 LTS** (x86_64) — enable the GitHub Pages APT repository:

```sh
curl -fsSL https://decaychain.github.io/potty/pubkey.gpg \
  | sudo gpg --dearmor -o /usr/share/keyrings/potty.gpg
echo "deb [signed-by=/usr/share/keyrings/potty.gpg] https://decaychain.github.io/potty stable main" \
  | sudo tee /etc/apt/sources.list.d/potty.list
sudo apt update
sudo apt install potty
```

The `.deb` files are also attached to the
[latest release](https://github.com/decaychain/potty/releases/latest) for manual installs.

**Windows** — grab the installer for your architecture from the
[latest release](https://github.com/decaychain/potty/releases/latest):
`potty-<version>-x64-setup.exe` or `potty-<version>-arm64-setup.exe` (a per-user install, no admin
needed).

Or [build from source](#build--run).

## Features

- **GPU per-cell renderer** — custom glyph atlas (cosmic-text + swash) and two instanced `wgpu`
  pipelines (cell backgrounds + foreground glyphs). Per-cell colour, bold (with the ANSI brighten
  convention), reverse video, a block cursor, and **damage tracking** (only changed panes are
  rebuilt; a busy background tab produces zero redraws).
- **Real multiplexing** — one PTY + `alacritty_terminal` grid **per pane**. A binary split tree
  drives tabs and panes; **drag the dividers to resize**. Background tabs keep running.
- **Directory inheritance** — new tabs and splits start in the focused pane's current directory;
  persistent SSH panes do the same on the remote host via `potty-session`.
- **Visual chrome** (`egui`) — a tab bar that hides itself when there's only one tab, a `☰` /
  right-click pane menu (split, close, new tab), and a floating **Font settings** window. The
  chrome is mouse-only by design.
- **Selection & clipboard** — mouse selection (drag, double-click word, triple-click line),
  `Ctrl-C`/`Ctrl-V` with terminal-correct semantics, `Ctrl-Shift-C/V`, `Ctrl/Shift-Insert`,
  primary-selection middle-click paste (Linux), and **OSC 52** (opt-in for reads). Scrollback with
  wheel + `Shift-PageUp/Down/Home/End`.
- **Mouse reporting** — SGR-1006 / X10 forwarded to apps (vim, htop, Zellij…), with `Shift` to
  bypass into local selection.
- **Per-pane titles** — from OSC 0/2; shown in the tab label and propagated to the window title.
- **Configuration** — `potty.toml` (TOML), **hot-reloaded** on save: font family/size, a separate
  chrome font size, a full colour scheme, the shell, the OSC 52 policy, and per-profile remote
  environment variables.
- **Keyboard** — layout-resolved text (German/US, no IME needed) with an IME-commit safety net,
  DECCKM-aware cursor / navigation / function keys (so `mc` and ncurses apps work), and AltGr
  handling on Windows.
- **Attention feed** *(Linux, macOS; Windows new and untested)* — a floating list of agentic-CLI sessions (Claude Code, Codex)
  waiting on you, gathered out-of-band over a socket rather than scraped from the screen, so a
  session in a **background pane** still surfaces. Click an entry to jump to its pane. See
  [Attention feed](#attention-feed) and [the design doc](docs/attention-feed.md).
- **Session overview and work items** *(experimental)* — a side panel listing agent sessions
  with a briefing each agent maintains, sub-agents nested under the session that started them,
  and sessions grouped into work items by repository and branch. See
  [session overview](docs/session-overview.md) and [work items](docs/work-items.md).
- **Pane sharing** *(experimental)* — lend a live pane (say, an SSH session behind jump hosts
  and a second factor) to an agent in another pane: right-click → *Share with agent*, paste the
  copied ID into Claude Code or Codex. The agent reads, types, and waits for output through an
  MCP server (`potty-notify --install-share claude|codex`); the pane's badge shows the mode and
  ends the share. See [the design doc](docs/pane-sharing.md).

Remote profile environment variables live in `potty.toml` on the matching connection profile:

```toml
[[profiles]]
name = "work"
user = "alice"
host = "build.example.com"
port = 22
use_potty_session = true
env = { CODEX_HOME = "/srv/codex", FEATURE_FLAG = "remote" }
```

For `potty-session` connections, potty prefixes the remote command so these values are inherited
by panes. Plain-shell connections use SSH env requests, which OpenSSH only honors for names allowed
by the server's `AcceptEnv`.

## Shell integration (exit-status aura)

When your shell marks its prompts with OSC 133 semantic marks, potty pulses a pane's edges after
each command: ANSI red for a failure, a calmer green for success (`exit_aura` in the config; 0
disables). **fish** (≥ 3.6) and **nushell** (`shell_integration`) emit the marks natively; for
zsh and bash add a snippet:

```zsh
# zsh — ~/.zshrc
# `%?` (prompt expansion) is the status of *your* last command — unlike `$?`, which other
# precmd hooks (prompt themes, git status) may already have clobbered by the time ours runs.
autoload -Uz add-zsh-hook
_potty_precmd()  { print -Pn '\e]133;D;%?\a\e]133;A\a' }
_potty_preexec() { printf '\e]133;C\a' }
add-zsh-hook precmd _potty_precmd
add-zsh-hook preexec _potty_preexec
```

```bash
# bash — ~/.bashrc
PROMPT_COMMAND='printf "\e]133;D;%s\a\e]133;A\a" "$?"'"${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
PS0='\[\e]133;C\a\]'
```

The marks are the same ones kitty/ghostty/VS Code use, so an already-integrated shell needs no
extra setup. potty only reacts to commands that actually ran (a bare Enter or the shell starting
up doesn't pulse).

The same marks let an agent in a [shared pane](docs/pane-sharing.md) run commands without an
appended end marker. That also works on a remote host, when the remote shell has the snippet.

## Attention feed

When you run several agentic CLIs at once they spend a lot of time *blocked on you* — a permission
prompt, a plan to approve. potty collects those into one floating list (top-right) so you never
babysit a pane to check "is it waiting yet?". The signal comes from the tool's own notification
hook via a tiny helper (`potty-notify`) over a Unix socket — **not** by watching the terminal
output — so a session in an unfocused pane still shows up. Open Potty windows in the same user
session mirror the feed; click an entry to jump straight to the owning pane/window.

Wire it up once (the `potty` package installs `potty-notify` on `PATH`) — let the helper edit the
configs for you (idempotent, won't clobber existing settings):

```sh
potty-notify --install-hook claude   # ~/.claude/settings.json
potty-notify --install-hook codex    # ~/.codex/config.toml
```

Codex command hooks may need a one-time trust review with `/hooks` before they run.

<details><summary>…or wire them by hand</summary>

**Claude Code** — `~/.claude/settings.json`:

```json
{
  "hooks": {
    "Notification":     [{ "hooks": [{ "type": "command", "command": "potty-notify --tool claude" }] }],
    "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "potty-notify --tool claude --clear" }] }]
  }
}
```

**Codex** — `~/.codex/config.toml`:

```toml
notify = ["potty-notify", "--tool", "codex"]

[[hooks.PermissionRequest]]
matcher = "*"

[[hooks.PermissionRequest.hooks]]
type = "command"
command = "potty-notify --tool codex"
timeout = 10

[[hooks.UserPromptSubmit]]

[[hooks.UserPromptSubmit.hooks]]
type = "command"
command = "potty-notify --tool codex --clear"
timeout = 10
```
</details>

**Over SSH** with potty's built-in `potty-session`: no extra socket forwarding is needed.
`potty-session` injects a remote-local `$POTTY_NOTIFY` socket into each remote pane and relays notes
back over the existing potty protocol, including notes raised while detached. For plain/manual
`ssh` sessions outside `potty-session`, `potty-notify --print-ssh-config <host>` and
`potty-notify --print-ssh-wrapper` still provide the older SSH `RemoteForward` setup. potty can't
switch the *remote* Zellij tab for you, but the entry shows which one to go to. Details in the
[design doc](docs/attention-feed.md#phasing).

A session outside potty (or on a host without the socket) just no-ops — the hook is harmless.

## Platforms

| | |
|---|---|
| **Linux** | Wayland-native, developed on **KWin**, with X11 support. Clipboard via `smithay-clipboard` on Wayland (the app's own seat — no XWayland) or `arboard` on X11; both support middle-click paste. Config at `~/.config/potty/potty.toml`. |
| **Windows** | MSVC build. PTY via **ConPTY**, clipboard via the Win32 API (`arboard`), default shell `cmd.exe` (override with `shell` in the config). Renders on **D3D12** by default (`gpu_backend`); on Snapdragon X the Adreno *Vulkan* driver faults in itself after a standby resume and takes the process with it. Config at `%APPDATA%\potty\potty.toml`, diagnostics log alongside it at `potty.log`. |

> **Windows 10 limitation:** mouse reporting into console apps over SSH (e.g. Midnight Commander)
> does **not** work. The inbox ConPTY on Windows 10 doesn't pass mouse sequences through to/from
> console clients — the same potty code works fine on Linux, and this is expected to work on
> Windows 11's newer ConPTY. Everything else (keyboard, clipboard, AltGr, tabs/panes/resize) works.

## Build & run

Requires a recent Rust toolchain.

```sh
cargo run --release
```

On **Windows** you'll also need the **MSVC build tools** (Visual Studio Build Tools →
"Desktop development with C++") for the linker and Windows SDK.

A config file is written on first run; edit it and changes apply live.

## Stack

`winit` · `wgpu` · `cosmic-text` + `swash` · `alacritty_terminal` + `vte` · `portable-pty` ·
`egui` · `smithay-clipboard` / `arboard`

## Scope & non-goals

The narrow scope is deliberate — it's what keeps the project tractable: no IME, no broad
multi-compositor support, no exotica (sixel / kitty graphics / ligatures / hyperlinks) until
they're actually missed.

## License

[MIT](LICENSE) — do what you like with it. The bundled Ubuntu Medium font is under the
[Ubuntu Font Licence](assets/fonts/UFL.txt).
