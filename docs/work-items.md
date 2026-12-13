# Work items

> Status: **experimental**. This describes what is implemented. Merge request, pipeline and
> ticket state, agent-declared waits and to-dos, and nudges are planned and not part of it.

A work item is the unit of work one layer above agent sessions: the thing a ticket, a branch,
a merge request and several Claude Code or Codex sessions are all about. The session overview
gains an **Items** view that lists live sessions under their items. It builds on the
[session overview](session-overview.md) and needs its hooks installed.

## What an item holds

- A name you can set. Until you do, the item is titled after its latest session briefing, and
  before that after its branch.
- The branches it owns, each as the repository's `origin` (`host/path`) plus the branch name.
- Ticket keys such as `PTT-128`, picked out of the branch names and the name you gave it. Text
  written by agents is not searched for them.
- Its member sessions, on any host.
- A stage: Planned, In progress, In review, Verifying or Done.

A ticket is an attribute of an item, not its identity. An item can have no ticket or several.

## How sessions join items

The first rule that applies decides:

1. **You assigned it.** Expand a session and use **Item** to move it to another item, give it a
   new item of its own, or take it out of every item with **No item**. A session you placed or
   removed is left alone by the rules below.
2. **It is a sub-agent.** It is shown with the session that started it and is never a member
   itself. See [Sub-agents](session-overview.md#sub-agents).
3. **Its branch belongs to an item.** It joins that item. If the item was closed, the new
   session reopens it.
4. **Its branch belongs to no item.** A new item is created that owns the branch.

Rules 3 and 4 need a Git repository and never apply on `main`, `master`, `develop` or `trunk`:
many tasks pass through those, so being on one says nothing about which item a session serves.
Such sessions are listed under **Unassigned** until you assign them. Assigning one does not make
its item own the shared branch.

Membership is sticky. A session that starts on `main` and then creates a feature branch gets its
item at that point. One that moves to a further unowned branch brings that branch into its item,
which is how an item comes to own two. One that returns to `main`, or moves to a branch another
item owns, stays where it is.

Two checkouts are the same repository when their `origin` URLs name the same host and path,
whatever the scheme, user name or `.git` suffix. This is what lets a local session and one on a
build host land in one item. A repository without an `origin` is identified by host and path, so
its items stay on that host.

## The Items view

The panel opens on **Items** when work items are enabled. Each item is a card showing its title,
its tickets and branches, a five-step stage rail, and a line such as `In progress | 2 sessions`.
At the top right the card says who has to act next, as far as its sessions and their sub-agents
can tell: **Needs you**, **Agent working**, **Response ready**, **Idle**, or **No live session**.

The item's live sessions are listed under the card exactly as in the Current view, with their
sub-agents nested. Click the card to fold them away. A pane taking focus unfolds its item.
Items with live sessions come first, in session order; the others follow, most recently changed
first. The **All / Needs you / Ready** filters apply to sessions, and with one active only items
with matching sessions are shown.

An unfolded card offers **Rename**, **Stage** and **Close item**. **New item** at the top creates
an empty item to assign sessions to.

### Stages

Without a choice from you, an item is **Planned** while it has no member session and **In
progress** once it has one. Nothing else is derived yet, so In review and Verifying are set by
hand with **Stage**; **Automatic** hands the stage back. Closing an item, or setting it to Done,
are the same thing. A closed item stays listed while one of its sessions is still listed, and
is hidden after that. It still owns its branches.

## Storage and privacy

Items live in one per-user file on the machine running the Potty window,
`$XDG_DATA_HOME/potty/items.json`, falling back to `~/.local/share/potty/items.json`. Remote
hosts hold no items: a remote session reaches the window as an overview record, and the window
applies the rules. Local windows share the file under a cross-process lock with atomic
replacement, owner-only permissions on Unix, and a 4 MiB limit. A window picks up another
window's changes when the panel opens or a view is selected, and every write builds on the
newest stored state.

The file holds item names, ticket keys, repository identities, branch names, and for each member
the host, agent, session ID and last briefing title. Up to 512 items are kept; beyond that the
longest-untouched closed item is dropped first. An unreadable or invalid file is reported in the
panel and never overwritten.

To turn the feature off, set this **top-level** option in `$XDG_CONFIG_HOME/potty/potty.toml`
(normally `~/.config/potty/potty.toml`), before any tables:

```toml
work_items = false
```

The setting is hot-reloaded. Disabling it removes the Items view and stops all reads and writes;
the file is kept. A missing option means enabled; an unreadable or malformed configuration file
does not enable it.

## Requirements and limits

- Branch and repository come from the overview hooks, so automatic grouping needs a
  `potty-notify` that reports them on the host where the agent runs, and for remote sessions a
  `potty-session` new enough to pass them on. Without them every session is Unassigned and can
  still be assigned by hand.
- `origin` is read from the repository's own config file. Includes and `insteadOf` rewrites are
  not followed, and a remote under another name is ignored.
- Sessions are known to an item by host, agent and session ID. A session resumed under a new ID
  is a new session and joins by its branch like any other.
- An item lists only sessions the overview currently holds. Its other members are remembered in
  the file but not shown.
