//! The compaction tools: compacting notes into the calendar as proposals
//! the user confirms, judging the events it settles, and correcting notes.

use super::events::{when_given, EventCancel, Facts as PublicFacts, NoteWithId, NotedTime, PublicEvent};
use super::{from_store, texts, ToolError};
use crate::stores::actions::ActionShare;
use crate::contract::{tool, wire_text, DateTimeText, Schema};
use crate::app::App;
use crate::compaction::additions::{Addition, Additions};
use crate::compaction::example_changes::ExampleSettled;
use crate::compaction::goal_changes;
use crate::stores::trait_examples::{self, TraitExample};
use crate::stores::goals::GoalStatus;
use crate::compaction::compactor::{compaction_error, NoteCompactor};
use crate::compaction::fact_changes::{self, FactKeeping};
use crate::compaction::judgments::{self, Judging};
use crate::compaction::plan::EventDecision;
use crate::compaction::proposals;
use crate::facts::Facts;
use crate::py;
use crate::stores::action_calendar::ActionCalendar;
use crate::stores::goals::GoalShare;
use indexmap::IndexMap;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

// -- the types -------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum ProposalSummaryState {
    #[serde(rename = "awaiting_review")]
    AwaitingReview,
    #[serde(rename = "awaiting_claude")]
    AwaitingClaude,
    #[serde(rename = "applying")]
    Applying,
    #[serde(rename = "applied")]
    Applied,
    #[serde(rename = "abandoned")]
    Abandoned,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum AdditionSettledUse {
    #[serde(rename = "create")]
    Create,
    #[serde(rename = "existing")]
    Existing,
    #[serde(rename = "drop")]
    Drop,
}

/// What a goal change marks a goal: done (its outcome reached), missed
/// (its deadline passed without it) or obsolete (no longer wanted).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum GoalChangeStatus {
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "missed")]
    Missed,
    #[serde(rename = "obsolete")]
    Obsolete,
}

impl GoalChangeStatus {
    fn status(self) -> GoalStatus {
        match self {
            GoalChangeStatus::Done => GoalStatus::Done,
            GoalChangeStatus::Missed => GoalStatus::Missed,
            GoalChangeStatus::Obsolete => GoalStatus::Obsolete,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum RetryFitKind {
    #[serde(rename = "extend_parents")]
    ExtendParents,
    #[serde(rename = "move")]
    Move,
}

/// How a retry's new deadline is made to fit, when it's after a parent's
/// -- the user's choice in review, never Claude's. `extend_parents`: each
/// open goal above it due before the new deadline is due by it too, in the
/// same write -- active and past its deadline, it's recorded as missed and
/// tried again; otherwise just its deadline moves. `move`: it goes under
/// `parent_id`, or to the top level with none.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
#[schema(deny_unknown)]
pub struct RetryFit {
    pub kind: RetryFitKind,
    pub parent_id: Option<String>,
}

impl RetryFit {
    fn kept(&self) -> goal_changes::RetryFit {
        match self.kind {
            RetryFitKind::ExtendParents => goal_changes::RetryFit::ExtendParents,
            RetryFitKind::Move => goal_changes::RetryFit::Move { parent_id: self.parent_id.clone() },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum GoalChangeUse {
    #[serde(rename = "apply")]
    Apply,
    #[serde(rename = "drop")]
    Drop,
    #[serde(rename = "change")]
    Change,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum FeedbackBy {
    #[serde(rename = "user")]
    User,
    #[serde(rename = "server")]
    Server,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum FeedbackStatus {
    #[serde(rename = "open")]
    Open,
    #[serde(rename = "answered")]
    Answered,
    #[serde(rename = "withdrawn")]
    Withdrawn,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum TimelineEventStatus {
    #[serde(rename = "planned")]
    Planned,
    #[serde(rename = "on_schedule")]
    OnSchedule,
    #[serde(rename = "adjusted")]
    Adjusted,
    #[serde(rename = "new")]
    New,
    #[serde(rename = "cancelled")]
    Cancelled,
    #[serde(rename = "merged")]
    Merged,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum TimelineEventMissing {
    #[serde(rename = "action")]
    Action,
    #[serde(rename = "location")]
    Location,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum UserEditStatus {
    #[serde(rename = "active")]
    Active,
    #[serde(rename = "inapplicable")]
    Inapplicable,
    #[serde(rename = "replaced")]
    Replaced,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum NewActionStatus {
    #[serde(rename = "proposed")]
    Proposed,
    #[serde(rename = "active")]
    Active,
    #[serde(rename = "archived")]
    Archived,
    #[serde(rename = "deleted")]
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum NewPersonStatus {
    #[serde(rename = "active")]
    Active,
    #[serde(rename = "archived")]
    Archived,
    #[serde(rename = "deleted")]
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum CompactionChangeAction {
    #[serde(rename = "update")]
    Update,
    #[serde(rename = "create")]
    Create,
    #[serde(rename = "cancel")]
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum CompactionResultStatus {
    #[serde(rename = "planned")]
    Planned,
    #[serde(rename = "proposed")]
    Proposed,
    #[serde(rename = "applied")]
    Applied,
    #[serde(rename = "already_compacted")]
    AlreadyCompacted,
    #[serde(rename = "abandoned")]
    Abandoned,
    #[serde(rename = "nothing_to_compact")]
    NothingToCompact,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum ProposalEventStatus {
    #[serde(rename = "on_schedule")]
    OnSchedule,
    #[serde(rename = "adjusted")]
    Adjusted,
    #[serde(rename = "new")]
    New,
    #[serde(rename = "cancelled")]
    Cancelled,
    #[serde(rename = "merged")]
    Merged,
    #[serde(rename = "planned")]
    Planned,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum ProposalEventDecidedBy {
    #[serde(rename = "claude")]
    Claude,
    #[serde(rename = "user")]
    User,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum ProposalNoteUse {
    #[serde(rename = "edge")]
    Edge,
    #[serde(rename = "annotates")]
    Annotates,
    #[serde(rename = "ignored")]
    Ignored,
    #[serde(rename = "unused")]
    Unused,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum ProposalBy {
    #[serde(rename = "claude")]
    Claude,
    #[serde(rename = "user")]
    User,
    #[serde(rename = "server")]
    Server,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum NoteEditUse {
    #[serde(rename = "annotate")]
    Annotate,
    #[serde(rename = "ignore")]
    Ignore,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum ProposalUpdateClearFields {
    #[serde(rename = "description")]
    Description,
    #[serde(rename = "location")]
    Location,
    #[serde(rename = "priority")]
    Priority,
    #[serde(rename = "facts")]
    Facts,
    #[serde(rename = "judgments")]
    Judgments,
    #[serde(rename = "goals")]
    Goals,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum ProposalResultStatus {
    #[serde(rename = "applied")]
    Applied,
    #[serde(rename = "rechecked")]
    Rechecked,
    #[serde(rename = "needs_claude")]
    NeedsClaude,
    #[serde(rename = "rebuilt")]
    Rebuilt,
    #[serde(rename = "abandoned")]
    Abandoned,
}

/// The open proposal, for `get_compaction_status`.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ProposalSummary {
    pub id: String,
    pub revision: i64,
    pub state: ProposalSummaryState,
    pub window_start: DateTimeText,
    pub through: DateTimeText,
    /// Where its layer ends: `through`, or later where the last decided
    /// event going on at `through` ends.
    pub layer_end: DateTimeText,
    pub open_feedback: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct CompactionStatus {
    pub last_compaction: Option<DateTimeText>,
    pub latest_compacted_note: Option<NotedTime>,
    pub judgments_pending: Option<String>,
    pub proposal: Option<ProposalSummary>,
}

/// An addition the user settled, as a proposal shows it: its `id`, or
/// `None` if they dropped it.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct AdditionSettled {
    pub r#ref: String,
    pub r#use: AdditionSettledUse,
    pub id: Option<String>,
}

/// An action an event can be given (its groups left out).
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ContextAction {
    pub id: String,
    pub name: String,
    pub note: Option<String>,
}

/// One of several days compacted together.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ContextDay {
    pub label: String,
    pub compaction_window_start: DateTimeText,
    pub day_end: DateTimeText,
    pub note_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ContextEvent {
    pub id: String,
    #[schema(required)]
    pub summary: Option<String>,
    pub start: DateTimeText,
    pub end: DateTimeText,
    pub description: Option<String>,
    pub action_ids: Option<Vec<ActionShare>>,
    pub action_names: Option<Vec<String>>,
    pub suggested_action_ids: Option<Vec<String>>,
    pub priority: Option<i64>,
    pub facts: Option<PublicFacts>,
    pub history_until: Option<DateTimeText>,
    /// Settled by an earlier compaction, and offered again for a historical note
    /// written for a time it covers: its actions, facts, goals, summary
    /// and notes can change, but not its times.
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub revisited: bool,
}

/// An open goal (inactive or active), or one closed (done, missed or
/// obsolete) since the earliest event offered started, at `closed_at`.
/// An event can be tagged with it when it clearly matches its attribution
/// hints, or with none its title and path -- a closed one only if the
/// event started before it closed. `path` is its parents' titles,
/// outermost first; `with_ids` the people it's done with and `for_ids`
/// those it's done for. `due_in_window` says an open one's deadline fell
/// inside the window (its start to now): one to propose missed
/// (`goal_changes`) unless a note or event shows it done.
/// `closed_in_window` says a closed one was closed inside the window --
/// the user marked it done as they finished, most likely -- so the work
/// on it is among the window's events: find them and tag them with it.
/// Those flagged come first. One whose id
/// is "<habit id>_<a date>" is a habit's goal for the period starting
/// then (a day, a week, a month, a quarter or a year, due at its end): tag every event that
/// works toward it, done or not, and settle it as any other -- the server
/// makes the next period's, or tries a missed one again for it.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ContextGoal {
    pub id: String,
    pub title: Option<String>,
    pub path: Vec<String>,
    pub status: Option<GoalStatus>,
    pub deadline: Option<String>,
    pub attribution_hints: Option<String>,
    pub with_ids: Option<Vec<crate::attendees::Named>>,
    pub for_ids: Option<Vec<crate::attendees::Named>>,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub due_in_window: bool,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<DateTimeText>,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closed_in_window: bool,
}

/// A change to a goal there is, from what the notes say or a deadline
/// that passed in the window: `goal_id` (from prepare_compaction's
/// `goals`) becomes `status` at `at` (a time in the window; the
/// proposal's `through` if left out), from `note_ids`. With
/// `retry_deadline` (status missed only) the goal is missed and tried
/// again by then: its history gains missed (the deadline it missed) then
/// its prior status (the new one), both at `at`, and it stays open --
/// never Claude's to propose; the user picks it in review. Applied when
/// the proposal is, each as one update of the goal; the user settles each
/// in review first.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
#[schema(deny_unknown)]
pub struct GoalChange {
    pub goal_id: String,
    pub status: GoalChangeStatus,
    pub at: Option<DateTimeText>,
    pub note_ids: Option<Vec<String>>,
    pub retry_deadline: Option<String>,
}

/// A goal change as a proposal makes it when applied: the goal's `title`
/// and `path` now, its new `status`, when (`at`), the notes it came from,
/// `retry_deadline` if it's missed and tried again (`retry_fit`, if the
/// user chose how that's made to fit), and who decided it (`claude`, or
/// `user` once they changed it).
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ProposalGoalChange {
    pub goal_id: String,
    pub title: Option<String>,
    pub path: Vec<String>,
    pub status: GoalStatus,
    pub at: DateTimeText,
    #[schema(optional)]
    #[serde(default)]
    pub note_ids: Vec<String>,
    pub retry_deadline: Option<String>,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_fit: Option<RetryFit>,
    pub decided_by: ProposalEventDecidedBy,
}

/// The user's say on a goal change (by its goal's id): `apply` it now
/// (as update_goals would, with the change's `at` as the history time;
/// refused as it would refuse it), `drop` it (the goal is left alone), or
/// `change` it -- their `status`, `at` and `retry_deadline` over Claude's,
/// kept in the proposal; a `change` of a goal the proposal doesn't change
/// adds one (then with a status). Any of the three may give `status`,
/// `at` and `retry_deadline` over the proposal's. `retry_fit`, with a
/// `retry_deadline`, says how a new deadline after a parent's is made to
/// fit; without one, that's refused.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct GoalChangeChoice {
    pub goal_id: String,
    pub r#use: GoalChangeUse,
    pub status: Option<GoalChangeStatus>,
    pub at: Option<DateTimeText>,
    pub retry_deadline: Option<String>,
    pub retry_fit: Option<RetryFit>,
}

/// A goal change the user settled, as a proposal shows it: applied,
/// dropped, or changed to their `status`, `at`, `retry_deadline` and
/// `retry_fit`.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct GoalChangeSettled {
    pub goal_id: String,
    pub r#use: GoalChangeUse,
    pub status: Option<GoalStatus>,
    pub at: Option<DateTimeText>,
    pub retry_deadline: Option<String>,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_fit: Option<RetryFit>,
}

/// The user's answer for an event the proposal's layer covers (a
/// `covered_by` event): whether it counts against follow-through, as a
/// cancel says. It cancels nothing, and applies only while the layer
/// covers the event; for one it doesn't cover, it does nothing, but is
/// kept.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
#[schema(deny_unknown)]
pub struct FollowThroughAnswer {
    pub event_id: String,
    pub counts_against_follow_through: bool,
}

/// A calendar write made while a proposal was open that the layer bears
/// on: to an event the layer `cut` or `covered`, or into time it `freed`
/// (where a decided event ends earlier than planned, say). The event as
/// it is now (as written, if it's gone), and the calendar event it will
/// overlap once the layer is gone, if any (for `freed`, the event whose
/// planned time comes back).
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct CalendarEdit {
    pub event_id: String,
    pub summary: Option<String>,
    pub start: DateTimeText,
    pub end: DateTimeText,
    pub kind: CalendarEditKind,
    pub overlaps: Option<CalendarEditOverlap>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub enum CalendarEditKind {
    Cut,
    Covered,
    Freed,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct CalendarEditOverlap {
    pub event_id: String,
    pub summary: Option<String>,
    pub start: DateTimeText,
    pub end: DateTimeText,
}

/// What the user says of a trait example a proposal makes (by its id):
/// `drop` it, or `change` it -- their fields over Claude's, and those in
/// clear_fields blanked -- kept in the proposal. A `change` with an id the
/// proposal doesn't have adds an example of their own (then with every
/// field create_trait_example needs).
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
#[schema(deny_unknown)]
pub struct TraitExampleChoice {
    pub id: String,
    pub r#use: TraitExampleUse,
    pub trait_id: Option<String>,
    pub when: Option<String>,
    pub person_id: Option<String>,
    pub who: Option<String>,
    pub what: Option<String>,
    pub why: Option<String>,
    pub event_id: Option<String>,
    pub clear_fields: Option<Vec<trait_examples::ClearableField>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Schema)]
pub enum TraitExampleUse {
    #[serde(rename = "drop")]
    Drop,
    #[serde(rename = "change")]
    Change,
}

/// A trait example the user settled, as a proposal shows it: dropped, or
/// changed (the fields they gave, and those they cleared).
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct TraitExampleSettled {
    pub id: String,
    pub r#use: TraitExampleUse,
    pub trait_id: Option<String>,
    pub when: Option<String>,
    pub person_id: Option<String>,
    pub who: Option<String>,
    pub what: Option<String>,
    pub why: Option<String>,
    pub event_id: Option<String>,
    #[schema(optional)]
    #[serde(default)]
    pub clear_fields: Vec<String>,
}

/// A trait example as a proposal makes it when applied: its fields as
/// create_trait_example takes them (`event_id` an event's id, or a new
/// event's key), its trait's name and the person's (`trait_name`,
/// `person_name`), and who decided it (`claude`, or `user` once they
/// changed it).
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ProposalTraitExample {
    pub id: String,
    pub trait_id: Option<String>,
    pub when: Option<String>,
    pub person_id: Option<String>,
    pub who: Option<String>,
    pub what: Option<String>,
    pub why: Option<String>,
    pub event_id: Option<String>,
    pub trait_name: Option<String>,
    pub person_name: Option<String>,
    pub decided_by: ProposalEventDecidedBy,
}

/// An active trait, as compaction is told of it: what a trait example
/// (compact_notes' trait_examples) can be of.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ContextTrait {
    pub id: String,
    pub name: Option<String>,
    pub definition: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ContextLocation {
    pub id: String,
    pub name: String,
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ContextNote {
    pub id: String,
    pub timestamp: DateTimeText,
    #[schema(required)]
    pub description: Option<String>,
    pub candidates: Vec<String>,
}

/// Someone events can be with or for, and each of their trait facts
/// (`facts`: those of the traits that apply to them) with their summary,
/// if they have one.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ContextPerson {
    pub id: String,
    pub name: String,
    pub context: Option<String>,
    pub facts: Option<Vec<ContextPersonFact>>,
}

/// A circle, to name in facts' with_ids and for_ids: a plain one (kind
/// "circle") for its members (member_ids, but those an except leaves
/// out), a community for itself -- with its trait facts, kept as a
/// person's (see ContextPerson).
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ContextCircle {
    pub id: String,
    pub name: String,
    pub kind: crate::stores::people::CircleKind,
    pub member_ids: Vec<String>,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<Vec<ContextPersonFact>>,
}

/// One of a person's trait facts ("<trait id>/<fact id>", described in
/// `trait_facts`), and their summary of it, if they have one. Where they
/// have prompts of their own for it, the prompts it's kept by for them --
/// to follow in place of the trait's -- each with where it came from
/// ("the trait's", "their own", or "the trait's, plus theirs").
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ContextPersonFact {
    pub fact: String,
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_prompt_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_prompt_from: Option<String>,
}

/// A trait fact, described once: what its summary of each person keeps
/// (`summary_prompt`), and what's worth logging when it changes
/// (`log_prompt`).
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ContextTraitFact {
    pub fact: String,
    pub trait_name: Option<String>,
    pub name: Option<String>,
    pub summary_prompt: Option<String>,
    pub log_prompt: Option<String>,
}

/// A trait fact's summary of a person, rewritten whole: a
/// `fact_summaries` entry of compact_notes.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
#[schema(deny_unknown)]
pub struct FactSummary {
    pub person_id: String,
    pub fact: String,
    pub summary: String,
}

/// A trait fact's summary a proposal rewrites, and the person's summary
/// of it as it is now (`previous`), to compare.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ProposedSummary {
    pub person_id: String,
    pub fact: String,
    pub summary: String,
    pub previous: Option<String>,
}

/// A note for Claude on a proposal: the user's, or the server's when it
/// needs Claude (a revision that no longer plans).
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct Feedback {
    pub id: String,
    pub seq: i64,
    pub text: String,
    pub event_id: Option<String>,
    pub note_id: Option<String>,
    pub at: Option<DateTimeText>,
    #[schema(default = "\"user\"")]
    pub by: FeedbackBy,
    pub created: DateTimeText,
    #[schema(default = "\"open\"")]
    pub status: FeedbackStatus,
    pub reply: Option<String>,
    pub answered_in: Option<i64>,
    pub superseded_by: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct PreviousNote {
    pub timestamp: DateTimeText,
    #[schema(required)]
    pub description: Option<String>,
}

/// The open proposal, as `prepare_compaction` hands it to Claude to
/// revise or extend: its own decisions, to send again, and what the
/// user said.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ProposalContext {
    pub id: String,
    pub revision: i64,
    pub state: ProposalSummaryState,
    pub user_seq: i64,
    /// How far it runs, and where its layer ends: `through`, or later
    /// where the last decided event going on at `through` ends.
    pub through: DateTimeText,
    pub layer_end: DateTimeText,
    /// The time it was asked to run to (compact_notes' `through`), when
    /// not now: your revisions run to it, unless you give a later one.
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_through: Option<DateTimeText>,
    #[schema(optional)]
    #[serde(default)]
    pub updates: Vec<Map<String, Value>>,
    #[schema(optional)]
    #[serde(default)]
    pub creates: Vec<Map<String, Value>>,
    #[schema(optional)]
    #[serde(default)]
    pub cancels: Vec<Map<String, Value>>,
    #[schema(optional)]
    #[serde(default)]
    pub ignore_notes: Vec<String>,
    #[schema(optional)]
    #[serde(default)]
    pub annotate_notes: Vec<Map<String, Value>>,
    #[schema(optional)]
    #[serde(default)]
    pub new_actions: Vec<Map<String, Value>>,
    #[schema(optional)]
    #[serde(default)]
    pub new_people: Vec<Map<String, Value>>,
    #[schema(optional)]
    #[serde(default)]
    pub new_locations: Vec<Map<String, Value>>,
    #[schema(optional)]
    #[serde(default)]
    pub new_goals: Vec<Map<String, Value>>,
    #[schema(optional)]
    #[serde(default)]
    pub settled_additions: Vec<AdditionSettled>,
    #[schema(optional)]
    #[serde(default)]
    pub user_edits: Vec<UserEdit>,
    #[schema(optional)]
    #[serde(default)]
    pub feedback: Vec<Feedback>,
    pub recap: Option<Recap>,
    #[schema(optional)]
    #[serde(default)]
    pub fact_summaries: Vec<FactSummary>,
    #[schema(optional)]
    #[serde(default)]
    pub goal_changes: Vec<Map<String, Value>>,
    #[schema(optional)]
    #[serde(default)]
    pub settled_goal_changes: Vec<GoalChangeSettled>,
    /// Your trait examples, each with its id: send them again (less
    /// those the user settled -- settled_trait_examples).
    #[schema(optional)]
    #[serde(default)]
    pub trait_examples: Vec<TraitExample>,
    #[schema(optional)]
    #[serde(default)]
    pub settled_trait_examples: Vec<TraitExampleSettled>,
}

/// Claude's account of a revision, for the user reviewing it in the
/// app: a short `overview`, then each thing it `did` -- what it decided,
/// and from which notes -- and each thing it's `unsure` of, saying what
/// it assumed (empty if nothing: say so by sending it empty). One point
/// each, citing the events and notes it's about. Written afresh for every
/// revision: the proposal as it now stands, not what changed.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct Recap {
    pub overview: String,
    pub did: Vec<RecapPoint>,
    pub unsure: Vec<RecapPoint>,
}

/// One point of Claude's recap: `text` in Markdown (bold, italics,
/// code, bullet and numbered lists -- no headings, tables or images), and
/// the events (`event_ids`: ids, keys, or a create's `ref` from the same
/// call), notes (`note_ids`) and goal changes (`goal_ids`: goals the
/// call's `goal_changes` change) it's about, for the user to go to.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct RecapPoint {
    pub text: String,
    #[schema(optional)]
    #[serde(default)]
    pub event_ids: Vec<String>,
    #[schema(optional)]
    #[serde(default)]
    pub note_ids: Vec<String>,
    #[schema(optional)]
    #[serde(default)]
    pub goal_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct Timeline {
    pub notes: Vec<TimelineNote>,
    pub events: Vec<TimelineEvent>,
    pub now: Option<DateTimeText>,
    pub last_compaction: Option<DateTimeText>,
    #[schema(default = "true")]
    pub decided: bool,
    #[schema(default = "\"\"")]
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct TimelineEvent {
    pub summary: String,
    pub status: TimelineEventStatus,
    pub event_id: Option<String>,
    pub start: Option<DateTimeText>,
    pub end: Option<DateTimeText>,
    pub planned_start: Option<DateTimeText>,
    pub planned_end: Option<DateTimeText>,
    pub start_note: Option<String>,
    pub end_note: Option<String>,
    pub merged_into: Option<String>,
    #[schema(optional)]
    #[serde(default)]
    pub actions: Vec<String>,
    #[schema(optional)]
    #[serde(default)]
    pub new_actions: Vec<String>,
    #[schema(optional)]
    #[serde(default)]
    pub facts: Vec<String>,
    #[schema(default = "false")]
    pub new_facts: bool,
    #[schema(optional)]
    #[serde(default)]
    pub missing: Vec<TimelineEventMissing>,
    #[schema(optional)]
    #[serde(default)]
    pub follow_through: Vec<String>,
    /// For an event no decision changed that a decided event ran over:
    /// the id (or key) of the one that cut it short (or split it -- a later
    /// piece of it is `new`), or covered it whole (it's `cancelled`), and
    /// that event's summary.
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_by: Option<String>,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_by_summary: Option<String>,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered_by: Option<String>,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered_by_summary: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct TimelineNote {
    pub id: String,
    pub time: DateTimeText,
    pub text: Option<String>,
    #[schema(optional)]
    #[serde(default)]
    pub anchors: Vec<String>,
    pub annotates: Option<String>,
    #[schema(default = "false")]
    pub ignored: bool,
    #[schema(default = "false")]
    pub compacted: bool,
}

/// One of the user's edits to a proposal, as `amend_proposal` made it.
/// Kept for the whole proposal, in the order made (`seq`).
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct UserEdit {
    pub id: String,
    pub seq: i64,
    #[schema(required)]
    pub event_id: Option<String>,
    pub edit: Map<String, Value>,
    #[schema(default = "\"active\"")]
    pub status: UserEditStatus,
    pub created: DateTimeText,
    pub base_revision: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct CompactionContext {
    pub notes: Vec<ContextNote>,
    pub events: Vec<ContextEvent>,
    pub now: Option<DateTimeText>,
    pub day_end: Option<DateTimeText>,
    #[schema(default = "0")]
    pub remaining_note_count: i64,
    pub days: Option<Vec<ContextDay>>,
    pub open_compaction: Option<String>,
    pub judgments_pending: Option<String>,
    pub compaction_window_start: Option<DateTimeText>,
    pub timeline: Option<Timeline>,
    pub actions: Option<Vec<ContextAction>>,
    pub people: Option<Vec<ContextPerson>>,
    pub circles: Option<Vec<ContextCircle>>,
    pub locations: Option<Vec<ContextLocation>>,
    pub goals: Option<Vec<ContextGoal>>,
    pub previous_note: Option<PreviousNote>,
    pub proposal: Option<ProposalContext>,
    pub trait_facts: Option<Vec<ContextTraitFact>>,
    pub traits: Option<Vec<ContextTrait>>,
    #[schema(default = "\"`timeline` shows the notes beside the planned events -- for every day of notes up to now, each under a heading with its date (`days` lists them when there's more than one). Each day is compacted on its own, but you decide them all in one list. Compare them and decide, event by event, what the notes show happened differently -- then call compact_notes with them, as `updates`, `creates` and `cancels`. SILENCE MEANS ON SCHEDULE: any past event you don't mention is recorded exactly as planned, so only mention the events the notes contradict. Notes are sparse -- the user doesn't note every event, so a missing start or end note never means an event didn't happen or ran into its neighbor. READ EACH NOTE'S TENSE to tell which edge it marks. NOTES ARE WRITTEN AFTER THE FACT: the user notes what they did once it's done, so read a note as marking the END of what it names unless it clearly says something is starting -- there are three cases. (1) END, the default: a note in the past tense ('finished the report', 'had lunch', 'done with email', 'went for a walk', 'ate the bagel and walked to the gym'), and equally one in the present tense ('back home', 'email is done', 'the report is in'), a bare one ('email', 'lunch') or one whose tense is ambiguous, says what it names ALREADY HAPPENED: it marks the END of that event -- it ran up to the note's time, never from it. Make it that event's end_note -- an update's, or a create's when it wasn't planned (its start is then the note before it, or an explicit time) -- and never the start_note of an event doing what it names: 'ate the bagel and walked to the gym' at 8:32 ends a walk that ran up to 8:32; it doesn't start one at 8:32; 'lunch' at 12:40 ends lunch at 12:40. It may also be the start_note of whatever came next (the workout at the gym), but only alongside the end_note of what it names, which keeps its text. A past-tense note that gives an earlier time ('left for lunch around 11:30, back now') sets both edges from what it says. (2) ONGOING: a note in the progressive ('working on Time Tracker', 'still debugging the sync', 'reading in the park') says the user WAS ALREADY doing it before the note, and means to keep on: it marks NEITHER edge -- it falls within that event, which began before the note (at its planned start, or at the note before when it wasn't planned) and runs on past it (to its planned end, or to the next note that ends or replaces it, or still going at `now`). Add the note's text to that event; don't make it a start_note or an end_note: 'working on Time Tracker' at 15:00 is a Time Tracker session already under way at 15:00 -- an unplanned one is a create starting at the note before (or an explicit time) and ending at the next note that moves on to something else, or at `now` when nothing has yet. (3) START, only when the note says so: a note in the future tense ('going to the gym', 'will start the report', 'about to eat', 'off to lunch') or one that explicitly says it's beginning something ('starting email', 'heading out to', 'left for a walk', 'just started the report') marks a START -- 'starting' is progressive in form, but it names the beginning outright. Never read a note as starting the event it names unless it says so like this. Ask the user only when the timing makes the default reading impossible (an end before the event could have begun), never just because a note's tense is unclear. USING THE TIME TRACKER IS AN ACTIVITY TOO: a note about the user's own time tracking ('compacted calendar', 'reviewed the proposal', 'planned tomorrow', 'caught up on notes') is read like any other note, by the rules above -- it marks the end of time spent doing that, an update's or a create's end_note (an unplanned create starting at the note before, or an explicit time) -- never ignored as administrative or as being about the app. `updates` {event_id}: it happened; each edge stays as planned unless you move it -- {start_note}/{end_note} (a note id) sets that edge to the note's time and links the note to it, {start}/{end} sets an explicit time (add the note too when it gives a time relative to itself, e.g. 'leaving 15 minutes early'). An update also takes {summary} to rename an event and {annotate} to add text to its description. `creates` {summary, a start and an end (a time or note each), action_ids?, facts?}: something unplanned happened. `cancels` {event_id, counts_against_follow_through}: it didn't happen -- true if the user dropped it (skipped it, didn't get to it: it counts against the follow-through of whoever it was planned with), false if the plan changed for another reason (someone else called it off, it moved elsewhere). An event goes in only one of the lists. When the user tells you they don't remember where one event ended and the next began, grow one with an update (renamed after both) and cancel the other, not counting it -- only then, never just because the notes are sparse. NOTHING IS MOVED TO MAKE ROOM: every event you update or create must end after it starts and must not overlap any other event in `events` -- past or still to come, the others you change included. When a moved edge runs into a neighbor, move, shorten or cancel the neighbor in the same call (an overrun usually delays or shortens the next event; ask the user if the notes don't say which gives way). A call that breaks this changes nothing, and lists every problem and the day as it would leave it, so fix them all at once. Every note has its text added to the description of an event: one you use as an end_note to the event it ends, else one used as a start_note to the event it starts, and any other to the event it falls within; list any that shouldn't be in `ignore_notes` (an edge note there still sets its edge; a note is ignored only when it names nothing the user did -- one about the time tracker itself is not one of these), and any that belong with another event in `annotate_notes` ({note_id, event_id} -- an event's id, or a create's `key` from the open proposal; for a new create, put the text in its `annotate`). Use only note ids from `notes` (only this round's -- a longer backlog than this takes another round, see `remaining_note_count`) and event ids from `events`. `events` may start with one that ended just before `compaction_window_start` (usually last night's sleep); if a note shows it actually ran later -- the user slept in -- move its end with an update, and say when whatever it now overlaps happened. An event with `history_until` was settled by an earlier compaction up to then -- usually one still going on when it ran: its start, and its lasting until then, are fact, so keep its start, end it no earlier (it may well have run later), and don't cancel it; compact_notes refuses otherwise. HISTORICAL NOTES: a note written for a time before the last compaction -- before `compaction_window_start` -- revisits the settled event it falls within: that event is in `events` with `revisited` true, and the timeline shows it first, under its date, marked revisited. Its notes can change what happened at it, as for any past event -- its actions, facts (who, where, the notes on each person), goals and summary, the note's text added to it, and the trait facts it shows (`fact_summaries`, logged on it) -- but never when: keep its start and end, don't cancel or merge it, and don't use a historical note as a start_note or end_note; compact_notes refuses otherwise. Silence still means as it was: a revisited event you don't update just has the note's text added. Its judgments are made again once the proposal is applied. Likewise, what's still going on now is recorded up to now, and the next compaction says where it ended. Each round starts where the last one stopped, at `compaction_window_start`, and runs to `now`, however much of a day that is: when the last one ran in the evening, notes written during the planned night mean the user stayed up -- move the night's start (bedtime) to when they went to bed. `previous_note`, if there is one, is the last note an earlier compaction already used, however long ago -- context only (it can't be used as a start_note/end_note or ignored): e.g. if it said 'starting the report' shortly before `compaction_window_start`, the report was already under way as this window began, and the first note may well be its end; the longer before the window it was written, the less it says about how the window began. The timeline shows it too (✓), and when the last compaction ran, both as context. COMPACTION RECORDS THE PAST: `events` runs on a little past `now` (to `day_end`), but `timeline` stops at `now`, except for later events near a note (one may be what a note starts early) and, once proposed, later events the plan changes. An update that moves a future event reschedules it -- for 'move lunch later and adjust the afternoon': move each event it now runs into too, in the same call. A night's sleep is an event like any other: moving its start moves bedtime (an earlier one needs whatever runs past it shortened or cancelled in the same call), and its end is the wake-up time. A note that marks waking up (early or late) is that night's end_note; a note in the night that doesn't end it ('can't sleep') is just added to it. If the user slept in, the morning events the night now runs over -- past or still to come, even past this round's now -- have to be moved, shortened or cancelled in the same call. Cancel a night only if the user didn't sleep. COMPACTION ESTABLISHES THE FACTS of every past event, which traits are judged from later -- so for each past event in the timeline, settle: what the user was doing (its ACTIONS), where it was, who was there with them, who it was for, and a note on each person who was there. Settle them from the notes, the title and the description; don't ask the user what the notes already say, and leave out what doesn't apply (a solo event has no `with_ids`). ACTIONS: each event's `action_ids` are what the user was doing, each a verb from `actions` (\\\"play guitar\\\", \\\"eat a meal\\\"); an event can have several, the first setting its color. Each is an id -- an even part of the remaining time, what the minutes and percents leave -- or {action_id, minutes?, percent?, remaining?} when the notes say how long it took (remaining: true for its part of the remaining time as well). For every past event with `suggested_action_ids`, add an update {event_id, action_ids} applying them unless the notes say otherwise; give a create its action_ids too. When no action fits, add one (see NEW below) rather than force a poor match. An update without action_ids keeps them, and [] clears them. In the timeline, ◆ marks an action an event already has and ◇ one it's being given (or, before deciding, one suggested). FACTS: add `facts` to the event's update (or create): location_ids (from `locations` -- usually one; several when it moved between places; see WHERE below), with_ids (people from `people` who were there; never \\\"self\\\" -- the user is at every event), for_ids (people it was done for who weren't there: preparing a gift or a plan -- then they're not in with_ids) -- either can name a circle from `circles` too: a plain one (kind circle) stands for its members, so name it when the group was there, as {circle_id, except: [the person ids of any of it who weren't]} if some weren't; a community stands for itself, so name it when the user was at the group's own thing (a social, a meetup), and list the people they actually spent time with there too; a community has trait facts of its own (its `facts` in `circles`), kept, logged and summarized exactly as a person's -- and notes: {person id: a subjective line on how it was for them} for each person who was there, \\\"self\\\" for the user -- whatever the notes say that might help judge it later (they were tired, it was their idea, we laughed a lot) -- and commute: true for getting from one place to another (an event with a commute action: one `actions` lists with `commute` true; an action without it isn't one), which takes no location_ids. When the notes say how long a place or person took of the event, give {location_id or person_id, minutes?, percent?, remaining?} in place of the id: minutes (a fixed share), percent (of what the minutes leave), and remaining: true for the rest too; one given as an id takes the remaining time (each person all of it, the places an even part each). The notes aren't judgments: you don't know the traits, so just record what happened. WHERE: keep the location an event already has in the plan (its `facts`) unless the events and notes around it clearly show the user was somewhere else. An event without one is where the previous event was -- the user stays put -- unless there's evidence they moved in between: the previous event, or one between, is a commute (a commute action, or the commute fact); the notes clearly put them somewhere other than planned ('stopped by the office', 'ended up at Sam's'); or the event clearly matches another location's hint (a 'gym workout' when a location's hint is the gym) -- then say in `unsure` that no commute was recorded. After a commute they're somewhere other than before it: tell where from the location of the event after it (that one event only), or else from the locations' hints. Facts replace an event's facts whole, so an event that has some (`facts`) keeps them unless you send new ones. In the timeline, ▸ marks facts an event has and ▹ ones it's being given. Once proposed, ⚠ marks a past event still missing its action or location (listed again under `Missing:` at the end of the day): settle it from the notes and propose again, or, if they don't say, ask the user -- or, with no one to ask (a scheduled run), leave it for the user to settle in review. TRAIT FACTS: each person in `people` -- \\\"self\\\", the user, too -- lists their trait facts (`facts`: each \\\"<trait id>/<fact id>\\\", with their summary of it if they have one), each described once in `trait_facts`: what its summary of a person keeps (`summary_prompt`) and what's worth logging when it changes (`log_prompt`). Keep them current for the people each past event was with or for, and for the user: when an event's notes show something new or changed about one of a person's facts, rewrite their whole summary of it -- what it said before, changed as the notes show, as its summary_prompt asks -- in compact_notes' `fact_summaries` ({person_id, fact, summary}), and say what changed, as its log_prompt asks, in the `logs` of that event's facts ({person id: {\\\"<trait id>/<fact id>\\\": a log of at most 500 characters}}). NOT EVERY FACT IS NOTED ON EVERY EVENT: most events say nothing new about most of a person's facts, so change a fact only when the notes have something relevant to it, and never fill a summary out with what the notes don't say. A summary is changed only beside a log of the change on the event (or events) whose notes showed it, and a log only beside the summary it rewrote: give each summary once, as it stands after all of the proposal's events. A person's fact may have prompts of their own: then their entry in `facts` gives the `summary_prompt` and `log_prompt` it's kept by for them, each with where it came from (`summary_prompt_from`, `log_prompt_from`: \\\"their own\\\", or \\\"the trait's, plus theirs\\\") -- follow the prompts given for that person, not the trait's. A summary that doesn't fit its prompt (one changed since it was written) is rewritten whole, to fit, the next time an event is with or for them, logged on that event like any change. A person added with new_people can have facts too, by their ref. With a proposal open, send `proposal.fact_summaries` again with your other decisions, changed as the notes and the feedback say. The user reviews them with the rest. PEOPLE IN PASSING: a note can say the user thought of someone, or did something for them, while doing something else ('thought of Sam on the ride', 'texted Sam from the bus', 'on the walk, worked out what to get Sam'). Record it on the event the note falls within: give it an action for what the user did -- whichever of `actions` fits (thinking of someone, messaging them, planning a gift), or a NEW one -- and the person in its for_ids, each as {action_id or person_id, minutes} with minutes you estimate from the note and what was going on: a passing thought a minute or two, a while spent on it more. The event's other actions keep the rest of it (given as ids, they take the remaining time), so send them with the new one, and its other facts with the person, since both are replaced whole. If the person was there, they're in with_ids already: add only the action. When nothing else was going on -- the note falls between events -- create a short event for it instead, as long as the note suggests, with that action and the person in for_ids (all of it). A note in the night that doesn't end it goes on the night the same way. Give each estimate a point in `unsure`, so the user can correct it in review. GOALS: `goals` lists the open goals (inactive or active), and those closed (done, missed or obsolete) since the earliest event here started, each with its `closed_at`; those closed or due in the window come first. TAGGING RECORDS TIME SPENT, NOT COMPLETION: tag a past event with a goal (its update's or create's `goals`: [{goal_id, minutes?, percent?}]) whenever the event was work on that goal -- it matches the goal's `attribution_hints`, or with none its title and `path`, from the event's summary or its notes -- whether or not the goal got finished there: a note saying the user worked on, got further with, or got stuck on what a goal names tags the event it falls within (or ends) with that goal, and the goal stays open. Don't guess, though: never use a goal that isn't listed, and leave an event untagged when nothing ties it to the goal. CLOSED IN THE WINDOW: a goal with `closed_in_window` was closed inside the window -- the user marked it done in the app as they finished, most likely, often right after a note about it -- so the work on it is almost always among the window's events: for each such goal, find the event (or events) that did it -- by its title and hints against the events' summaries and notes, and by when it closed (the event just before, usually) -- and tag them; if truly none matches, say so in `unsure`. The timeline lists each goal closed or due in the window under `Goals closed or due:` at its end, with the events tagged with it or `no event tagged`, and compact_notes warns of a closed one with none: look again before leaving it. A closed goal can be tagged only on events that started before its `closed_at` -- compact_notes refuses a tag on an event that started after. In the timeline, ⚑ marks a goal an event is tagged with already and ⚐ one it's being tagged with. A goal's `with_ids` are the people the user does it with: when you tag an event with it, those people were likely there too -- add them to the event's facts' with_ids unless the notes say otherwise (or put them in `unsure` when the notes don't say either way). Tag the most specific goal that fits -- a sub-goal (its `path` names its parents) rather than its parent. When only part of the event was for the goal, give minutes (a fixed share) or percent (of what the minutes leave), and remaining: true if it also takes the remaining time; with neither, it takes the remaining time (what the minutes and percents leave). An event can be for several goals. Goals replace an event's goals whole: an update without goals keeps them, and [] clears them. NEW GOALS: when a note says the user wants, means or plans to do something longer term ('I want to learn the ukulele', 'I should fix the fence this month'), that they told someone they'd do something ('told Sam I'd help him move', 'promised Mom I'd send the photos'), or that they mean to do something for someone, however small ('send Kopal a bread-bowl recipe'), propose a goal for it with compact_notes' `new_goals` -- each {ref (\\\"new:fix-fence\\\"), title, deadline?, description?, definition_of_done?, attribution_hints?, parent_id?, with_ids?, for_ids?} -- rather than create_goal: it's created when the plan is applied, so the user confirms it with it. MOST 'I want to' NOTES AREN'T GOALS: something the user wants to do for themselves may well be done right away ('want coffee', 'I'll finish the email') -- that's just what they did next, so leave it to the events. For the user alone, propose a goal only for an outcome that will take longer than the day, or that they've put off for later; not a passing thought, and not what someone else will do. FOR SOMEONE, IT'S A GOAL HOWEVER SMALL: a promise, an offer, a favor or a plan for a person counts whatever its size ('send Kopal a bread-bowl recipe', 'should get Sam that book', 'going to call Mom this week'), unless the window shows it done -- it's for that person (for_ids), or with them (with_ids) if they'll do it together. So does an idea of the user's for helping someone with a goal of theirs, or with something they're struggling with ('it'd be nice for him to build something with AI', 'could show Ana my budgeting sheet'): an inactive goal for or with that person. A friend's own goal with no idea of the user's attached ('Sam wants to run a marathon') isn't proposed. PREFIXED NOTES ARE DEFINITE GOALS: a note starting 'todo:', 'for <person>:', 'with <person>:' or 'idea for <person>:' is a goal, not a judgment call -- the person named goes in for_ids ('for', 'idea for') or with_ids ('with'), as a new_people ref if they aren't in `people` yet, and the rest of the note becomes the title, phrased as what the user will do ('for Kopal: bread bowl recipe' -> 'Send Kopal the bread-bowl recipe'; 'todo:' names no one). Unprefixed notes keep the cautious reading above. `goals` lists every open goal (inactive or active) and those closed lately: don't propose one that any of them already covers, under any wording -- when in doubt, mention the note in `unsure` instead; if it's a piece of one, give that goal as its parent_id. Its title is what the user will do -- an imperative verb phrase in the active voice, from their point of view ('Fix the fence', 'Send Mom the photos', 'Encourage Gary to make a project with AI', 'Learn the ukulele'), never a passive or a completed outcome ('Fence fixed', 'Photos sent to Mom', 'Gary encouraged to...'). Its description says where it came from and why: the note's date and what it said ('From a note on 14 Oct: \\\"promised Mom I'd send the wedding photos\\\"'), and the reason the notes give ('she asked at Sunday dinner') -- never a reason they don't give; it's what tells the user why the goal exists when it comes due weeks later. Its definition_of_done says how anyone would know it happened ('Mom has the photos', 'the fence stands straight'), left out when the title already says it. Both a sentence or two, no more. It's made inactive -- the user activates it as they review it. DEADLINES: every goal gets one, so it comes up when it's due -- the note's if it gives one ('by Friday'), else about a week after the note's day, and then say in `unsure` that the date was assumed. Never later than its parent's. Give it attribution_hints, so the events spent on it can be tagged with it later. Name the people it involves: with_ids for those the user means to do it with ('play tennis with Ana') and for_ids for those it's for who won't be part of doing it ('send Mom the photos', a promise to someone, a favor) -- never both for one person, and never \\\"self\\\"; a promise made to someone is for them unless they'll do it together. Use people's ids, or new_people refs for someone who isn't there yet. Say in `did` which note each new goal came from. GOAL CHANGES: `goals` are the goals as they stand (a closed one can't be changed), and compact_notes' `goal_changes` -- each {goal_id, status: done | missed | obsolete, at?, note_ids?, retry_deadline?} -- propose what the window changed about them, applied when the proposal is; the user settles each in review. When a note says a goal's outcome was reached ('sent Kopal the recipe', 'fence is fixed'), propose `done` at the note's time (`at`), citing the note (`note_ids`) -- and tag the event that note ends or falls within with the goal (see GOALS): it's the work that finished it, unless the note says the outcome was reached elsewhere or earlier; when a note says the user dropped it ('never mind the fence', 'not doing the marathon after all'), `obsolete`. TRIAGE: for every goal with `due_in_window` -- its deadline passed inside the window -- that no note or event shows done, propose `missed` at its deadline, and say in `unsure` that it may have been done without a note; never give a `retry_deadline` yourself -- whether to try again, and by when, is the user's to pick in review. Never change a goal the notes and the deadline say nothing about; never close a goal whose sub-goals are still open (`path` names each goal's parents) unless the notes settle them too, in the same call; and don't propose a change the user already settled (`proposal.settled_goal_changes`: applied, dropped or changed -- leave those out). `at` defaults to the proposal's `through`; a goal that isn't open, a time outside the window, or a change the goal rules refuse is refused, naming the goal. Cite each goal change in the recap with `goal_ids`. NEW actions, people and locations: when an event's action, a person or a place isn't in the lists, add it with compact_notes' new_actions, new_people or new_locations -- each with a `ref` starting \\\"new:\\\" (\\\"new:ukulele\\\") that your updates and creates use wherever its id would go -- rather than by separate tools: they're created when the plan is applied, so the user confirms them with it. A new action is a verb phrase, its status active (the user approves it with the plan); a new person needs a context when their name is taken; a new location needs a hint. Check the lists first: don't add one that's already there under another name. In a conversation, confirm with the user anything you couldn't settle from the notes -- who was there, where it was -- in a short list before proposing; with no one to ask, propose what the notes do say. The user confirms the whole proposal, in the app. In a conversation, after every compact_notes show the user the result's `timeline.text` verbatim in a code block (it's laid out narrow enough for a phone, so don't reformat or widen it -- it shows each event's actions and facts compactly, under it), then the new actions, people, locations and goals it adds, the goal changes it proposes, and the warnings. RECAP: every compact_notes call takes your `recap` of the proposal, which the user reads beside it in the app: a short `overview`; `did`, one point for each thing you decided (what, and from which notes); and `unsure`, one point for each thing you're not sure of, saying what you assumed and what would settle it (empty only if nothing is in doubt -- don't pad it). For every goal closed or due in the window (`Goals closed or due:` at the end of the timeline), one point: in `did`, the events you tagged with it, citing them, or in `unsure`, that none of the events was work on it. Each point is Markdown (bold, italics, code, bullet and numbered lists; no headings or tables), and cites the events (`event_ids`: ids, keys, or the `ref` you give a create), notes (`note_ids`) and goal changes (`goal_ids`) it's about, so the user can go straight to them. Don't restate the timeline: say what a reader couldn't see from it. Write it afresh for every revision, about the proposal as it then stands; feedback answers go in `replies`. PROPOSALS: compact_notes doesn't apply anything -- it writes a proposal (or a new revision of the open one) for the user to review in the app, where they confirm it, edit it, or leave you feedback. With a proposal open (`proposal`), every compact_notes call revises it: pass its proposal_id and the revision you started from, and send ALL your decisions again -- `proposal.updates`, `creates` and `cancels` are your current ones; keep each create's `key` so the user's edits of it follow it -- changed as the notes and the feedback say, planned to now (or to `proposal.requested_through`, when it has one: the time the user asked it to run to; give a later `through` only if they ask). The user's own edits (`proposal.user_edits`) are laid over yours by the server: never send them, and don't fight them -- that includes what they said a note is for (an edit with action `note`), and the additions they settled (`proposal.settled_additions`: created, found among those there, or dropped -- name each by its `id` from then on, or leave it out; send `proposal.new_actions`, `new_people`, `new_locations` and `new_goals` again for the rest), and the goal changes they settled (`proposal.settled_goal_changes`: applied, dropped or changed -- leave those out, and send `proposal.goal_changes` again for the rest). Answer every open feedback item (`proposal.feedback`, status open) in `replies`, saying what you changed, or asking what they meant if you can't tell; to change an event (or a note) the user edited, the feedback you answer has to be about that event (`event_id`) or note (`note_id`). Nothing is applied until the user confirms it, in the app (confirm_proposal isn't yours to call). If they ask you for changes, make them with compact_notes again, passing proposal_id and the revision you started from.\"")]
    pub instructions: String,
}

/// Something unplanned that happened: a `create` of compact_notes.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct CompactionCreate {
    pub summary: String,
    pub start: Option<DateTimeText>,
    pub end: Option<DateTimeText>,
    pub start_note: Option<String>,
    pub end_note: Option<String>,
    pub annotate: Option<String>,
    pub action_ids: Option<Vec<ActionShare>>,
    pub goals: Option<Vec<GoalShare>>,
    pub facts: Option<PublicFacts>,
    pub key: Option<String>,
    pub r#ref: Option<String>,
}

/// A planned event that happened: an `update` of compact_notes -- see
/// `NoteCompactor`'s instructions. Edges stay as planned unless moved, to
/// a time or to a note's.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct CompactionUpdate {
    pub event_id: String,
    pub summary: Option<String>,
    pub start: Option<DateTimeText>,
    pub end: Option<DateTimeText>,
    pub start_note: Option<String>,
    pub end_note: Option<String>,
    pub annotate: Option<String>,
    pub action_ids: Option<Vec<ActionShare>>,
    pub goals: Option<Vec<GoalShare>>,
    pub facts: Option<PublicFacts>,
}

/// Claude's answer to one feedback item: what it changed, or a question
/// back if it couldn't tell what was meant.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct FeedbackReply {
    pub feedback_id: String,
    pub reply: String,
}

/// An action to add: `ref` and `name`, and any of an action's other
/// fields (its status is active unless given: the user approves it with
/// the plan). id and label_id are assigned when it's created.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct NewAction {
    pub id: Option<String>,
    pub group_id: Option<String>,
    pub name: Option<String>,
    pub status: Option<NewActionStatus>,
    pub label_id: Option<String>,
    pub background_color: Option<String>,
    pub priority: Option<i64>,
    pub note: Option<String>,
    pub r#ref: String,
}

/// A location to add: `ref`, `name` and a `hint`. id is assigned when
/// it's created.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
#[schema(deny_unknown)]
pub struct NewLocation {
    pub id: Option<String>,
    pub name: Option<String>,
    pub hint: Option<String>,
    pub r#ref: String,
}

/// A person to add: `ref` and `name`, and any of a person's other
/// fields. id is assigned when they're created.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct NewPerson {
    pub id: Option<String>,
    pub name: Option<String>,
    pub context: Option<String>,
    pub status: Option<NewPersonStatus>,
    pub circles: Option<Vec<String>>,
    pub traits: Option<Map<String, Value>>,
    pub r#ref: String,
}

/// A goal to propose, from what the notes say the user means to do, told
/// someone they'd do, or means to do for someone (however small): `ref`,
/// a `title` -- what the user will do, in the active voice ('Fix the
/// fence', 'Send Mom the photos'; never 'Fence fixed') -- and any of a
/// goal's other fields (see get_goals). `description` says where it
/// came from (the note's date and words) and why, when the notes say
/// why; `definition_of_done` how anyone would know it happened. It's
/// inactive -- the user activates it as they review it. A `deadline` is
/// one the notes give, except that a goal with `with_ids` or `for_ids`
/// always has one (about a week after the note when the notes give none,
/// said to be assumed in the recap's `unsure`). `parent_id` is an open
/// goal's id; `with_ids` (the people the user means to do it with) and
/// `for_ids` (those it's for, who aren't part of doing it: a promise to
/// them, a favor) are people's ids or new_people refs. id is assigned
/// when it's created.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
#[schema(deny_unknown)]
pub struct NewGoal {
    pub title: Option<String>,
    pub parent_id: Option<String>,
    pub required: Option<bool>,
    pub priority: Option<i64>,
    pub expected_minutes: Option<i64>,
    pub deadline: Option<String>,
    pub description: Option<String>,
    pub definition_of_done: Option<String>,
    pub attribution_hints: Option<String>,
    pub with_ids: Option<Vec<crate::attendees::Named>>,
    pub for_ids: Option<Vec<crate::attendees::Named>>,
    pub r#ref: String,
}

/// A note to add to a particular event, rather than the one it falls
/// within: an `annotate_notes` entry of compact_notes.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct NoteAnnotation {
    pub note_id: String,
    pub event_id: String,
}

/// One calendar change a plan makes.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct CompactionChange {
    pub action: CompactionChangeAction,
    pub reason: String,
    pub event_id: Option<String>,
    pub key: Option<String>,
    pub before: Option<EventState>,
    pub after: Option<EventState>,
    /// Only on a change no decision made: the id (or key) of the decided
    /// event that cut, covered or split this one -- worked out again on
    /// every plan.
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implied_by: Option<String>,
}

/// The judgments one event calls for.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct EventJudgmentsDue {
    pub event_id: String,
    #[schema(required)]
    pub summary: Option<String>,
    pub start: DateTimeText,
    pub end: DateTimeText,
    pub people: IndexMap<String, Vec<String>>,
    pub current: Option<IndexMap<String, IndexMap<String, Map<String, Value>>>>,
}

/// An event's state as recorded in a plan (and in the journal):
/// the fields compaction reads or changes.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct EventState {
    pub summary: Option<String>,
    pub start: Option<DateTimeText>,
    pub end: Option<DateTimeText>,
    pub description: Option<String>,
    pub location: Option<String>,
    pub status: Option<String>,
    pub priority: Option<i64>,
    pub event_label_id: Option<String>,
    pub action_ids: Option<Vec<ActionShare>>,
    pub goals: Option<Vec<GoalShare>>,
    pub facts: Option<Map<String, Value>>,
}

/// A judgment part of a trait, given once for every judgment of it --
/// see `Judging.context`.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct JudgmentPart {
    pub key: String,
    pub trait_name: String,
    #[schema(required)]
    pub definition: Option<String>,
    pub engagement: String,
    pub rubric: String,
    pub ratings: IndexMap<String, String>,
    pub facts: Vec<String>,
}

/// The judgments a compaction calls for -- those not made yet, or all
/// of them when they're being redone -- each part, and each person's
/// history, given once.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct JudgmentsDue {
    pub compaction_id: String,
    pub events: Vec<EventJudgmentsDue>,
    pub parts: Vec<JudgmentPart>,
    pub history: IndexMap<String, PersonHistory>,
    #[schema(optional)]
    #[serde(default)]
    pub facts: IndexMap<String, IndexMap<String, String>>,
    #[schema(optional)]
    #[serde(default)]
    pub habit_notes: IndexMap<String, String>,
    /// The latest examples (at most 5) of each trait being judged, by
    /// trait id, most recent first.
    #[schema(optional)]
    #[serde(default)]
    pub examples: IndexMap<String, Vec<JudgedExample>>,
    #[schema(default = "\"JUDGE EACH ONE YOURSELF, without asking the user: they've already confirmed the facts, and the judgments are yours to make. `events` lists each event the compaction settled with facts, each person it was about, and the parts to judge for each of them (\\\"<trait id>/<part key>\\\"). Judge each event as the applied compaction's final timeline shows it -- its times, notes, actions and facts -- for that person alone, as it was for them. A part is in `parts` under \\\"<trait id>/<part key>@<person id>\\\" if there's one (that person's own), or else \\\"<trait id>/<part key>\\\": answer its rubric -- a \\\"with\\\" part for someone who was there, a \\\"for\\\" part for someone it was done for while they weren't -- from what the timeline, `facts` (each person's summaries of the trait facts its parts name -- \\\"fact:<id>\\\" -- as they are now, after the event) and `history` (what each person did and where over the days before) show, choosing one of its ratings (the number), with one succinct line of reasoning that names the fact it rests on. A habit of the user's (\\\"habit:<id>\\\") is judged like a person there, for how the event went as practice of that habit, its note in `habit_notes`. Where they don't say, rate what they do show rather than guess -- a judgment can be redone later. Record them all with record_judgments(compaction_id, judgments), each with request_id \\\"<event id>/<person id>/<trait id>/<part key>\\\"; the compaction isn't complete until every one is. `examples` gives the latest stories of each trait being judged done well -- {when, who, what, why}, most recent first: use them to calibrate what doing the trait well looks like (the top ratings are for events like them), never as facts about the event. Don't show the user the judgments unless they ask.\"")]
    pub instructions: String,
}

/// What one person did and where, over the days before a compaction.
/// A trait example as judging is shown it: when, who did it (the
/// person's name, or the words for someone not in People), what they did
/// and why it embodies the trait.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct JudgedExample {
    pub when: String,
    pub who: Option<String>,
    pub what: String,
    pub why: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct PersonHistory {
    pub days: i64,
    pub actions: IndexMap<String, i64>,
    pub locations: IndexMap<String, i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct CompactionResult {
    pub status: CompactionResultStatus,
    pub message: String,
    pub compaction_id: Option<String>,
    pub proposal_id: Option<String>,
    pub revision: Option<i64>,
    #[schema(default = "null")]
    pub changes: Vec<CompactionChange>,
    #[schema(default = "null")]
    pub warnings: Vec<String>,
    pub timeline: Option<Timeline>,
    pub additions: Option<IndexMap<String, Vec<Map<String, Value>>>>,
    pub judgments: Option<JudgmentsDue>,
}

/// One event as a revision leaves it.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ProposalEvent {
    pub id: String,
    #[schema(required)]
    pub summary: Option<String>,
    #[schema(required)]
    pub start: Option<DateTimeText>,
    #[schema(required)]
    pub end: Option<DateTimeText>,
    pub status: ProposalEventStatus,
    pub planned_start: Option<DateTimeText>,
    pub planned_end: Option<DateTimeText>,
    pub description: Option<String>,
    pub location: Option<String>,
    pub priority: Option<i64>,
    pub action_ids: Option<Vec<ActionShare>>,
    pub goals: Option<Vec<GoalShare>>,
    pub facts: Option<PublicFacts>,
    pub decided_by: Option<ProposalEventDecidedBy>,
    pub history_until: Option<DateTimeText>,
    pub counts_against_follow_through: Option<bool>,
    #[schema(optional)]
    #[serde(default)]
    pub follow_through: Vec<String>,
    /// Settled by an earlier compaction, and revisited for a historical note:
    /// only what happened at it changes, not when.
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub revisited: bool,
    /// For an event no decision changed that a decided event ran over:
    /// the id (or key) of the one that cut it short (or split it -- a later
    /// piece of it is `new`), or covered it whole (it's `cancelled`), and
    /// that event's summary.
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_by: Option<String>,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_by_summary: Option<String>,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered_by: Option<String>,
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered_by_summary: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ProposalNote {
    pub id: String,
    pub timestamp: DateTimeText,
    pub description: Option<String>,
    #[schema(default = "\"unused\"")]
    pub r#use: ProposalNoteUse,
    pub event_id: Option<String>,
    pub edge_of: Option<String>,
    pub decided_by: Option<ProposalEventDecidedBy>,
}

/// A proposal's current revision: the plan for compacting notes into
/// the calendar, for the user to review, edit and confirm.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct Proposal {
    pub id: String,
    pub revision: i64,
    pub state: ProposalSummaryState,
    pub window_start: DateTimeText,
    pub through: DateTimeText,
    /// Where its layer ends: `through`, or later where the last decided
    /// event going on at `through` ends (an end the user set past it).
    pub layer_end: DateTimeText,
    pub by: ProposalBy,
    pub reason: String,
    pub created: DateTimeText,
    pub claude_through: Option<DateTimeText>,
    /// The time it was asked to run to, when not now: Claude's revisions
    /// run to it, and extending it moves it.
    #[schema(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_through: Option<DateTimeText>,
    /// Its days' events as it leaves them, ending with the layer: planned
    /// events nothing changed starting at or after `layer_end` aren't
    /// listed (the calendar shows them); what the layer cut or covered is.
    pub events: Option<Vec<ProposalEvent>>,
    pub problem: Option<String>,
    #[schema(optional)]
    #[serde(default)]
    pub notes: Vec<ProposalNote>,
    #[schema(optional)]
    #[serde(default)]
    pub changes: Vec<CompactionChange>,
    #[schema(optional)]
    #[serde(default)]
    pub warnings: Vec<String>,
    pub timeline: Option<Timeline>,
    pub additions: Option<IndexMap<String, Vec<Map<String, Value>>>>,
    #[schema(optional)]
    #[serde(default)]
    pub settled_additions: Vec<AdditionSettled>,
    #[schema(optional)]
    #[serde(default)]
    pub user_edits: Vec<UserEdit>,
    #[schema(optional)]
    #[serde(default)]
    pub feedback: Vec<Feedback>,
    pub recap: Option<Recap>,
    pub recap_revision: Option<i64>,
    pub changed_since: Option<Vec<String>>,
    pub replaced: Option<Vec<String>>,
    #[schema(optional)]
    #[serde(default)]
    pub fact_summaries: Vec<ProposedSummary>,
    #[schema(optional)]
    #[serde(default)]
    pub goal_changes: Vec<ProposalGoalChange>,
    #[schema(optional)]
    #[serde(default)]
    pub settled_goal_changes: Vec<GoalChangeSettled>,
    /// The trait examples it makes when applied, and those the user
    /// settled.
    #[schema(optional)]
    #[serde(default)]
    pub trait_examples: Vec<ProposalTraitExample>,
    #[schema(optional)]
    #[serde(default)]
    pub settled_trait_examples: Vec<TraitExampleSettled>,
    /// The calendar writes made while it was open that its layer bears on
    /// (see CalendarEdit): what abandoning it leaves as it is.
    #[schema(optional)]
    #[serde(default)]
    pub calendar_edits: Vec<CalendarEdit>,
}

/// The user's say on an action, person, location or goal Claude's
/// decisions add (by its `ref`): `create` it now -- with any of `name` (a
/// goal's title), `context` (a person's) and `hint` (a location's)
/// corrected; a goal with its `status` and `deadline` set too -- made
/// `active`, say, with a deadline; and any of its other `fields`, as its
/// create tool takes them (a location's `group_id` and `map_location`,
/// an action's `group_id`, a person's `circles`...), set over Claude's --
/// say it's one that's `existing` (its `id`), or `drop` it. A goal naming
/// a new person can't be created until they're settled.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct AdditionChoice {
    pub r#ref: String,
    pub r#use: AdditionSettledUse,
    pub id: Option<String>,
    pub name: Option<String>,
    pub context: Option<String>,
    pub hint: Option<String>,
    pub status: Option<GoalStatus>,
    pub deadline: Option<String>,
    pub fields: Option<Map<String, Value>>,
}

/// The user's say on what a note is for: `annotate` -- add it to the
/// event it falls within, or to `event_id` (an event's id, or a created
/// one's key) -- or `ignore` it.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct NoteEdit {
    pub note_id: String,
    pub r#use: NoteEditUse,
    pub event_id: Option<String>,
}

/// An event to add to a proposal, as create_event takes one, plus
/// `start_note`/`end_note`: a note that sets that edge, at its time.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ProposalCreate {
    pub id: Option<String>,
    pub summary: Option<String>,
    pub start: Option<DateTimeText>,
    pub end: Option<DateTimeText>,
    pub description: Option<String>,
    pub location: Option<String>,
    pub priority: Option<i64>,
    pub action_ids: Option<Vec<ActionShare>>,
    pub action_names: Option<Vec<String>>,
    pub event_label_id: Option<String>,
    #[schema(default = "false")]
    pub is_cancelled: bool,
    pub effective_priority: Option<i64>,
    pub recurring_event_id: Option<String>,
    pub facts: Option<PublicFacts>,
    pub goals: Option<Vec<GoalShare>>,
    pub judgments: Option<Map<String, Value>>,
    pub start_note: Option<String>,
    pub end_note: Option<String>,
}

/// An edit of one of a proposal's events, as update_event takes one --
/// `event` (its id, or a new event's key, and the fields to set) and
/// `clear_fields` -- plus `start_note`/`end_note`: a note that sets that
/// edge, at its time.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ProposalUpdate {
    pub event: PublicEvent,
    pub clear_fields: Option<Vec<ProposalUpdateClearFields>>,
    pub start_note: Option<String>,
    pub end_note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct ProposalResult {
    pub status: ProposalResultStatus,
    pub message: String,
    pub proposal: Option<Proposal>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct HabitJudgmentsDue {
    pub backfill_id: String,
    pub habit_id: String,
    pub habit_name: String,
    pub since: DateTimeText,
    pub until: DateTimeText,
    pub events: Vec<EventJudgmentsDue>,
    pub parts: Vec<JudgmentPart>,
    pub history: IndexMap<String, PersonHistory>,
    #[schema(optional)]
    #[serde(default)]
    pub habit_notes: IndexMap<String, String>,
    /// The latest examples (at most 5) of each trait being judged, by
    /// trait id, most recent first.
    #[schema(optional)]
    #[serde(default)]
    pub examples: IndexMap<String, Vec<JudgedExample>>,
    #[schema(default = "\"JUDGE EACH ONE YOURSELF, without asking the user: this is a backfill of one of their habits, the judgments of its settled events -- already compacted -- since `since`. `events` lists each, with the parts to judge for the habit (\\\"<trait id>/<part key>\\\"); `parts` gives each part's rubric and ratings once (\\\"...@habit:<id>\\\" for the habit's own), and `history` what the user did and where in its scope over the days before. Judge each event as it is on the calendar -- its times, notes, actions and facts -- for how it went as practice of the habit, its note in `habit_notes`, choosing one of the part's ratings (the number), with one succinct line of reasoning that names the fact it rests on. Record them all with record_judgments(backfill_id, judgments) -- the backfill_id where a compaction's id would go -- each with request_id \\\"<event id>/habit:<id>/<trait id>/<part key>\\\". With `current`, they're being redone: rate them afresh. `examples` gives the latest stories of each trait being judged done well -- {when, who, what, why}, most recent first: use them to calibrate what doing the trait well looks like (the top ratings are for events like them), never as facts about the event. Don't show the user the judgments unless they ask.\"")]
    pub instructions: String,
}

/// A judgment made: the request's id, a rating from its ratings, and
/// one succinct line of reasoning.
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct Judgment {
    pub request_id: String,
    pub rating: i64,
    pub reasoning: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct JudgmentsResult {
    pub compaction_id: String,
    pub recorded: i64,
    pub remaining: Vec<String>,
    #[schema(default = "false")]
    pub complete: bool,
    #[schema(default = "\"\"")]
    pub message: String,
}

/// The user's say on a trait example, as the ledger keeps it.
fn example_choice(choice: &TraitExampleChoice) -> ExampleSettled {
    ExampleSettled {
        id: choice.id.trim().to_string(),
        use_: wire_text(&choice.r#use),
        fields: TraitExample {
            trait_id: choice.trait_id.clone(),
            when: choice.when.clone(),
            person_id: choice.person_id.clone(),
            who: choice.who.clone(),
            what: choice.what.clone(),
            why: choice.why.clone(),
            event_id: choice.event_id.clone(),
            ..Default::default()
        },
        clear_fields: texts(choice.clear_fields.as_deref().unwrap_or_default()),
    }
}

// -- the compactor ------------------------------------------------------------

/// `get_note_compactor`: the compactor over the server's stores, built in
/// the order Python builds them.
fn compactor(app: &App) -> anyhow::Result<NoteCompactor> {
    let calendar = ActionCalendar::new(app.calendar_client()?, app.actions()?);
    let client = ActionCalendar::new(app.calendar_client()?, app.actions()?);
    let actions = app.actions()?;
    let people = app.people()?;
    let locations = app.locations()?;
    let notes = app.noted_time_sheet()?;
    let journal = app.journal()?;
    let judging = Judging {
        client: ActionCalendar::new(app.calendar_client()?, app.actions()?),
        actions: actions.clone(),
        people: people.clone(),
        locations: locations.clone(),
        traits: app.traits()?,
        habits: Some(app.habits()?),
        person_facts: Some(app.person_facts()?),
        examples: Some(app.trait_examples()?),
    };
    let cancellations = app.cancellations()?;
    let facts = FactKeeping { traits: app.traits()?, person_facts: app.person_facts()?, examples: app.trait_examples()? };
    Ok(NoteCompactor {
        calendar,
        client,
        notes,
        journal,
        actions: Some(actions),
        people: Some(people),
        locations: Some(locations),
        goals: Some(app.goals()?),
        judging: Some(judging),
        cancellations: Some(cancellations),
        facts: Some(facts),
    })
}

/// `_rejected`: a CompactionError the client reads (logged by its
/// categories); anything else stays unexpected.
fn rejected(tool: &str, error: anyhow::Error) -> ToolError {
    match compaction_error(&error) {
        Some(refusal) => {
            tracing::warn!(
                "compaction rejected: tool={tool} categories={}: {}",
                refusal.categories.join(","),
                refusal.message.lines().collect::<Vec<_>>().join(" | ")
            );
            ToolError::Message(refusal.message.clone())
        }
        None => ToolError::Unexpected(error),
    }
}

/// A compact_notes update or create, as the decision it makes.
#[allow(clippy::too_many_arguments)]
fn decision(
    action: &str,
    event_id: Option<String>,
    summary: Option<String>,
    start: Option<&DateTimeText>,
    end: Option<&DateTimeText>,
    start_note: Option<String>,
    end_note: Option<String>,
    annotate: Option<String>,
    action_ids: Option<Vec<ActionShare>>,
    goals: Option<Vec<GoalShare>>,
    facts: Option<&PublicFacts>,
    key: Option<String>,
) -> Result<EventDecision, ToolError> {
    Ok(EventDecision {
        action: action.into(),
        event_id,
        summary,
        start: when_given(start)?,
        end: when_given(end)?,
        start_note,
        end_note,
        annotate,
        action_ids,
        goals,
        facts: facts.map(Facts::from),
        key,
        ..Default::default()
    })
}

fn update_decision(u: &CompactionUpdate) -> Result<EventDecision, ToolError> {
    decision(
        "keep",
        Some(u.event_id.clone()),
        u.summary.clone(),
        u.start.as_ref(),
        u.end.as_ref(),
        u.start_note.clone(),
        u.end_note.clone(),
        u.annotate.clone(),
        u.action_ids.clone(),
        u.goals.clone(),
        u.facts.as_ref(),
        None,
    )
}

fn create_decision(c: &CompactionCreate) -> Result<EventDecision, ToolError> {
    decision(
        "create",
        None,
        Some(c.summary.clone()),
        c.start.as_ref(),
        c.end.as_ref(),
        c.start_note.clone(),
        c.end_note.clone(),
        c.annotate.clone(),
        c.action_ids.clone(),
        c.goals.clone(),
        c.facts.as_ref(),
        c.key.clone(),
    )
}

fn cancel_decision(c: &EventCancel) -> EventDecision {
    EventDecision {
        event_id: Some(c.event_id.clone()),
        counts_against_follow_through: Some(c.counts_against_follow_through),
        ..EventDecision::new("cancel")
    }
}

fn stored_recap(recap: &Recap) -> proposals::Recap {
    let points = |given: &[RecapPoint]| -> Vec<proposals::RecapPoint> {
        given
            .iter()
            .map(|p| proposals::RecapPoint { text: p.text.clone(), event_ids: p.event_ids.clone(), note_ids: p.note_ids.clone(), goal_ids: p.goal_ids.clone() })
            .collect()
    };
    proposals::Recap { overview: recap.overview.clone(), did: points(&recap.did), unsure: points(&recap.unsure) }
}

/// An addition as the compactor keeps it: the store's item, and its ref.
fn addition<T: Serialize, U: DeserializeOwned>(given: &T) -> Addition<U> {
    serde_json::from_value(serde_json::to_value(given).expect("an argument is JSON")).expect("a new item is its store's item")
}

/// A compact_notes goal change, as the compactor keeps it.
fn goal_change(given: &GoalChange) -> Result<goal_changes::GoalChange, ToolError> {
    Ok(goal_changes::GoalChange {
        goal_id: given.goal_id.clone(),
        status: given.status.status(),
        at: when_given(given.at.as_ref())?,
        note_ids: given.note_ids.clone().unwrap_or_default(),
        retry_deadline: given.retry_deadline.clone(),
        retry_fit: None,
    })
}

/// An amend_proposal goal change, as the compactor takes it.
fn goal_change_choice(given: &GoalChangeChoice) -> anyhow::Result<goal_changes::GoalChangeChoice> {
    Ok(goal_changes::GoalChangeChoice {
        goal_id: given.goal_id.clone(),
        use_: wire_text(&given.r#use),
        status: given.status.map(GoalChangeStatus::status),
        at: when_given(given.at.as_ref())?,
        retry_deadline: given.retry_deadline.clone(),
        retry_fit: given.retry_fit.as_ref().map(RetryFit::kept),
    })
}

/// What the client sees of a compactor's result (as the tool's type).
fn shown<T: DeserializeOwned>(tool: &str, result: anyhow::Result<Value>) -> Result<T, ToolError> {
    match result {
        Ok(value) => from_store(value),
        Err(e) => Err(rejected(tool, e)),
    }
}

/// An amend_proposal update or create, as the decision it makes -- or
/// what's wrong with it.
fn proposal_decision(
    event: &PublicEvent,
    action: &str,
    start_note: Option<String>,
    end_note: Option<String>,
    clear_fields: &[String],
) -> Result<EventDecision, anyhow::Error> {
    let mut problems: Vec<String> = Vec::new();
    if event.is_cancelled {
        problems.push("to cancel an event, put it in `cancels`".into());
    }
    if event.judgments.is_some() || clear_fields.iter().any(|c| c == "judgments") {
        problems.push("judgments are made once a proposal's applied: leave them out".into());
    }
    if clear_fields.iter().any(|c| c == "priority") {
        problems.push("a proposal can't clear an event's priority: set one".into());
    }
    let id = event.id.clone().filter(|i| !i.is_empty());
    if action == "keep" && id.is_none() {
        problems.push("an update needs the event's id (or a new event's key)".into());
    }
    let set = [("description", event.description.is_some()), ("location", event.location.is_some()), ("facts", event.facts.is_some()), ("goals", event.goals.is_some())];
    let mut both: Vec<&str> = set.iter().filter(|(f, given)| *given && clear_fields.iter().any(|c| c == f)).map(|(f, _)| *f).collect();
    both.sort();
    if !both.is_empty() {
        problems.push(format!("{}: set or cleared, not both", both.join(", ")));
    }
    if !problems.is_empty() {
        let who = crate::compaction::plan::repr_opt(id.as_deref().or(event.summary.as_deref()));
        let issues: Vec<crate::compaction::plan::Issue> =
            problems.iter().map(|p| crate::compaction::plan::Issue::plain(format!("{who}: {p}"))).collect();
        return Err(crate::compaction::plan::error_of(&issues, "malformed_decision").into());
    }
    let cleared = |name: &str| clear_fields.iter().any(|c| c == name);
    Ok(EventDecision {
        action: action.into(),
        event_id: if action == "keep" { event.id.clone() } else { None },
        summary: event.summary.clone(),
        start: when_given(event.start.as_ref())?,
        end: when_given(event.end.as_ref())?,
        start_note,
        end_note,
        action_ids: event.action_ids.clone(),
        goals: if cleared("goals") { Some(Vec::new()) } else { event.goals.clone() },
        facts: if cleared("facts") { Some(Facts::default()) } else { event.facts.as_ref().map(Facts::from) },
        description: if cleared("description") { Some(String::new()) } else { event.description.clone() },
        location: if cleared("location") { Some(String::new()) } else { event.location.clone() },
        priority: event.priority,
        ..Default::default()
    })
}

/// An amend_proposal create, as the event it describes.
fn proposed_event(c: &ProposalCreate) -> PublicEvent {
    PublicEvent {
        id: c.id.clone(),
        summary: c.summary.clone(),
        start: c.start.clone(),
        end: c.end.clone(),
        description: c.description.clone(),
        location: c.location.clone(),
        priority: c.priority,
        action_ids: c.action_ids.clone(),
        action_names: c.action_names.clone(),
        event_label_id: c.event_label_id.clone(),
        is_cancelled: c.is_cancelled,
        effective_priority: c.effective_priority,
        recurring_event_id: c.recurring_event_id.clone(),
        facts: c.facts.clone(),
        goals: c.goals.clone(),
        judgments: c.judgments.clone(),
        ..Default::default()
    }
}

// -- the tools ------------------------------------------------------------------

/// When notes were last compacted into the calendar, the latest note
/// compacted, whether that compaction still has judgments to make, and
/// the open proposal, if any. Read-only.
#[tool]
pub fn get_compaction_status(app: &App) -> Result<CompactionStatus, ToolError> {
    let compactor = compactor(app)?;
    compactor.prefetch()?;
    let (_notes, latest) = app.noted_time_sheet()?.read_with_latest_compacted()?;
    let due = match compactor.judgments_due(None, false) {
        Ok(due) => due,
        Err(e) if compaction_error(&e).is_some() => None,
        Err(e) => return Err(e.into()),
    };
    let mut out = Map::new();
    out.insert("last_compaction".into(), json!(app.journal()?.last_stamped_now()?.map(|m| py::pydantic_datetime(&m))));
    out.insert("latest_compacted_note".into(), latest.map(|n| n.to_json()).unwrap_or(Value::Null));
    out.insert("judgments_pending".into(), json!(due.filter(|d| !d.events.is_empty()).map(|d| d.compaction_id)));
    out.insert("proposal".into(), compactor.proposal_summary()?.map(|p| p.to_json()).unwrap_or(Value::Null));
    from_store(Value::Object(out))
}

/// Correct an uncompacted note (by its id, from get_notes or
/// prepare_compaction): a new timestamp and/or description. Whichever is
/// left out keeps its current value; an empty description clears it.
/// Returns the edited note, with its id -- the same, unless it's one made
/// before notes had ids of their own (timestamp#row), whose id changes
/// with its timestamp.
/// Compacted notes can't be changed (edit the calendar event they became
/// instead). A proposal that included this note is planned again when
/// it's confirmed.
#[tool(writes)]
pub fn edit_note(
    app: &App,
    note_id: String,
    timestamp: Option<DateTimeText>,
    description: Option<String>,
    version: Option<i64>,
) -> Result<NoteWithId, ToolError> {
    let compactor = compactor(app)?;
    let timestamp = when_given(timestamp.as_ref())?;
    shown("edit_note", compactor.edit_note(&note_id, timestamp, description.as_deref(), version).map(|n| n.with_id()))
}

/// Delete an uncompacted note (by its id, from get_notes or
/// prepare_compaction), returning what it was. Other notes' ids are
/// unaffected. Compacted notes can't be deleted. A proposal that included
/// this note is planned again when it's confirmed.
#[tool(writes)]
pub fn delete_note(app: &App, note_id: String, if_version: Option<i64>) -> Result<DeletedNote, ToolError> {
    let compactor = compactor(app)?;
    shown(
        "delete_note",
        compactor.delete_note(&note_id, if_version).map(|n| match n {
            Some(n) => {
                let mut shown = n.note.to_json();
                shown["id"] = json!(n.id());
                shown
            }
            None => json!({"id": note_id, "timestamp": null, "description": null, "compaction_id": null}),
        }),
    )
}

/// A note deleted, as it was: its id, then its fields -- none but its id
/// if, given its version, it was gone already (deleted by this deletion
/// sent before, say).
#[derive(Clone, Debug, Serialize, Deserialize, Schema)]
pub struct DeletedNote {
    pub id: String,
    pub timestamp: Option<DateTimeText>,
    pub description: Option<String>,
    pub compaction_id: Option<String>,
}

/// Step 1 of compacting notes into the calendar: proposing what
/// happened since the last compaction, for the user to confirm. Returns
/// every day from the last compaction up to now -- or up to `through`,
/// when the user asks to compact only so far (yesterday, say: through
/// midnight) -- at most a week, notes
/// or not -- each uncompacted note with an id and the planned events
/// nearest it (`remaining_note_count` says how many are left for another
/// round) -- those days' planned events, a `timeline` showing the two
/// side by side, day by day, and instructions. Compare the notes to the
/// plan, decide which events the notes show happened differently, and
/// the facts of each past event -- its actions, where it was, who was
/// there, who it was for, and a note on each person there -- then call
/// compact_notes with those decisions. Also every action an event can be
/// given (`actions`, their groups left out), every person (`people`, the
/// user as "self", each with their trait facts' summaries) and every
/// location (`locations`), to settle the facts from; each trait fact,
/// described once (`trait_facts`), to keep people's summaries by; the
/// active traits (`traits`: id, name, definition), for the trait
/// examples the notes tell of; and the
/// goals to tag events with (`goals`: the open ones, and those closed
/// since the earliest event started, with `closed_at` -- each to tag an
/// event with when it clearly matches its hints, or with none its title,
/// a closed one only on events that started before it closed; one with
/// `due_in_window` had its deadline pass inside the window, to propose
/// missed with compact_notes' `goal_changes` unless something shows it
/// done).
/// `proposal` is the open proposal, if there is one: revise or
/// extend it (see the instructions). judgments_pending names the last
/// compaction if its judgments aren't all made: make them first
/// (prepare_judgments, record_judgments). `through` (no later than now,
/// after the last compaction) ends the round there instead of now: what
/// comes after it -- notes too -- waits for a later round, and `now` is
/// it. With a proposal open that was asked to run to a time
/// (`proposal.requested_through`), that's where it runs, unless
/// `through` moves it later. Read-only.
#[tool(writes)]
pub fn prepare_compaction(app: &App, through: Option<DateTimeText>) -> Result<CompactionContext, ToolError> {
    let through = when_given(through.as_ref())?;
    from_store(compactor(app)?.prepare(through)?.to_json())
}

/// Step 2 of compacting notes: propose what happened -- each day's
/// events realigned to its notes, and the calendar changes that makes --
/// for the user to review and confirm in the app. Nothing on the calendar
/// changes, and you can't apply it: only the user's confirmation does.
/// Every day since the last compaction is planned together, as one span;
/// one call covers them all, to now -- or to `through`, when the user
/// asks to compact only so far: give the same `through` you gave
/// prepare_compaction. The proposal keeps to it (`requested_through`):
/// later revisions run to it, not now, unless one gives a later
/// `through` (now, say, to run on to now); it can't be cut short.
///
/// Call with what the notes show happened differently from the plan, as
/// update_event takes a batch (see prepare_compaction's instructions):
/// `updates` (events that happened, with edges moved to a time or a
/// note's, renamed, annotated, their actions, goals and facts set),
/// `creates` (something unplanned that happened) and `cancels` (what
/// didn't happen, each saying whether it counts against follow-through:
/// the user dropped it, or the plan changed). Any past event you don't
/// mention is recorded as on schedule. Tag an event with goals (`goals`,
/// goal shares as update_event takes them) only from prepare_compaction's
/// `goals` when it clearly matches a goal's hints, or with none its
/// title -- a closed goal only if the event started before it closed
/// (refused otherwise); the most specific goal, with minutes or
/// percent when only part of it was for the goal. Notes are added to the
/// event they fall within -- or, one that sets an edge, to the event it
/// ends, else the one it starts -- except those in `ignore_notes` (which
/// still set their edges) -- and
/// those in `annotate_notes`, added to the event they name (an event's
/// id, a create's key from the open proposal, or its `ref`) instead.
/// new_actions, new_people and new_locations add what isn't there yet,
/// each with a `ref` ("new:ukulele") the updates and creates use in
/// place of its id; they're created when it's applied. new_goals propose
/// goals -- inactive -- from notes where the user says they want or mean
/// to do something longer term that no open goal covers, or told someone
/// they would -- with the people it's with or for (ids, or new_people
/// refs) -- created when it's applied too. goal_changes propose changes
/// to goals there are, applied when it's applied: {goal_id, status: done
/// | missed | obsolete, at?, note_ids?, retry_deadline?} -- `done` at
/// the note's time when a note says the goal's outcome was reached,
/// `obsolete` when one says the user dropped it, and `missed` at its
/// deadline for every goal with `due_in_window` that nothing shows done
/// (never with a retry_deadline: the user picks that in review). A
/// change naming a goal that isn't open, timed outside the window, or
/// that the goal rules refuse (open sub-goals, unless the call closes
/// them too) is refused, naming the goal. You get the
/// proposal's id and revision, the proposed changes, the additions, and
/// a `timeline` of the notes beside the resulting events, each with its
/// actions and facts -- in a conversation, show its `text` to the user in
/// a code block, then the additions, the goal changes and the warnings.
///
/// `recap` is your account of it, for the user reviewing it in the app:
/// a short `overview`, then one point for each thing you `did` (what you
/// decided, and from which notes) and each thing you're `unsure` of
/// (saying what you assumed -- empty only if nothing is in doubt). Each
/// point is Markdown (bold, italics, code, lists; no headings) and cites
/// the events (`event_ids`: ids, keys, or a create's `ref`), the notes
/// (`note_ids`) and the goal changes (`goal_ids`) it's about, so the user
/// can go straight to them. Give a
/// create a `ref` of your choosing to name it before it has a key, here
/// and in `annotate_notes`. Write it afresh every call, for the proposal
/// as it now stands.
///
/// With a proposal open (prepare_compaction's `proposal`), every call
/// revises or extends it: pass its `proposal_id` and the `revision` you
/// started from, send all your decisions again (each create with the
/// `key` it was given; your goal_changes too, less those the user settled
/// -- `proposal.settled_goal_changes`), and answer every open feedback item in
/// `replies`. The user's own edits -- of events, of what notes are
/// for, and of goal changes -- are laid over your decisions by the server; never send them.
///
/// WHAT YOU DECIDE OVERWRITES THE PLAN UNDER IT: every event you update
/// or create must end after it starts, and is laid over the planned
/// events -- one it runs into is cut where it stops, one it runs right over
/// is covered (cancelled, counting against follow-through as a cancel
/// does), and one it falls inside is split around it. Those are implied,
/// not decided: don't cancel or move them yourself unless the notes say
/// what became of them. The result lists them -- each change with
/// `implied_by`, naming the event that did it, and the timeline's
/// 'cut by' and 'covered by' -- to check. Two events you decide may not
/// overlap each other, nor run over what an earlier compaction settled; a
/// call that breaks this changes nothing, and the error lists every
/// problem and the day as it would leave it, to fix them all at once.
///
/// Compaction records the past: no time you give may be later than the
/// round's now, and an event that starts at or after it isn't yours to
/// update, cancel or merge -- unless an update brings its start before now
/// -- so a note about a later event changes nothing (refused, as
/// `past_through`). A night's sleep is an event like any other: an earlier
/// bedtime cuts what runs past it, a later one leaves the evening free,
/// and a later wake-up -- the night's end moved to the note that marks it
/// -- covers or cuts the morning events it now runs over.
///
/// fact_summaries rewrite people's trait facts (see prepare_compaction's
/// `trait_facts`): each {person_id, fact: "<trait id>/<fact id>",
/// summary} -- the whole summary, as it stands after the proposal's
/// events -- only beside a log of what changed in the facts of the event
/// (or events) whose notes showed it ({"logs": {person id: {fact: log}}}),
/// and every log beside its summary. Change a fact only when the notes
/// have something relevant to it: most events say nothing new about most
/// facts.
///
/// trait_examples propose examples of traits done well (see
/// prepare_compaction's `traits`): when a note tells of the user or
/// someone else embodying a trait well, one each, as create_trait_example
/// takes it -- {trait_id, when ("YYYY-MM-DD"), person_id ("self", a
/// person's or community's id, or a new_people ref) and/or who (in
/// words), what, why, event_id (the plan's event it happened at: an
/// event's id, a create's key or its ref)} -- created when it's applied.
/// Each gets an id (yours, or one made); with a proposal open, send
/// `proposal.trait_examples` again with their ids, less those the user
/// settled (`proposal.settled_trait_examples`).
///
/// Once the user confirms it and it's applied, make its judgments with
/// prepare_judgments and record_judgments: the compaction isn't complete
/// until they're all recorded.
#[tool(writes)]
pub fn compact_notes(app: &App, recap: Recap, updates: Option<Vec<CompactionUpdate>>, creates: Option<Vec<CompactionCreate>>, cancels: Option<Vec<EventCancel>>, ignore_notes: Option<Vec<String>>, proposal_id: Option<String>, revision: Option<i64>, replies: Option<Vec<FeedbackReply>>, new_actions: Option<Vec<NewAction>>, new_people: Option<Vec<NewPerson>>, new_locations: Option<Vec<NewLocation>>, annotate_notes: Option<Vec<NoteAnnotation>>, fact_summaries: Option<Vec<FactSummary>>, new_goals: Option<Vec<NewGoal>>, goal_changes: Option<Vec<GoalChange>>, trait_examples: Option<Vec<TraitExample>>, through: Option<DateTimeText>) -> Result<CompactionResult, ToolError> {
    let through = when_given(through.as_ref())?;
    let compactor = compactor(app)?;
    let (updates, creates, cancels) = (updates.unwrap_or_default(), creates.unwrap_or_default(), cancels.unwrap_or_default());
    let mut decisions: Vec<EventDecision> = Vec::new();
    for u in &updates {
        decisions.push(update_decision(u)?);
    }
    for c in &creates {
        decisions.push(create_decision(c)?);
    }
    decisions.extend(cancels.iter().map(cancel_decision));
    let additions = Additions {
        actions: new_actions.unwrap_or_default().iter().map(addition).collect(),
        people: new_people.unwrap_or_default().iter().map(addition).collect(),
        locations: new_locations.unwrap_or_default().iter().map(addition).collect(),
        goals: new_goals.unwrap_or_default().iter().map(addition).collect(),
    };
    let replies: Vec<proposals::FeedbackReply> =
        replies.unwrap_or_default().into_iter().map(|r| proposals::FeedbackReply { feedback_id: r.feedback_id, reply: r.reply }).collect();
    let annotate: Vec<(String, String)> = annotate_notes.unwrap_or_default().into_iter().map(|a| (a.note_id, a.event_id)).collect();
    let create_refs: Vec<Option<String>> = creates.iter().map(|c| c.r#ref.clone()).collect();
    let summaries: Vec<fact_changes::ProposedSummary> = fact_summaries
        .unwrap_or_default()
        .into_iter()
        .map(|s| fact_changes::ProposedSummary { person_id: s.person_id, fact: s.fact, summary: s.summary })
        .collect();
    let mut changes: Vec<goal_changes::GoalChange> = Vec::new();
    for c in goal_changes.unwrap_or_default().iter() {
        changes.push(goal_change(c)?);
    }
    let result = compactor.dry_run(
        decisions,
        ignore_notes,
        additions,
        proposal_id,
        revision,
        replies,
        annotate,
        Some(stored_recap(&recap)),
        create_refs,
        summaries,
        changes,
        trait_examples.unwrap_or_default(),
        through,
    );
    shown("compact_notes", result.map(|r| r.to_json()))
}

/// The open proposal (or the one named) -- its current revision,
/// planned again on the calendar as it is now: its window (`window_start`
/// to `through`), where its layer ends (`layer_end`: `through`, or later
/// where the last decided event going on at `through` ends), `state`,
/// the events of its days as it leaves them (`events`, each with its id
/// -- or a new event's key -- its times, what it was planned as, and who
/// decided it; ending with the layer: a planned event nothing changed
/// that starts at or after `layer_end` isn't listed, as the calendar
/// shows it, while one the layer cut or covered is, however late; one no
/// decision changed that a decided event ran over has
/// no `decided_by`, but `cut_by` -- cut short or split, a later piece of
/// it being new -- or `covered_by` -- cancelled, counting against
/// follow-through as a cancel does, unless the user's answer says it
/// doesn't (amend_proposal's `follow_through`) -- naming that event, with its
/// summary), the notes, the calendar writes
/// it makes, its `timeline`, the goal changes it makes when applied
/// (`goal_changes`, each with who decided it) and those the user settled
/// (`settled_goal_changes`), the trait examples it makes when applied
/// (`trait_examples`, each with its trait's and person's names and who
/// decided it) and those the user settled (`settled_trait_examples`), the
/// user's edits and the feedback with any
/// replies, and `calendar_edits`: the calendar writes made by the event
/// tools while it was open that touched an event its layer cut or
/// covered, or landed in time it freed -- each with the calendar event
/// it will overlap once the layer is gone, as the calendar is now (abandoning
/// it leaves them as they are). With since_revision, `changed_since` lists the events whose
/// outcome changed after it. Read-only.
#[tool]
pub fn get_proposal(app: &App, proposal_id: Option<String>, since_revision: Option<i64>) -> Result<Proposal, ToolError> {
    let compactor = compactor(app)?;
    shown("get_proposal", compactor.get_proposal(proposal_id.as_deref(), since_revision).map(|p| p.to_json()))
}

/// The user's edits to the open proposal, from the app: `updates`,
/// `creates` and `cancels` as update_event takes them (an update's id may
/// be a new event's key), each update and create also taking a
/// `start_note`/`end_note` that sets that edge. A description given is
/// the event's whole description, notes and all -- as the proposal
/// shows it, edited: no notes are added to it. `notes`, what notes are for --
/// each annotating the event it falls within, or the one named
/// (`event_id`), or ignored; `additions`, settling an action, person,
/// location or goal the proposal adds (by its ref) now, without
/// confirming the rest -- `create` it (with its name -- a goal's title --,
/// a person's context or a location's hint corrected), say it's one that's `existing` (its id),
/// or `drop` it from the events; `goal_changes`, settling a goal change
/// the proposal makes (by its goal's id) now -- `apply` it (an update of
/// the goal, refused as update_goals would refuse it), `drop` it, or
/// `change` it, the user's status, `at`, retry_deadline and retry_fit over
/// Claude's, kept in the proposal (a `change` of a goal the proposal
/// doesn't change adds one, with a status); `trait_examples`, settling
/// a trait example the proposal makes (by its id) -- `drop` it, or
/// `change` it, the user's fields over Claude's (clear_fields blanking
/// person_id, who or event_id), kept in the proposal and checked as
/// create_trait_example checks it, its event_id one of the proposal's
/// events (a `change` with a new id adds one of the user's own);
/// `follow_through`, the user's answers for events the layer covers --
/// whether each counts against follow-through (true by default, as a
/// cancel's) -- sent with the edit that covers them, or later on their
/// own to change one: an answer cancels nothing, applies only while the
/// layer covers its event, and otherwise does nothing (it's kept, and
/// `as_planned` for the event drops it); and
/// `as_planned` -- events (or keys)
/// whose decisions to clear, notes to leave as Claude had them, and refs
/// to leave unsettled. One created or applied stays, whatever becomes of the
/// proposal. `through`, later than the proposal's, extends it there (no
/// later than now; it can't be cut short): each note it takes in is added
/// to the event it falls within, unless `notes` says otherwise, and the
/// proposal's `claude_through` still says where Claude's revision ran
/// to. A proposal asked to run to a time (`requested_through`) keeps to
/// the one it's extended to.
/// `revision` is the one the user was looking at. They're laid over the current revision as a new one,
/// which is returned, with `replaced`: the events whose newer change by
/// Claude they overrode. If you amend it, give the revision you last read;
/// when `replaced` names events changed since that revision, or the
/// proposal moved on so it's refused, read it again: if what changed is
/// in events you aren't changing, make your edit again on it as it is
/// now; if it's in events you're changing, stop and ask the user --
/// showing what changed and what you meant to do -- and never overwrite
/// their edit without their OK. Refused, changing nothing, if one names an
/// event or a note that isn't in the proposal, adds a note to an event
/// of another day, or two decided events overlap, or changes history --
/// moves the start of, ends earlier, or cancels an event an earlier
/// compaction recorded -- unless allow_compacted_changes is set: ONLY set
/// it when the user has explicitly approved changing history. It's kept
/// with these edits, so later revisions keep to it. What an edit runs
/// over that no decision changed is cut, covered or split by it (see
/// get_proposal's `cut_by` and `covered_by`) -- worked out again on every
/// revision, never kept as an edit. An edge an update doesn't set stays
/// where the plan had it, still cut by the decided events it runs into:
/// an update of only the end of an event the layer cut keeps the start
/// it was cut to, and follows what cut it; and one the layer split stays
/// split around the decided events wholly within it. An end may run past
/// `through`: what it runs over there is cut or covered too, and the
/// proposal's `layer_end` moves there. An update or create that puts an event past
/// the proposal's events takes in the events it lands among as the
/// proposal's; what nothing reaches stays outside. An event that starts after now
/// hasn't happened: it records no facts (one moved there loses those it
/// had, and its judgments), and isn't judged.
#[tool(writes)]
pub fn amend_proposal(app: &App, proposal_id: String, revision: i64, updates: Option<Vec<ProposalUpdate>>, creates: Option<Vec<ProposalCreate>>, cancels: Option<Vec<EventCancel>>, as_planned: Option<Vec<String>>, notes: Option<Vec<NoteEdit>>, additions: Option<Vec<AdditionChoice>>, through: Option<DateTimeText>, #[schema(default = "false")] allow_compacted_changes: bool, goal_changes: Option<Vec<GoalChangeChoice>>, trait_examples: Option<Vec<TraitExampleChoice>>, follow_through: Option<Vec<FollowThroughAnswer>>) -> Result<Proposal, ToolError> {
    let compactor = compactor(app)?;
    let allow = allow_compacted_changes;
    let run = || -> anyhow::Result<Value> {
        let mut decisions: Vec<EventDecision> = Vec::new();
        for u in updates.unwrap_or_default() {
            let clear = texts(u.clear_fields.as_deref().unwrap_or_default());
            decisions.push(proposal_decision(&u.event, "keep", u.start_note, u.end_note, &clear)?);
        }
        for c in creates.unwrap_or_default() {
            decisions.push(proposal_decision(&proposed_event(&c), "create", c.start_note, c.end_note, &[])?);
        }
        decisions.extend(cancels.unwrap_or_default().iter().map(cancel_decision));
        if allow {
            for d in decisions.iter_mut() {
                d.allow_history = Some(true);
            }
        }
        for answer in follow_through.unwrap_or_default() {
            if answer.event_id.trim().is_empty() {
                let issue = crate::compaction::plan::Issue::plain("follow_through: an answer needs the covered event's id");
                return Err(crate::compaction::plan::error_of(&[issue], "malformed_decision").into());
            }
            decisions.push(proposals::follow_through_decision(&answer.event_id, answer.counts_against_follow_through));
        }
        let notes: Vec<proposals::NoteEdit> = notes
            .unwrap_or_default()
            .into_iter()
            .map(|n| proposals::NoteEdit { note_id: n.note_id, use_: wire_text(&n.r#use), event_id: n.event_id })
            .collect();
        let additions: Vec<proposals::AdditionChoice> = additions
            .unwrap_or_default()
            .into_iter()
            .map(|a| proposals::AdditionChoice { ref_: a.r#ref, use_: wire_text(&a.r#use), id: a.id, name: a.name, context: a.context, hint: a.hint, status: a.status, deadline: a.deadline, fields: a.fields })
            .collect();
        let mut changes: Vec<goal_changes::GoalChangeChoice> = Vec::new();
        for c in goal_changes.unwrap_or_default().iter() {
            changes.push(goal_change_choice(c)?);
        }
        let through = when_given(through.as_ref())?;
        let examples: Vec<ExampleSettled> = trait_examples.unwrap_or_default().iter().map(example_choice).collect();
        let proposal = compactor.amend(&proposal_id, revision, decisions, as_planned.unwrap_or_default(), notes, additions, changes, examples, through)?;
        Ok(proposal.to_json())
    };
    match run() {
        Ok(value) => from_store(value),
        Err(e) => {
            if let Some(refusal) = compaction_error(&e) {
                if refusal.categories.iter().any(|c| c == "compacted") && !allow {
                    let mut wrapped = refusal.clone();
                    wrapped.message = format!(
                        "{}\n\nIt changes history, which needs the user's approval: send it again with allow_compacted_changes once they've given it.",
                        refusal.message
                    );
                    return Err(rejected("amend_proposal", wrapped.into()));
                }
            }
            Err(rejected("amend_proposal", e))
        }
    }
}

/// A note from the user for Claude on the open proposal, about an
/// event (or a new event's key), a time or a time note, if it's about
/// one. Claude answers it with a revised proposal -- and may then change
/// what the user edited of that event or note; until then, the proposal
/// can't be confirmed. Returns it, with its id.
#[tool(writes)]
pub fn add_proposal_note(app: &App, proposal_id: String, text: String, event_id: Option<String>, at: Option<DateTimeText>, note_id: Option<String>) -> Result<Feedback, ToolError> {
    let compactor = compactor(app)?;
    let at = when_given(at.as_ref())?;
    shown("add_proposal_note", compactor.add_note(&proposal_id, &text, event_id, at, note_id).map(|item| item.to_json()))
}

/// Take back an open note for Claude (by its id). One already
/// answered can't be.
#[tool(writes)]
pub fn withdraw_proposal_note(app: &App, feedback_id: String) -> Result<Feedback, ToolError> {
    let compactor = compactor(app)?;
    shown("withdraw_proposal_note", compactor.withdraw_note(&feedback_id).map(|item| item.to_json()))
}

/// For the app: the user confirms the open proposal's current
/// revision -- the one they reviewed -- as what happened, and it's
/// applied. Not for Claude: only the user confirms. Refused while
/// feedback is waiting for Claude, or if `revision` isn't the current
/// one. If the notes or calendar changed since -- through the
/// proposal's events, a little past `through` -- so it would write something
/// else, it's planned again as a new revision to confirm instead
/// (`rechecked`) -- except where all that changed is what the decided
/// events cut, cover or split after `through`: that's planned again as
/// it now is and applied, without asking again. If it no longer plans
/// at all, it's handed to Claude
/// (`needs_claude`). A change that can never be made while applying
/// proposes what's left again (`rebuilt`); any other failure leaves it
/// to finish_proposal.
#[tool(writes)]
pub fn confirm_proposal(app: &App, proposal_id: String, revision: i64) -> Result<ProposalResult, ToolError> {
    let compactor = compactor(app)?;
    shown("confirm_proposal", compactor.confirm(&proposal_id, revision).map(|r| r.to_json()))
}

/// Finish applying a confirmed proposal that stopped partway: what was
/// done stays done, and the rest is applied as confirmed, without planning
/// it again: over whatever the calendar says now. It was confirmed, so
/// this needs no new approval, nor a revision: only the confirmed one is
/// ever being applied. If a change can never be made (its event is
/// gone), what's left is proposed again as a new revision for the user
/// to confirm (`rebuilt`).
#[tool(writes)]
pub fn finish_proposal(app: &App, proposal_id: String) -> Result<ProposalResult, ToolError> {
    let compactor = compactor(app)?;
    shown("finish_proposal", compactor.finish(&proposal_id).map(|r| r.to_json()))
}

/// The judgments a compaction (by default the last one applied) calls
/// for, to make with record_judgments: each event with facts, with each
/// person it was about (the user, "self", and everyone there, for a
/// trait's "with" parts; everyone it was done for, for its "for" parts)
/// and the judgment parts of the traits that apply to them; then each of
/// those parts once -- its rubric and the ratings to choose from -- and
/// each person's history (what they did and where) over the days their
/// parts look back, their summaries of the trait facts those parts name
/// (`facts`), and each habit's note (`habit_notes`). Only those not made yet -- or with redo, all of
/// them, each event with the judgments already made (`current`), to
/// redo one with more context. Read-only.
#[tool]
pub fn prepare_judgments(app: &App, compaction_id: Option<String>, #[schema(default = "false")] redo: bool) -> Result<JudgmentsDue, ToolError> {
    let compactor = compactor(app)?;
    compactor.prefetch()?;
    let due = match compactor.judgments_due(compaction_id.as_deref(), redo) {
        Ok(due) => due,
        Err(e) => return Err(rejected("prepare_judgments", e)),
    };
    match due {
        Some(due) => from_store(due.to_json()),
        None => Err(ToolError::Message("there's no applied compaction to judge".into())),
    }
}

/// A backfill of one habit's judgments (by id or name): for a habit
/// just made, or given a new rubric, whose settled events -- already
/// compacted -- aren't judged for it yet. Only when the user asks for
/// one: it's never part of a compaction. Gives a backfill_id, then, as
/// prepare_judgments does, each of its events in scope since `since`
/// (by default as far back as its judgment parts average over, and a
/// week of scores) until where history ends, with the parts to judge
/// for it; each part once; and its history. Only those not judged yet --
/// or with redo, all of them, each with the judgment already made
/// (`current`), to judge again. Make them yourself and record them with
/// record_judgments(backfill_id, judgments). Read-only.
#[tool]
pub fn prepare_habit_judgments(app: &App, habit_id: String, since: Option<DateTimeText>, #[schema(default = "false")] redo: bool) -> Result<HabitJudgmentsDue, ToolError> {
    let compactor = compactor(app)?;
    compactor.prefetch()?;
    let since = when_given(since.as_ref())?;
    shown("prepare_habit_judgments", compactor.habit_judgments_due(&habit_id, since, redo).map(|due| due.to_json()))
}

/// Record judgments of a compaction's events (see prepare_judgments, and
/// the `judgments` an applied compaction returns) -- or, given a habit
/// backfill's backfill_id as compaction_id, of that habit's events (see
/// prepare_habit_judgments): each a request_id, a rating from that
/// request's ratings, and one succinct line of reasoning. Make them
/// yourself, never asking the user. They're kept on the events, by
/// person (or habit), trait and part; a judgment recorded again replaces
/// the earlier one. Returns how many were recorded, the ids of any
/// requests still to judge, and whether that completes the compaction
/// (or the backfill).
#[tool(writes)]
pub fn record_judgments(app: &App, compaction_id: String, judgments: Vec<Judgment>) -> Result<JudgmentsResult, ToolError> {
    let compactor = compactor(app)?;
    compactor.prefetch()?;
    let judgments: Vec<judgments::Judgment> =
        judgments.into_iter().map(|j| judgments::Judgment { request_id: j.request_id, rating: j.rating, reasoning: j.reasoning }).collect();
    shown("record_judgments", compactor.record_judgments(&compaction_id, &judgments).map(|r| r.to_json()))
}

/// Give up on a proposal (or a compaction from before proposals, by
/// its id). Changes it already applied stay applied; its notes stay
/// uncompacted (except those of days it had already finished), so a new
/// one can be proposed.
#[tool(writes)]
pub fn abandon_compaction(app: &App, proposal_id: String) -> Result<CompactionResult, ToolError> {
    let compactor = compactor(app)?;
    shown("abandon_compaction", compactor.abandon(&proposal_id).map(|r| r.to_json()))
}
