//! Nudges: telling an idle agent session that the pipeline it said it was waiting for has
//! finished. Deciding is pure and lives here; typing into the pane is the window's job.
//!
//! A nudge is text typed into someone's terminal, so the rules are deliberately narrow. Only a
//! root session that has finished its turn is nudged, at most once per declared wait, and only
//! for a pipeline that is known to be the awaited one. The text is fixed words and numbers:
//! nothing from a branch name, title or address is ever typed.
use crate::agent::{Record, State, Wait, WaitOn};
use crate::items::Branch;
use crate::services::{BranchState, Phase, Pipeline};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    Canceled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nudge {
    /// The session's record key.
    pub session: String,
    /// Which report's wait this answers.
    pub declared_at: u64,
    pub pipeline: u64,
    pub merge_request: Option<u64>,
    pub outcome: Outcome,
}

impl Nudge {
    /// What the panel shows: `Pipeline #48211 passed`.
    pub fn label(&self) -> String {
        let outcome = match self.outcome {
            Outcome::Passed => "passed",
            Outcome::Failed => "failed",
            Outcome::Canceled => "was canceled",
        };
        format!("Pipeline #{} {outcome}", self.pipeline)
    }

    /// What is typed into the agent's prompt. Letters, digits, spaces, a colon and full stops
    /// only, so that it is harmless even if the pane turns out to hold a shell.
    pub fn text(&self) -> String {
        let outcome = match self.outcome {
            Outcome::Passed => "passed",
            Outcome::Failed => "failed",
            Outcome::Canceled => "was canceled",
        };
        let scope = match self.merge_request {
            Some(iid) => format!(" for merge request {iid}"),
            None => String::new(),
        };
        format!(
            "Potty: pipeline {}{scope} {outcome}. You said you were waiting for it.",
            self.pipeline
        )
    }
}

/// What has been seen of one declared wait since it was first noticed.
#[derive(Default)]
struct Watch {
    /// Once the named pipeline is seen, only this branch can supply its replacement.
    branch: Option<Branch>,
    /// The pipeline that was current when the wait was first noticed. It may be the one before
    /// the awaited one, so finding it finished proves nothing.
    first: Option<u64>,
    /// A pipeline was seen running, or a new one appeared, after the wait was noticed.
    armed: bool,
    done: bool,
}

/// Remembers, per declared wait, enough to tell the awaited pipeline from the one before it.
#[derive(Default)]
pub struct Tracker {
    waits: BTreeMap<(String, u64), Watch>,
}

/// The repository and pipeline number in an HTTPS pipeline address.
fn target(wait: &Wait) -> Option<(String, u64)> {
    let (project, id) = wait
        .target
        .trim_end_matches('/')
        .rsplit_once("/-/pipelines/")?;
    let project = project.strip_prefix("https://")?;
    let (host, path) = project.split_once('/')?;
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some((
        format!("{}/{path}", host.to_ascii_lowercase()),
        id.parse().ok()?,
    ))
}

type Current<'a> = (&'a Branch, &'a Pipeline, Option<u64>);

/// The current pipelines of one observed branch: each open merge request's and its own.
fn pipelines<'a>(
    (branch, state): &(&'a Branch, &'a BranchState),
) -> impl Iterator<Item = Current<'a>> + use<'a> {
    let (branch, state) = (*branch, *state);
    let open = state.merge_requests.iter().filter(|mr| mr.open());
    open.filter_map(move |mr| Some((branch, mr.pipeline.as_ref()?, Some(mr.iid))))
        .chain(state.pipeline.as_ref().map(|p| (branch, p, None)))
}

impl Tracker {
    /// Look at a session and what is observed for its work item: for its branches, and for what
    /// its agents linked. Returns a nudge the first time its declared pipeline wait is known to
    /// be over; call again whenever the record or the observations change.
    pub fn check(
        &mut self,
        record: &Record,
        branches: &[(&Branch, &BranchState)],
        links: &[(&Branch, &BranchState)],
    ) -> Option<Nudge> {
        // A sub-agent shares its parent's pane: typing there would address the parent. A
        // session asking for approval has a dialog open that the text would answer.
        if record.parent.is_some()
            || record.parent_pending()
            || record.state != State::ResponseReady
        {
            return None;
        }
        let wait = record
            .standing_waits()
            .iter()
            .find(|w| w.on == WaitOn::Pipeline)?;
        let key = (record.key(), record.declared_at);
        let watch = self.waits.entry(key).or_default();
        if watch.done {
            return None;
        }
        let (_, pipeline, merge_request) = match target(wait) {
            Some((repo, id)) => {
                // GitLab finds a project whatever the case of its path, so an origin typed by
                // hand may differ in case from the address GitLab prints.
                let same = |other: &str| other.eq_ignore_ascii_case(&repo);
                let current: Vec<_> = branches
                    .iter()
                    .chain(links)
                    .flat_map(pipelines)
                    .filter(|(branch, _, _)| same(&branch.repo))
                    .collect();
                // GitLab cancels a pipeline when a newer one replaces it; that one is awaited.
                let replaced = |branch: &Branch| {
                    current
                        .iter()
                        .any(|(other, p, _)| *other == branch && p.id > id)
                };
                let exact = current.iter().find(|(_, p, _)| p.id == id);
                if let Some(exact) =
                    exact.filter(|(branch, p, _)| p.phase() != Phase::Canceled || !replaced(branch))
                {
                    watch.branch = Some(exact.0.clone());
                    *exact
                } else {
                    // A larger ID on another branch (or host) does not replace this pipeline.
                    // Before seeing the named one, only the reporting session's branch is known.
                    let branch = match &watch.branch {
                        Some(branch) => branch.clone(),
                        None => {
                            let named = exact.map(|(branch, ..)| (*branch).clone());
                            let own = || Branch::of(record).filter(|b| same(&b.repo));
                            let branch = named.or_else(own)?;
                            watch.branch = Some(branch.clone());
                            branch
                        }
                    };
                    current
                        .into_iter()
                        .filter(|(candidate, p, _)| **candidate == branch && p.id > id)
                        .min_by_key(|(_, p, _)| p.id)?
                }
            }
            None => {
                // Unnamed: only unambiguous if the item has a single current pipeline. What an
                // agent linked counts only where the item's own branches have none.
                let own: Vec<_> = branches.iter().flat_map(pipelines).collect();
                let mut current = if own.is_empty() {
                    links.iter().flat_map(pipelines).collect()
                } else {
                    own
                }
                .into_iter();
                let (only, None) = (current.next()?, current.next()) else {
                    return None;
                };
                let first = *watch.first.get_or_insert(only.1.id);
                watch.armed |= only.1.id != first || only.1.phase() == Phase::Active;
                if !watch.armed {
                    return None;
                }
                only
            }
        };
        let outcome = match pipeline.phase() {
            Phase::Passed => Outcome::Passed,
            Phase::Failed => Outcome::Failed,
            Phase::Canceled => Outcome::Canceled,
            _ => return None,
        };
        watch.done = true;
        Some(Nudge {
            session: record.key(),
            declared_at: record.declared_at,
            pipeline: pipeline.id,
            merge_request,
            outcome,
        })
    }

    /// Whether `nudge` still answers a wait that stands: the session is idle and has not been
    /// prompted or reported again since.
    pub fn stands(nudge: &Nudge, record: &Record) -> bool {
        record.key() == nudge.session
            && record.declared_at == nudge.declared_at
            && record.state == State::ResponseReady
            && record.parent.is_none()
            && !record.parent_pending()
            && record
                .standing_waits()
                .iter()
                .any(|w| w.on == WaitOn::Pipeline)
    }

    /// Forget waits of sessions that are gone or have moved on.
    pub fn retain<'a>(&mut self, records: impl IntoIterator<Item = &'a Record>) {
        let standing: Vec<(String, u64)> = records
            .into_iter()
            .map(|r| (r.key(), r.declared_at))
            .collect();
        self.waits.retain(|key, _| standing.contains(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Declared;
    use crate::notify::Tool;
    use crate::services::MergeRequest;

    fn identity() -> Branch {
        Branch {
            repo: "gitlab.example.com/group/app".into(),
            branch: "feature/work".into(),
        }
    }
    fn observed<'a>(states: &[&'a BranchState]) -> Vec<(&'static Branch, &'a BranchState)> {
        static BRANCH: std::sync::LazyLock<Branch> = std::sync::LazyLock::new(identity);
        states.iter().map(|state| (&*BRANCH, *state)).collect()
    }

    fn pipeline(id: u64, status: &str) -> Pipeline {
        Pipeline {
            id,
            status: status.into(),
            ..Default::default()
        }
    }
    fn branch(id: u64, status: &str) -> BranchState {
        BranchState {
            pipeline: Some(pipeline(id, status)),
            ..Default::default()
        }
    }
    fn with_merge_request(id: u64, status: &str) -> BranchState {
        BranchState {
            merge_requests: vec![MergeRequest {
                iid: 482,
                title: "Add $(rm -rf ~) screen".into(),
                source: "feature/work".into(),
                state: "opened".into(),
                draft: false,
                url: String::new(),
                conflicts: false,
                threads_resolved: true,
                pipeline: Some(pipeline(id, status)),
                approvals: None,
            }],
            ..Default::default()
        }
    }
    /// An idle root session that reported a wait on a pipeline, with or without its address.
    fn waiting(target: &str) -> Record {
        let payload = serde_json::json!({"hook_event_name":"Stop", "session_id":"a"});
        let mut record =
            crate::agent::hook(Tool::Claude, &payload, "o".into(), "h".into(), Some(1)).unwrap();
        record.remote = identity().repo;
        record.branch = identity().branch;
        record.declared = Some(Declared {
            waits: vec![Wait {
                on: WaitOn::Pipeline,
                target: target.into(),
                note: "e2e".into(),
            }],
            ..Default::default()
        });
        record.declared_at = record.state_at;
        record
    }
    const ADDRESS: &str = "https://gitlab.example.com/group/app/-/pipelines/48211";

    #[test]
    fn a_named_pipeline_is_nudged_once_when_it_finishes() {
        let mut tracker = Tracker::default();
        let record = waiting(ADDRESS);
        // Not while it runs, and not for the pipeline before it, however it ended.
        assert_eq!(
            tracker.check(
                &record,
                &observed(&[&with_merge_request(48211, "running")]),
                &[]
            ),
            None
        );
        assert_eq!(
            tracker.check(&record, &observed(&[&branch(48000, "success")]), &[]),
            None
        );
        assert_eq!(tracker.check(&record, &observed(&[]), &[]), None);
        let nudge = tracker
            .check(
                &record,
                &observed(&[&with_merge_request(48211, "failed")]),
                &[],
            )
            .unwrap();
        assert_eq!(
            (nudge.pipeline, nudge.merge_request, nudge.outcome),
            (48211, Some(482), Outcome::Failed)
        );
        assert_eq!(nudge.label(), "Pipeline #48211 failed");
        assert_eq!(
            nudge.text(),
            "Potty: pipeline 48211 for merge request 482 failed. You said you were waiting for it."
        );
        assert!(Tracker::stands(&nudge, &record));
        // Once per wait, however often the same state is seen again.
        assert_eq!(
            tracker.check(
                &record,
                &observed(&[&with_merge_request(48211, "failed")]),
                &[]
            ),
            None
        );

        // It finished before the first look: the address is proof enough.
        let mut tracker = Tracker::default();
        let done = tracker
            .check(&record, &observed(&[&branch(48211, "success")]), &[])
            .unwrap();
        assert_eq!((done.merge_request, done.outcome), (None, Outcome::Passed));
        // A newer pipeline replaced the named one: its result is the one that matters.
        let mut tracker = Tracker::default();
        let newer = tracker
            .check(
                &record,
                &observed(&[&branch(48000, "success"), &branch(48300, "canceled")]),
                &[],
            )
            .unwrap();
        assert_eq!((newer.pipeline, newer.outcome), (48300, Outcome::Canceled));
        // A manual or skipped pipeline has not finished in a way worth interrupting for.
        let mut tracker = Tracker::default();
        for status in ["manual", "skipped", "pending", "created"] {
            assert_eq!(
                tracker.check(&record, &observed(&[&branch(48211, status)]), &[]),
                None,
                "{status}"
            );
        }
    }

    #[test]
    fn an_unnamed_pipeline_needs_to_be_seen_starting_or_changing() {
        let record = waiting("");
        // Finished at first sight: it may be the pipeline from before the push.
        let mut tracker = Tracker::default();
        assert_eq!(
            tracker.check(&record, &observed(&[&branch(7, "success")]), &[]),
            None
        );
        assert_eq!(
            tracker.check(&record, &observed(&[&branch(7, "success")]), &[]),
            None
        );
        // Then a new one appears and runs, and later finishes.
        assert_eq!(
            tracker.check(&record, &observed(&[&branch(8, "running")]), &[]),
            None
        );
        let nudge = tracker
            .check(&record, &observed(&[&branch(8, "success")]), &[])
            .unwrap();
        assert_eq!((nudge.pipeline, nudge.outcome), (8, Outcome::Passed));
        assert_eq!(
            nudge.text(),
            "Potty: pipeline 8 passed. You said you were waiting for it."
        );

        // Seen running first, then finished.
        let mut tracker = Tracker::default();
        assert_eq!(
            tracker.check(&record, &observed(&[&branch(7, "running")]), &[]),
            None
        );
        assert!(
            tracker
                .check(&record, &observed(&[&branch(7, "failed")]), &[])
                .is_some()
        );
        // A new one that had already finished when first seen still counts: it is not the old.
        let mut tracker = Tracker::default();
        assert_eq!(
            tracker.check(&record, &observed(&[&branch(7, "success")]), &[]),
            None
        );
        assert!(
            tracker
                .check(&record, &observed(&[&branch(8, "failed")]), &[])
                .is_some()
        );
        // Two current pipelines and no address: which one is meant cannot be known.
        let mut tracker = Tracker::default();
        let two = [&branch(7, "running"), &branch(9, "running")];
        assert_eq!(tracker.check(&record, &observed(&two), &[]), None);
        let two = [&branch(7, "success"), &branch(9, "success")];
        assert_eq!(tracker.check(&record, &observed(&two), &[]), None);
    }

    #[test]
    fn named_waits_never_accept_another_projects_or_branches_pipeline() {
        let record = waiting(ADDRESS);
        let ours = identity();
        let other_branch = Branch {
            branch: "feature/unrelated".into(),
            ..ours.clone()
        };
        let other_project = Branch {
            repo: "gitlab.example.com/group/other".into(),
            ..ours.clone()
        };
        let other_host = Branch {
            repo: "elsewhere.example.com/group/app".into(),
            ..ours.clone()
        };
        let exact_but_elsewhere = branch(48211, "success");
        for elsewhere in [&other_project, &other_host] {
            assert!(
                Tracker::default()
                    .check(&record, &[(elsewhere, &exact_but_elsewhere)], &[])
                    .is_none()
            );
        }
        let mut tracker = Tracker::default();
        let unrelated_done = branch(48212, "success");
        let ours_running = branch(48300, "running");
        let observed = [(&ours, &ours_running), (&other_branch, &unrelated_done)];
        assert!(tracker.check(&record, &observed, &[]).is_none());
        // Even when our branch is temporarily absent, another branch cannot finish the wait.
        assert!(
            tracker
                .check(&record, &[(&other_branch, &unrelated_done)], &[])
                .is_none()
        );
        let ours_done = branch(48300, "success");
        let nudge = tracker
            .check(
                &record,
                &[(&ours, &ours_done), (&other_branch, &unrelated_done)],
                &[],
            )
            .unwrap();
        assert_eq!(nudge.pipeline, 48300);
    }

    #[test]
    fn a_project_is_the_same_whatever_the_case_of_its_path() {
        let record = waiting("https://GitLab.example.com/Group/App/-/pipelines/48211");
        for id in [48211, 48300] {
            let done = branch(id, "success");
            let nudge = Tracker::default().check(&record, &observed(&[&done]), &[]);
            assert_eq!(nudge.unwrap().pipeline, id);
        }
    }

    #[test]
    fn the_named_pipelines_branch_is_remembered_when_the_session_moves() {
        let mut record = waiting(ADDRESS);
        let original = Branch {
            branch: "feature/original".into(),
            ..identity()
        };
        let running = branch(48211, "running");
        let mut tracker = Tracker::default();
        assert!(
            tracker
                .check(&record, &[(&original, &running)], &[])
                .is_none()
        );
        record.branch = "feature/moved".into();
        let replacement = branch(48300, "success");
        let nudge = tracker
            .check(&record, &[(&original, &replacement)], &[])
            .unwrap();
        assert_eq!(nudge.pipeline, 48300);
    }

    #[test]
    fn only_an_idle_root_session_with_a_standing_wait_is_nudged() {
        let done = with_merge_request(48211, "success");
        let nudged = |record: &Record| {
            Tracker::default()
                .check(record, &observed(&[&done]), &[])
                .is_some()
        };
        let record = waiting(ADDRESS);
        assert!(nudged(&record));
        // Working, asking for approval (a dialog is open), ended, or state unknown.
        for state in [
            State::Working,
            State::NeedsYou,
            State::Ended,
            State::Unknown,
        ] {
            let mut other = record.clone();
            other.state = state;
            assert!(!nudged(&other), "{state:?}");
        }
        // Prompted since the report: the user has taken over.
        let mut prompted = record.clone();
        prompted.prompt_at = prompted.declared_at + 1;
        assert!(!nudged(&prompted));
        // A sub-agent, or a session that may yet turn out to be one.
        let mut child = record.clone();
        child.parent = Some(crate::agent::Parent {
            tool: Tool::Claude,
            session: "root".into(),
        });
        assert!(!nudged(&child));
        let mut undecided = record.clone();
        undecided.lineage.pids = vec![100];
        assert!(!nudged(&undecided));
        // Waiting for something else.
        let mut review = record.clone();
        review.declared.as_mut().unwrap().waits[0].on = WaitOn::Review;
        assert!(!nudged(&review));

        // A new report is a new wait and can be nudged again; the old one is forgotten.
        let mut tracker = Tracker::default();
        let first = tracker.check(&record, &observed(&[&done]), &[]).unwrap();
        let mut again = record.clone();
        again.declared_at += 10;
        again.state_at += 10;
        assert!(!Tracker::stands(&first, &again));
        assert!(tracker.check(&again, &observed(&[&done]), &[]).is_some());
        tracker.retain([&again]);
        assert_eq!(tracker.waits.len(), 1);
        tracker.retain([]);
        assert!(tracker.waits.is_empty());
    }

    #[test]
    fn nothing_from_outside_is_ever_typed() {
        let mut tracker = Tracker::default();
        let malicious = Branch {
            repo: "gitlab.example.com/$(reboot)".into(),
            ..identity()
        };
        let nudge = tracker
            .check(
                &waiting("https://gitlab.example.com/$(reboot)/-/pipelines/48211"),
                &[(&malicious, &with_merge_request(48211, "success"))],
                &[],
            )
            .unwrap();
        let text = nudge.text();
        assert!(
            text.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | ':' | '.')),
            "{text}"
        );
        // An address that does not end in a pipeline number is no address at all.
        for target in [
            "https://gitlab.example.com/x/-/pipelines/",
            "pipelines/abc",
            "48211",
        ] {
            assert_eq!(
                super::target(&waiting(target).declared.unwrap().waits[0]),
                None
            );
        }
    }

    #[test]
    fn a_linked_pipeline_answers_a_wait_no_branch_can() {
        let address = "https://gitlab.example.com/group/app/-/pipelines/48211";
        // The session sits on a shared branch, so its item has no branch of its own.
        let record = waiting(address);
        let deploy = Branch {
            repo: "gitlab.example.com/group/app".into(),
            branch: "release".into(),
        };
        let (running, passed) = (branch(48211, "running"), branch(48211, "success"));
        let mut tracker = Tracker::default();
        assert_eq!(tracker.check(&record, &[], &[(&deploy, &running)]), None);
        let nudge = tracker.check(&record, &[], &[(&deploy, &passed)]).unwrap();
        assert_eq!((nudge.pipeline, nudge.outcome), (48211, Outcome::Passed));

        // Canceled because a newer one took its place: that one is the answer.
        let (canceled, newer) = (branch(48211, "canceled"), branch(48212, "running"));
        let mut tracker = Tracker::default();
        let links = [(&deploy, &canceled), (&deploy, &newer)];
        assert_eq!(tracker.check(&record, &[], &links), None);
        let newer = branch(48212, "failed");
        let links = [(&deploy, &canceled), (&deploy, &newer)];
        let nudge = tracker.check(&record, &[], &links).unwrap();
        assert_eq!((nudge.pipeline, nudge.outcome), (48212, Outcome::Failed));
        // Canceled by hand, with nothing newer, is an outcome.
        let nudge = Tracker::default().check(&record, &[], &[(&deploy, &canceled)]);
        assert_eq!(nudge.unwrap().outcome, Outcome::Canceled);
    }
}
