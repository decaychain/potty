# Work items

> Status: **experimental**. This describes what is implemented.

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
- GitLab merge requests and pipelines its agents gave the address of. See
  [Links agents give](#links-agents-give).
- To-dos for you: things only you can do, such as testing a build by hand.
- A stage: Planned, In progress, In review, Verifying or Done.

Briefing titles are stored on one line, with whitespace collapsed.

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

The panel opens on **Items** when work items are enabled. Each item is a box. Its top part, the
card, shows the title, a five-step stage bar (hover it for the stage's name), and the tickets and
branches. Its live sessions are in the same box below. At the top right the card says who has to
act next. It is the first of these that applies:

1. **Needs you**: a session asks for approval, the item has an open to-do, or an idle session
   declared that it waits on you.
2. **CI failed**, **Pipeline canceled** or **Pipeline passed**: that result is ready for you to
   pass to an agent. With several, the worst is named.
3. **Agent working**.
4. **Done**, if you closed the item.
5. What [GitLab shows](#observed-state): CI failed, CI failing, Waiting on CI, and so on.
6. What idle sessions [declared](#what-agents-declare) they wait for: **Waiting on CI**,
   **Waiting on reviewer**, or **Waiting**.
7. The sessions' own state: **Response ready**, **Idle**, or **No live session**.

The card then lists, when there are any: merge requests and pipelines, lines such as
`Claude waits on a pipeline: e2e suite`, and your to-dos as a checklist. Tick one off when you
have done it; the cross beside it removes it, ticked off or not.

A session takes two lines here: a dot in the color of its state with its title and state, then
what comes next and when it last reported. The dot is filled while the session works, needs you
or has answered, else hollow. The session in the focused pane also shows where it runs and its
summary, and an expanded one all its details. Sub-agents are nested. The Current view shows
every session in full.

Click the card to fold the item to two lines: its title and who has to act next, then the stage,
its first ticket, and the number of sessions and open to-dos. A pipeline result waiting for you
to pass on shows in the label; unfold the item to answer it. Only you fold and unfold: when a pane whose
session is in a folded item takes focus, the card is scrolled to and outlined but stays folded.
Items with live sessions come first, in session order; the others follow, most recently changed
first. The **All / Needs you / Ready** filters apply to sessions, and with one active only items
with matching sessions are shown.

An unfolded card offers **Rename**, **Add to-do**, **Stage**, a dock control and **Close item**. **New item**,
to the right of the filters, creates an empty item to assign sessions to. **Show closed items** in the panel's `...`
menu lists closed items again, so one closed by mistake can be reopened.

### Docking an item

The down control in an unfolded card's action row moves the whole item, with all its sessions,
into the [dock](session-overview.md#session-dock) at the bottom of the panel. A session that
belongs to an item has no dock control of its own, in any view: docked alone it would be missing
from its item.

The dock entry shows the item's title and who has to act next, as on the card. Click it to
switch to one of its sessions: one that asks for approval if there is one, else one that has
answered, else the most recently active. The up control returns the item to the Items view.

A docked item stays docked when its sessions change state, when another session joins it, and
across restarts. To-dos, nudge offers and merge request lines are not shown in the dock, only
their effect on the label. A closed item can be docked too, and shows **Done**. Restoring a closed
item turns on **Show closed items**, so that it is listed even without a live session. The state
is stored with the item, so all your local windows share it.

A pending **Tell Claude** or **Tell Codex** offer changes the dock label to the pipeline's result.
Restore the item to pass on or dismiss the pipeline result.

A session you docked before it joined an item, for example because its agent then created a
feature branch, is listed under the new item. Taking a session out of its item with **No item**
returns it to the list, not to the dock. That choice is remembered locally, including across
restarts, and needs no connection to a remote host. Its older session dock marks are ignored
until you explicitly dock it again. If its host can be reached, the mark is also cleared there;
otherwise it remains and still applies to a later conversation in the same pane.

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
  withdraw it: a forgetful agent must not lose it for you. Removed to-dos are also remembered,
  so repeated reports cannot restore them; **Add to-do** can restore one deliberately.
  A session with no item shows its to-dos in its own details instead.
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

## Nudges

When an idle session has declared that it waits for a pipeline and Potty
[observes](#observed-state) that pipeline finish, Potty can tell the session, by typing one line
into its pane and pressing Enter:

```
Potty: pipeline 48211 for merge request 482 passed. You said you were waiting for it.
```

By default Potty only offers this. The session's card shows `Pipeline #48211 passed` with
**Tell Claude** (or **Tell Codex**) and **Dismiss**; the button's tooltip shows the exact text.
Nothing is typed until you click. Set the mode with this **top-level** option in `potty.toml`:

```toml
nudges = "ask"    # default: offer a button
# nudges = "auto" # type it unasked
# nudges = "off"
```

Any other value turns nudges off. With `auto`, a nudge is still only offered, not sent, when
the session's pane has the focus, because text arriving there would land in whatever you are
typing. **An agent's prompt in an unfocused pane can also hold a draft you left there; a nudge
would be appended to it and submitted.** That cannot be detected, and is the reason `ask` is
the default.

A nudge is typed into a terminal, so the rules for sending one are narrow:

- Only a session that has finished its turn. Not one that is working, and not one asking for
  approval, where the text would answer the dialog.
- Only a session that is not a sub-agent, since a sub-agent shares its parent's pane.
- Only while that conversation still owns the pane. A newer conversation in the same process
  or pane blocks the older one, and withdraws an offer already shown, even if the older session never reported an end. Ownership
  and the standing wait are checked again before the delayed Enter is pressed.
- Only while the wait stands: once you prompt the session, or it reports again, the offer lapses.
- Disconnecting keeps an unanswered offer. **Tell** is disabled while its pane is unavailable
  and works again after reconnecting; a newer conversation taking over still withdraws it.
- At most once per declared wait.
- For a local session, only if the agent's process is still running (Linux), so that a pane
  whose agent has exited to a shell is left alone. This cannot be checked for remote sessions.
- The line consists of fixed words and the pipeline and merge request numbers. Nothing from a
  branch name, title or address is typed, so even in a shell it would only be an unknown command.

Which pipeline is "the awaited one":

- If the agent gave the pipeline's address in the wait's `target`, that pipeline, or a newer one
  that replaced it on the same repository and branch. A canceled pipeline with a newer one on
  its branch counts as replaced. Until the named pipeline has been seen,
  only the reporting session's branch can supply a replacement. A larger pipeline number on
  another branch or host does not count. This works even when it finished before Potty first looked.
- Otherwise, the single current pipeline of the item's branches, or, if they have none, of what
  its agents linked, and only once Potty has seen it running or
  seen it replace an earlier one after the wait was declared. A pipeline that was already
  finished when the wait was first noticed may be the one from before the push, so it is not
  reported. With two current pipelines and no address, nothing is reported.

Only passed, failed and canceled pipelines are reported. Waits on review or on anything else
are shown but not nudged. Nudges need observed state, so they need the session to be in a work
item whose branch, or a pipeline its agent linked, is on a configured GitLab host.

## Observed state

Potty can ask GitLab for the merge requests and pipelines of an item's branches, and JIRA for
the status of its tickets. These are facts from the services, shown on the card. An agent can
only point to a merge request or pipeline; its state is never taken from what the agent wrote.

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
  such as `!482  pipeline running  1 of 2 approvals | open threads`. The number links to the
  merge request, with its title in the tooltip, and the pipeline's state links to the pipeline.
  Drafts and conflicts are named.
- with no open merge request, the branch's latest pipeline.
- under a running or failed pipeline, up to four of the jobs that failed, each a link. GitLab
  calls a pipeline running until its last job is over; Potty says `pipeline failing` as soon as
  one job has failed. Jobs that are allowed to fail are left out. Of a child pipeline only the
  job that started it is looked at.

Each ticket key becomes a link to the ticket, followed by its JIRA status, with the summary in
the tooltip. A request that failed is reported in place of the result, for example
`GitLab refused the token for gitlab.example.com (401)`.

### Links agents give

A pipeline need not run on the item's branch, and an agent may work in a worktree its session
does not report, or on `main`. So Potty also follows GitLab addresses of merge requests and
pipelines (`https://<host>/<project>/-/pipelines/<number>`) that a member session gives: in the
message that ends its turn, in its briefing, or as the target of a wait. Up to four are taken per
report and eight kept per item. The session's host needs a `potty-notify` and `potty-session`
that look through the whole message; from older ones only its first 1600 characters are searched.

They are shown like the item's own, with `on <branch>` for a pipeline. One that a branch of the
item shows already is not repeated, and a pipeline gives way to a newer one for the same branch
or merge request. If an agent linked something that is not part of the work, right-click its
number and choose **Stop showing this**; it does not come back.

An open linked merge request counts for the [stage](#stages). A merged one counts only if its
title or source branch names one of the item's tickets, because the agent may only have mentioned
it. Addresses on hosts missing from `services.toml` are never requested.

### The card's label

With no session needing you or working, the card's label is the first of these that applies:

| Label | When |
|---|---|
| CI failed | A current pipeline failed |
| CI failing | A job failed in a current pipeline that is still running |
| Waiting on CI | A current pipeline is running or pending |
| Merge conflicts | An open merge request has conflicts |
| Review comments | An open merge request has unresolved blocking threads |
| Ready to merge | Every open, non-draft merge request is approved |
| Waiting on reviewer | An open, non-draft merge request is not yet approved |

"Current pipeline" means the head pipeline of each open merge request, else the branch's latest,
and any pipeline an agent linked that is still shown. "Approved" means somebody approved and no required approval is missing; a project that requires
none is not treated as approved until someone has looked.

### How it asks

A background thread polls. An item with a listed session is refreshed every 45 seconds, any
other open item every 5 minutes, and a branch with a running pipeline every 20 seconds.
**Refresh GitLab and JIRA** in the panel's `...` menu asks again at once. Closed items are not polled. A branch costs
one request, plus two per open merge request, or one more without any. A link costs one, or two
for an open merge request, and one to a finished pipeline is asked about every 5 minutes. A
running or failed pipeline costs two more, for its failed jobs. A ticket costs one.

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

The file holds item names, ticket keys, repository identities, branch names, the numbers of
linked merge requests and pipelines, to-do texts, and
for each member the host, agent, session ID and last briefing title. Each item also remembers the
last 256 to-do texts that were removed or dropped to make room. Up to 512 items are kept; beyond that the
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
  `origin`. One opened from a fork towards another project is found only if an agent links it.
- The number of unresolved threads is not shown, only that some block merging.
