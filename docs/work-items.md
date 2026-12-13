# Work items

> Status: **experimental**. This describes what is implemented. Nudging a waiting session when
> what it waits for happens is planned and not part of it.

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
- To-dos for you: things only you can do, such as testing a build by hand.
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
4. **It declares a ticket that exactly one open item has.** It joins that item. See
   [What agents declare](#what-agents-declare).
5. **Otherwise**, if it is on a branch no item owns, or declares a ticket, a new item is created
   with that branch and those tickets.

The branch rules need a Git repository and never apply on `main`, `master`, `develop` or `trunk`:
many tasks pass through those, so being on one says nothing about which item a session serves.
A session there with no declared ticket is listed under **Unassigned** until you assign it.
Assigning one does not make its item own the shared branch. The branch is checked before the
declared tickets because it is a fact, and a declaration is an agent's claim.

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
At the top right the card says who has to act next. It is the first of these that applies:

1. **Needs you**: a session asks for approval, the item has an open to-do, or an idle session
   declared that it waits on you.
2. **Agent working**.
3. What [GitLab shows](#observed-state): CI failed, Waiting on CI, and so on.
4. What idle sessions [declared](#what-agents-declare) they wait for: **Waiting on CI**,
   **Waiting on reviewer**, or **Waiting**.
5. The sessions' own state: **Response ready**, **Idle**, or **No live session**.

Below the stage line the card lists, when there are any: merge requests and pipelines, lines
such as `Claude waits on a pipeline: e2e suite`, and a **For you** checklist. Open to-dos are
always shown; finished ones only on an unfolded card. Tick one off when you have done it;
right-click it to remove it.

The item's live sessions are listed under the card exactly as in the Current view, with their
sub-agents nested. Click the card to fold them away. A pane taking focus unfolds its item.
Items with live sessions come first, in session order; the others follow, most recently changed
first. The **All / Needs you / Ready** filters apply to sessions, and with one active only items
with matching sessions are shown.

An unfolded card offers **Rename**, **Add to-do**, **Stage** and **Close item**. **New item** at
the top creates an empty item to assign sessions to. **Show closed items** in the panel's `...`
menu lists closed items again, so one closed by mistake can be reopened.

### Stages

Without a choice from you, the stage follows from what is known:

| Stage | When |
|---|---|
| Planned | No member session yet |
| In progress | A member session, and no merge request out of draft |
| In review | A merge request of one of its branches is open and not a draft |
| Verifying | A merge request was merged, none is open, and a to-do for you is still open |
| Done | Merged with nothing left for you, or you closed the item |

In review, Verifying and the merged form of Done need [observed state](#observed-state);
without it, set them by hand with **Stage**. **Automatic** hands the stage back. An item that
reaches Done through a merge is not closed: it stays listed, showing Done, until you close it.
Closing an item and setting it to Done by hand are the same thing. A closed item stays listed
while one of its sessions is still listed, and is hidden after that. It still owns its branches.

## What agents declare

The [briefing](session-overview.md#publishing-a-briefing) an agent publishes can carry three
optional fields. Like the briefing they are the agent's claims, not observations, and Potty
shows them as such.

```json
{"title":"PTT-128: New Dashboard Screen", "summary":"Merge request opened; pipeline running.",
 "next":"Waiting for CI, then your manual test.",
 "waits":[{"on":"pipeline", "target":"https://gitlab.example.com/group/app/-/pipelines/48211"}],
 "todos":["Test the build artifact by hand on the staging box"],
 "tickets":["PTT-128"]}
```

- **`waits`** say what the session is waiting for right now: `on` is `pipeline`, `review`,
  `user` or `other`, `target` is preferably the pipeline's or merge request's address, and
  `note` is a few words. Each report replaces the session's waits. They are shown on the card
  and in the session's details, and stop counting when the session works again or you prompt it.
- **`todos`** are things only you can do. Each becomes a to-do on the session's item and stays
  there after the session is gone. Only you tick one off or remove it. An agent repeating a
  to-do adds nothing, even after you ticked it off, and an agent leaving one out does not
  withdraw it: a forgetful agent must not lose it for you. A session with no item shows its
  to-dos in its own details instead.
- **`tickets`** are the issue keys the work is for. They are added to the session's item and
  can place a session that no branch places (rule 4 above). Only strings that look like an
  issue key are taken.

Up to five waits, five to-dos of 300 bytes and eight tickets are taken per report. Unlike the
briefing itself, these extras are trimmed to fit and not rejected, so an oversized note cannot
cost the whole report. An unknown field is still an error the agent sees. A sub-agent's
declarations are shown on its own row and do not reach the item.

The fields travel beside the briefing, not inside it, so a Potty window or `potty-session` that
predates them still accepts the report and shows the briefing. Agents learn about the fields
from the bundled skill: re-run `potty-notify --install-overview claude` (or `codex`) with the
new helper and restart the agents.

A wait names its session and, when the agent gave one, the exact pipeline or merge request.
That is what a later version needs to prompt the waiting session when the thing it waits for
has happened.

## Observed state

Potty can ask GitLab for the merge requests and pipelines of an item's branches, and JIRA for
the status of its tickets. These are facts from the services, shown on the card, and never taken
from what an agent wrote.

### Setting it up

Create `services.toml` next to `potty.toml` (normally `~/.config/potty/services.toml`) and make
it readable by you only (`chmod 600`); Potty refuses it otherwise. Potty never writes this file.

```toml
[[gitlab]]
host = "gitlab.example.com"          # as in the repository's origin
token = "glpat-..."                  # needs the read_api scope

[[jira]]
url = "https://jira.example.com"     # Data Center: a personal access token
token = "..."
projects = ["PTT", "OPS"]            # optional: the project keys this site holds

[[jira]]
url = "https://example.atlassian.net"   # Atlassian Cloud: account e-mail and API token
email = "you@example.com"
token = "..."
```

Instead of `token`, any entry can have `token_command`, a shell command that prints the token,
so the file holds no secret:

```toml
[[gitlab]]
host = "gitlab.example.com"
token_command = "glab config get token --host gitlab.example.com"
```

The command runs once and again after the service refuses its token. It gets ten seconds and no
terminal, so it cannot prompt. Edits to the file take effect within a few seconds. Unknown keys,
a missing or doubled token, a GitLab `host` that is not a bare host name, and a JIRA `url` that
is not `https://` are errors, shown at the top of the panel.

### What is shown

For each branch of an open item whose repository is on a configured GitLab host:

- one line per merge request with that source branch that is open or merged (at most three),
  such as `!482  pipeline running | 1 of 2 approvals | open threads`. The number links to the
  merge request and its title is in the tooltip. Drafts and conflicts are named.
- with no open merge request, the branch's latest pipeline.

Each ticket key becomes a link to the ticket, followed by its JIRA status, with the summary in
the tooltip. A request that failed is reported in place of the result, for example
`GitLab refused the token for gitlab.example.com (401)`.

With no session needing you or working, the card's label is the first of these that applies:

| Label | When |
|---|---|
| CI failed | A current pipeline failed |
| Waiting on CI | A current pipeline is running or pending |
| Merge conflicts | An open merge request has conflicts |
| Review comments | An open merge request has unresolved blocking threads |
| Ready to merge | Every open, non-draft merge request is approved |
| Waiting on reviewer | An open, non-draft merge request is not yet approved |

"Current pipeline" means the head pipeline of each open merge request, else the branch's latest.
"Approved" means somebody approved and no required approval is missing; a project that requires
none is not treated as approved until someone has looked.

### How it asks

A background thread polls. An item with a listed session is refreshed every 45 seconds, any
other open item every 5 minutes, and a branch with a running pipeline every 20 seconds.
**Refresh** in the Items view asks again at once. Closed items are not polled. A branch costs
one request, plus two per open merge request, or one more without any; a ticket costs one.

Requests are made by running the system's `curl`, so Potty itself contains no HTTP or TLS code
and your system certificates and proxy environment variables apply. `curl` must be on the
`PATH`. Potty runs it with `~/.curlrc` ignored, HTTPS only, and no redirects followed. Tokens
are passed on its standard input, never on its command line, and a token is only ever sent to
the host it was configured for. Project paths and branch names are percent-encoded. Links are
offered only when they are `https://` on the host that was asked.

Observed state is kept in memory only and fetched again after a restart.

## Storage and privacy

Items live in one per-user file on the machine running the Potty window,
`$XDG_DATA_HOME/potty/items.json`, falling back to `~/.local/share/potty/items.json`. Remote
hosts hold no items: a remote session reaches the window as an overview record, and the window
applies the rules. Local windows share the file under a cross-process lock with atomic
replacement, owner-only permissions on Unix, and a 4 MiB limit. A window picks up another
window's changes when the panel opens or a view is selected, and every write builds on the
newest stored state.

The file holds item names, ticket keys, repository identities, branch names, to-do texts, and
for each member the host, agent, session ID and last briefing title. Up to 512 items are kept; beyond that the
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
- Only GitLab is asked about merge requests. A repository on GitHub or elsewhere gets no
  observed state, and its stages are set by hand.
- A merge request is found by its source branch in the project named by the repository's
  `origin`. One opened from a fork towards another project is not found.
- The number of unresolved threads is not shown, only that some block merging.
