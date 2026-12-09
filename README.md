# time-tracking-google-calendar-mcp
A Model Context Protocol (MCP) for managing a Google calendar with a set of non-overlapping events representing one person's time

<!-- toc: written by `TIME_TRACKER_UPDATE_README=1 cargo test` from the headings below; don't edit by hand -->

**Contents**

- [Getting started](#getting-started)
  - [Setup](#setup)
  - [Google OAuth credentials](#google-oauth-credentials)
  - [Calendar access model](#calendar-access-model)
  - [Configuration](#configuration)
  - [Running the server](#running-the-server)
- [Using it](#using-it)
  - [MCP tools](#mcp-tools)
    - [Why tools, not resources](#why-tools-not-resources)
  - [Command-line utilities](#command-line-utilities)
- [How it works](#how-it-works)
  - [Calendar metadata sheets](#calendar-metadata-sheets)
  - [Actions](#actions)
  - [People, circles and locations](#people-circles-and-locations)
  - [Goals](#goals)
  - [Traits](#traits)
  - [Event colors](#event-colors)
  - [Circadian rhythm](#circadian-rhythm)
  - [Compacting notes](#compacting-notes)
- [Deploying](#deploying)
  - [On Render, with WorkOS sign-in](#on-render-with-workos-sign-in)
  - [Connecting from Claude.ai](#connecting-from-claudeai)
  - [Browser-based clients](#browser-based-clients)
  - [Keeping the web app signed in](#keeping-the-web-app-signed-in)
  - [Serving the web app](#serving-the-web-app)
  - [Setting up Google access from a browser](#setting-up-google-access-from-a-browser)
  - [Without sign-in, behind a corporate proxy](#without-sign-in-behind-a-corporate-proxy)
  - [Linux release packages](#linux-release-packages)
  - [Behind an IAP proxy](#behind-an-iap-proxy)
- [Development](#development)
  - [Project layout](#project-layout)
  - [Tests](#tests)

<!-- /toc -->

## Getting started

From nothing to a working server.

### Setup

The server is written in Rust, in [`rust/`](rust/). Install Rust with [rustup](https://rustup.rs), then build it:

```bash
cargo build --release --manifest-path rust/Cargo.toml
```

That builds the server (`time-tracker-server`) and the command-line tools (`create_calendar`, `calendar_cli`, `probe`) into `rust/target/release/`. On Windows, use the GNU toolchain (`rustup default stable-x86_64-pc-windows-gnu`) with a MinGW-w64 toolchain on `PATH` (e.g. `winget install BrechtSanders.WinLibs.POSIX.UCRT`), or the MSVC one with Visual Studio's build tools.

The [conformance scenarios](#tests) are run by a Python harness; to run them, install its dependencies in a virtual environment:

```bash
python -m venv .venv
source .venv/bin/activate        # Windows: .venv\Scripts\Activate.ps1
pip install -r requirements-dev.txt
```

### Google OAuth credentials

The server's OAuth token ([`rust/src/google/mod.rs`](rust/src/google/mod.rs)), shared by its Calendar and Sheets clients, needs two files, neither of which should ever be committed:

- **`credentials.json`** — the OAuth *client* secret, downloaded once from the [Google Cloud Console](https://console.cloud.google.com/) for the Google Cloud project you register this server under (APIs & Services → Credentials → create an OAuth client ID of type "Desktop app", then download its JSON). This identifies the application, not you as a user — you obtain it yourself and supply its path.
- **`token.json`** — the *user's* actual access + refresh token, carrying every scope in `SCOPES` (Calendar and Drive/Sheets both). You don't create this yourself: the first time a command-line tool (`create_calendar`, say) runs without a usable token, it opens a browser for you to log into Google and grant access, then writes the resulting credentials to this path. (The server never opens a browser itself, but over HTTP it can [set up its token from yours](#setting-up-google-access-from-a-browser).) Every later run reads the cached file back and refreshes it as the access token expires; rewriting it back to `token_path` afterward is best-effort — if the path turns out not to be writable (see [Deploying](#deploying) below), the refresh still succeeds in memory, just without being persisted.

Where they live is set by the [configuration](#configuration). For local development, the filenames `credentials.json` and `token.json` are gitignored, so you can drop both files straight into the project root without risk of committing them.

### Calendar access model

This app requests only the `calendar.app.created` OAuth scope (see `SCOPES` in [`rust/src/google/mod.rs`](rust/src/google/mod.rs)) — not the broader `calendar.events`/`calendar.events.owned` scopes. That has real consequences:

- This app can only read and write events on calendars **it has created itself**.
- It has **no access to the user's existing calendars** — not `"primary"`, not any calendar they made by hand in the Calendar UI. API calls against any calendar this app didn't create itself will fail.
- This is deliberate: a compromised or misbehaving instance of this app cannot read or touch anything outside the dedicated calendar(s) it made for itself.

`SCOPES` also includes `drive.file`, for the [calendar metadata sheet](#calendar-metadata-sheets) — the same "can't touch anything it didn't make" model as `calendar.app.created`, but for Google Sheets: this app can only see/create spreadsheets it made itself, never the user's other Drive files. It's required by the Sheets API's own `spreadsheets.create` even though this app never calls the Drive API directly — a spreadsheet's id is looked up from the calendar itself, not by searching Drive (see [Calendar metadata sheets](#calendar-metadata-sheets)). If you're upgrading an install whose `token.json` predates this scope, delete it and let the consent flow run again (see [Google OAuth credentials](#google-oauth-credentials) above) — the old token won't carry the new scope.

**Bootstrapping:** there's no calendar to operate on until this app creates one. There are two ways to make it: run `create_calendar` on a machine of yours, as below, or — for a server already running over HTTP — have it [set up from a browser](#setting-up-google-access-from-a-browser): ask for a link with the `google_setup_link` tool, open it, and sign in with Google, and the server makes the calendar and its spreadsheet itself and shows the calendar's ID. To use `create_calendar`, run [`create_calendar`](rust/src/cli/create_calendar.rs) once (see [Command-line utilities](#command-line-utilities)) — it only needs `GOOGLE_OAUTH_CREDENTIALS_PATH`/`GOOGLE_OAUTH_TOKEN_PATH` (see [Configuration](#configuration) below), not `GOOGLE_CALENDAR_ID` — and it prints the new calendar's ID, then ensures that calendar's metadata spreadsheet (Actions and uncompacted time notes tabs both provisioned) in the same step (see [Calendar metadata sheets](#calendar-metadata-sheets) below) and prints its URL too:

```bash
create_calendar "Time Tracking"
```

Then set `GOOGLE_CALENDAR_ID` to the ID it prints. If the app hasn't been used to create a calendar yet — including the very first time you set this up — this is the step to run first.

If `GOOGLE_CALENDAR_ID` is *already* set when you run it, `create_calendar` doesn't create a new calendar at all — it just ensures the metadata spreadsheet and its tabs for that already-configured calendar instead (useful if you set this app up before the spreadsheet, or one of its tabs, existed). Either way, provisioning the spreadsheet/tabs themselves is a one-time, human-run bootstrap step just like the calendar itself — there's deliberately no MCP tool or CLI command for *that* (though there is for adding data to them once they exist — see [MCP tools](#mcp-tools) and [Calendar metadata sheets](#calendar-metadata-sheets) below).

### Configuration

The server reads its configuration from environment variables ([`rust/src/app.rs`](rust/src/app.rs), and [`rust/src/mcp/http.rs`](rust/src/mcp/http.rs) for the HTTP ones), rather than anything being hardcoded or committed:

| Variable | Required | Default | Meaning |
| --- | --- | --- | --- |
| `GOOGLE_CALENDAR_ID` | Yes | — | The calendar to operate on — must be the ID of a calendar this app created itself; see [Calendar access model](#calendar-access-model). Run `create_calendar` if you don't have one yet, or [set it up from a browser](#setting-up-google-access-from-a-browser). |
| `GOOGLE_OAUTH_CREDENTIALS_PATH` | No | `credentials.json` | Path to the OAuth client secret file — see [Google OAuth credentials](#google-oauth-credentials) above. Defaults to the gitignored local filename; override to something with real protections when deployed (see [Deploying](#deploying)). |
| `GOOGLE_OAUTH_TOKEN_PATH` | No | `token.json` | Path to the cached OAuth user token — see [Google OAuth credentials](#google-oauth-credentials) above. Defaults to the gitignored local filename; override to something with real protections when deployed (see [Deploying](#deploying)). |
| `MCP_TRANSPORT` | No | `stdio` | `stdio` runs the server as a subprocess a local MCP host spawns directly (Claude Desktop's local config, say). `streamable-http` runs it as a standalone HTTP server instead — set this when hosting it remotely (see [Deploying](#deploying)); the variables below only matter in that case. |
| `WORKOS_AUTHKIT_DOMAIN` | Only for `streamable-http` | — | The WorkOS AuthKit domain (e.g. `https://your-tenant.authkit.app`) that issues and signs bearer tokens for callers of this server — see [Deploying](#deploying). Unrelated to the Google OAuth variables above: this controls who's allowed to talk to *this* server, not this server's own credential to talk to Google. |
| `MCP_ALLOWED_USER_IDS` | Only for `streamable-http` | — | Comma-separated WorkOS user ids (`user_...`) allowed to use the server. Tokens for anyone else are rejected, and the server refuses to start without this — see [Deploying](#deploying). |
| `MCP_PUBLIC_URL` | No | derived from `RENDER_EXTERNAL_URL` | This server's own public MCP endpoint URL (e.g. `https://your-service.onrender.com/mcp`) — used as the OAuth resource identifier and the audience bearer tokens must carry. On Render this is derived automatically from `RENDER_EXTERNAL_URL` (which Render sets for you); set it explicitly elsewhere. |
| `MCP_CORS_ALLOWED_ORIGINS` | No | — | Comma-separated browser origins (e.g. `https://tracker.example.com`) allowed to call the `streamable-http` endpoint cross-origin, for a web-based MCP client like the Time Tracker web app. `http://localhost` and `http://127.0.0.1` on any port are always allowed, so local development needs nothing set. Safe to widen: the server authenticates by bearer token, never cookies, so a cross-origin page can't borrow the user's access. |
| `STATIC_SITE_DIR` | No | — | A directory holding a built web app (with its `index.html`) for the `streamable-http` server to serve at `/`, beside `/mcp` — see [Serving the web app](#serving-the-web-app). Unset, nothing is served there. |
| `ALLOWED_PROXY_EMAIL` | No | — | The service account of the IAP proxy in front of the `streamable-http` server: with `ALLOWED_HOST` and `PROXY_AUDIENCE` (all three, or none), every request must come through it — see [Behind an IAP proxy](#behind-an-iap-proxy). Required on Cloud Run for a build without sign-in. |
| `ALLOWED_HOST` | No | — | The `Host` the proxy forwards (e.g. `tracker.corp.example`; any port is ignored). |
| `PROXY_AUDIENCE` | No | — | The `aud` the proxy's tokens are minted for, exactly as they carry it (e.g. a GCP project address). |
| `PROXY_TOKEN_SIGNATURE` | No | — | The text the proxy leaves in place of the token's signature (e.g. `SIGNATURE_REMOVED_BY_GOOGLE`): set, a token must end in exactly that. Only with the three above. |
| `SETUP_TOKEN_SECRET` | No | — | A Secret Manager secret (`projects/<project>/secrets/<secret>`) that a [browser setup](#setting-up-google-access-from-a-browser) adds each new Google token to as a new version, as the service's own account (on Cloud Run). Unset, the setup page shows the token for you to keep. |
| `SESSION_SECRET` | No | — | Any long random text (32 characters at least) that seals the web app's sign-in cookie — see [Keeping the web app signed in](#keeping-the-web-app-signed-in). Unset, the web app signs in again on each page load. |
| `PORT` | No | `10000` | The port `streamable-http` binds to (always alongside host `0.0.0.0`, as every Render web service requires). Render sets this for you automatically. |

To supply these locally, copy [`.env.example`](.env.example) to `.env` and fill it in — the server and the tools read a `.env` in their working directory if there is one (a variable already set wins). `.env` is gitignored, so nothing personal ends up committed.

If this server is launched by an MCP host (Claude Desktop, Claude Code, etc.) instead of run standalone, set these same variables in that host's server config under its `env` field — no `.env` file needed in that case.

### Running the server

```bash
cargo run --release --manifest-path rust/Cargo.toml --bin time-tracker-server
```

With no `MCP_TRANSPORT` set it serves MCP over stdio, for a local MCP host to run as a subprocess: point the host's config at `rust/target/release/time-tracker-server` (with the [configuration](#configuration) in its `env`, or a `.env` in its working directory). See [MCP tools](#mcp-tools) below for what it exposes.

## Using it

What you call: the MCP tools, and the command-line utilities beside them.

### MCP tools

The server exposes the calendar as MCP tools ([`rust/src/tools/`](rust/src/tools/); a snapshot of their schemas is [`contract/tools.json`](contract/tools.json)):

| Tool | Signature |
| --- | --- |
| `list_events` | `(min_time, max_time) -> list[PublicEvent]` |
| `get_event` | `(id) -> PublicEvent` |
| `update_event` | `(updates: list[EventUpdate] \| None, creates: list[PublicEvent] \| None, cancels: list[EventCancel] \| None, allow_compacted_changes: bool = False, dry_run: bool = False) -> EventChangesResult` |
| `create_event` | `(events: list[PublicEvent], dry_run: bool = False) -> EventChangesResult` |
| `delete_event` | `(cancels: list[EventCancel], allow_compacted_changes: bool = False, dry_run: bool = False) -> EventChangesResult` |
| `get_actions` | `(statuses: list[ActionStatus] \| None) -> ActionList` |
| `get_action` | `(id_or_name: str) -> ListedAction` |
| `create_action` | `(action: Action) -> CreatedAction` |
| `update_action` | `(action: Action, clear_fields: list[ActionField] \| None) -> ActionChanges` |
| `get_action_groups` | `() -> list[ListedActionGroup]` |
| `get_action_group` | `(id_or_name: str) -> ListedActionGroup` |
| `create_action_group` | `(group: ActionGroup) -> CreatedActionGroup` |
| `update_action_group` | `(group: ActionGroup, clear_fields: list[ActionGroupField] \| None) -> ActionGroupChanges` |
| `delete_action_group` | `(group_id: str) -> DeletedActionGroup` |
| `get_people` | `(statuses: list[PersonStatus] \| None) -> list[ListedPerson]` |
| `get_person` | `(id_or_name: str) -> ListedPerson` |
| `create_person` | `(person: Person, facts: dict[str, dict[str, str]] \| None) -> CreatedPerson` |
| `update_person` | `(person: Person, clear_fields: list[PersonField] \| None, facts: dict[str, dict[str, str]] \| None) -> ListedPerson` |
| `get_fact_logs` | `(person_id: str, trait_id: str \| None, fact_id: str \| None) -> list[LoggedChange]` |
| `get_circles` | `() -> list[ListedCircle]` |
| `get_circle` | `(id_or_name: str) -> ListedCircle` |
| `create_circle` | `(circle: Circle) -> CreatedCircle` |
| `update_circle` | `(circle: Circle, clear_fields: list[CircleField] \| None) -> ListedCircle` |
| `delete_circle` | `(circle_id: str) -> DeletedCircle` |
| `get_locations` | `() -> list[ListedLocation]` |
| `get_location` | `(id_or_name: str) -> ListedLocation` |
| `create_location` | `(location: Location) -> CreatedLocation` |
| `update_location` | `(location: Location, clear_fields: list[LocationField] \| None) -> Location` |
| `delete_location` | `(location_id: str) -> Location` |
| `get_location_groups` | `() -> list[ListedLocationGroup]` |
| `get_location_group` | `(id_or_name: str) -> ListedLocationGroup` |
| `create_location_group` | `(group: LocationGroup) -> CreatedLocationGroup` |
| `update_location_group` | `(group: LocationGroup, clear_fields: list[LocationGroupField] \| None) -> ListedLocationGroup` |
| `delete_location_group` | `(group_id: str) -> DeletedLocationGroup` |
| `get_travel_times` | `(place_id: str \| None) -> list[TravelTime]` |
| `create_travel_time` | `(travel_time: TravelTime) -> CreatedTravelTime` |
| `update_travel_time` | `(travel_time: TravelTime, clear_fields: list[TravelTimeField] \| None) -> TravelTime` |
| `delete_travel_time` | `(travel_time_id: str) -> TravelTime` |
| `estimate_travel_time` | `(from_id: str, to_id: str, mode_id: str \| None) -> TravelEstimate \| None` |
| `get_habits` | `(statuses: list[HabitStatus] \| None) -> list[ListedHabit]` |
| `get_habit` | `(id_or_name: str) -> ListedHabit` |
| `create_habit` | `(habit: Habit) -> CreatedHabit` |
| `update_habit` | `(habit: Habit, clear_fields: list[HabitField] \| None) -> ListedHabit` |
| `get_goals` | `(statuses: list[GoalStatus] \| None) -> list[ListedGoal]` |
| `get_goal` | `(id_or_title: str) -> ListedGoal` |
| `create_goal` | `(goal: Goal) -> CreatedGoal` |
| `update_goal` | `(goal: Goal, clear_fields: list[GoalField] \| None) -> ListedGoal` |
| `delete_goal` | `(goal_id: str, if_version: int \| None) -> ChangedGoals` |
| `update_goals` | `(updates: list[GoalUpdate] \| None, creates: list[Goal] \| None, deletes: list[GoalDelete] \| None) -> ChangedGoals` |
| `get_traits` | `(statuses: list[TraitStatus] \| None) -> list[ListedTrait]` |
| `create_trait` | `(trait: Trait) -> Trait` |
| `update_trait` | `(trait: Trait, clear_fields: list[TraitField] \| None) -> Trait` |
| `get_scoring_defaults` | `() -> ScoringDefaults` |
| `set_scoring_defaults` | `(defaults: ScoringDefaults, clear_fields: list[ScoringLevel] \| None) -> ScoringDefaults` |
| `get_compaction_status` | `() -> CompactionStatus` |
| `get_compaction_schedule_hints` | `() -> CompactionScheduleHints` |
| `set_compaction_schedule_hints` | `(hints: list[ScheduleHint]) -> CompactionScheduleHints` |
| `get_circadian_rhythm` | `(from: str \| None, to: str \| None) -> CircadianRhythm` |
| `set_natural_wake_time` | `(date: str, time: str, note: str \| None) -> CircadianSettings` |
| `set_circadian_windows` | `(minimum_before_waking_minutes: int, dim_before_minutes: int, bright_after_minutes: int) -> CircadianSettings` |
| `get_health` | `(tool_name: str \| None = None, samples: bool = True) -> HealthReport` |
| `google_setup_link` | `() -> SetupLink` |
| `note` | `(noted_time: NotedTime) -> NoteWithId` |
| `get_notes` | `(include_compacted: bool = False) -> list[NoteWithId]` |
| `edit_note` | `(note_id: str, timestamp: datetime \| None, description: str \| None) -> NoteWithId` |
| `delete_note` | `(note_id: str) -> NotedTime` |
| `prepare_compaction` | `() -> CompactionContext` |
| `compact_notes` | `(updates: list[CompactionUpdate] \| None, creates: list[CompactionCreate] \| None, cancels: list[EventCancel] \| None, ignore_notes: list[str] \| None, proposal_id: str \| None, revision: int \| None, replies: list[FeedbackReply] \| None, new_actions: list[NewAction] \| None, new_people: list[NewPerson] \| None, new_locations: list[NewLocation] \| None, annotate_notes: list[NoteAnnotation] \| None) -> CompactionResult` |
| `get_proposal` | `(proposal_id: str \| None, since_revision: int \| None) -> Proposal` |
| `amend_proposal` | `(proposal_id: str, revision: int, updates: list[ProposalUpdate] \| None, creates: list[ProposalCreate] \| None, cancels: list[EventCancel] \| None, as_planned: list[str] \| None, notes: list[NoteEdit] \| None, additions: list[AdditionChoice] \| None) -> Proposal` |
| `add_proposal_note` | `(proposal_id: str, text: str, event_id: str \| None, at: datetime \| None, note_id: str \| None) -> Feedback` |
| `withdraw_proposal_note` | `(feedback_id: str) -> Feedback` |
| `confirm_proposal` | `(proposal_id: str, revision: int) -> ProposalResult` |
| `finish_proposal` | `(proposal_id: str) -> ProposalResult` |
| `prepare_judgments` | `(compaction_id: str \| None, redo: bool = False) -> JudgmentsDue` |
| `prepare_habit_judgments` | `(habit_id: str, since: datetime \| None, redo: bool = False) -> HabitJudgmentsDue` |
| `record_judgments` | `(compaction_id: str, judgments: list[Judgment]) -> JudgmentsResult` |
| `abandon_compaction` | `(proposal_id: str) -> CompactionResult` |
| `set_time_zone` | `(time_zone: str) -> str` |

**Batches of event changes.** `create_event`, `update_event` and `delete_event` each take several events at once, as one batch ([`rust/src/stores/event_changes.rs`](rust/src/stores/event_changes.rs)): `update_event` takes `updates` (an `EventUpdate`: the event's id and the fields to set, with its own `clear_fields`), `creates`, `cancels` (an `EventCancel`: an event id and `counts_against_follow_through`, required — a commitment dropped, or just a change of plan); to move events, update each with its new times. `create_event` takes only creates, and `delete_event` only cancels. An event can be in only one of them. **Nothing is moved to make room:** every event the batch creates or updates must end after it starts and must not overlap any other event, on the calendar or in the batch, so whatever's in the way is moved, shortened or cancelled in the same call. A batch that breaks this changes nothing, and the error says everything needed to send a valid one at once: the rule, every problem, and the calendar from the earliest time the batch touches through the end of that night, as the batch would leave it, its events starred and history marked. Overlaps between events the batch doesn't move or create are left alone, and an update that doesn't move an event isn't checked. Each returns an `EventChangesResult`: the events changed, and a `timeline` of them beside the events around them, drawn as compaction draws its plans; `dry_run` returns that without writing anything. Cancelling patches the event's `status` to `"cancelled"` rather than deleting it, as `Event.status` recommends for a recurring event's instance. **History is protected:** everything before the last compaction (its `now`, `get_compaction_status`'s `last_compaction`) is history. An event that started before then can't be changed or cancelled, and no event can be created, or moved, to start before then, unless `allow_compacted_changes` is set — which the tools say to set only when you've explicitly approved changing history — except that an event still going on then may run on (an update moving only its end, to no earlier than the last compaction). Refusals are logged like compaction's (see [Rejections are logged](#compacting-notes)).


Every event tool uses `PublicEvent`, not the server's whole event, as its input/output type — the event minus its internal fields, plus `is_cancelled` (which has no `Event` equivalent — it's derived from the hidden `status` field). `recurring_event_id` is visible but read-only, like the `effective_*` fields below: `PublicEvent.to_event` ignores it, so `update_event`/`create_event` can't change it; it's assigned by Google. Agents communicating with this MCP only see the fields in `PublicEvent`. `calendar_cli` still operates on the whole event and has full access to every field, since it's a human-run dev tool, not something the agent talks to.


Every event tool's `PublicEvent`s also carry a read-only `effective_priority`: the priority that applies, i.e. `Event`'s property of the same name: the event's own `priority`, falling back, when it has none, to the highest priority among all its actions (each action's own, or its nearest group's — filled in via `rust/src/stores/action_calendar.rs`'s `fill_in_from_actions`; see [Actions](#actions) below). `priority` itself stays the event's own value, and `update_event`/`create_event` ignore `effective_priority`, so sending a listed event straight back to `update_event` never copies its actions' priority onto the event — which would otherwise stop it following later changes to its actions.

`PublicEvent.action_ids` are what was done at an event, the first setting its color; it's how `create_event`/`update_event` tie an event to actions (`[]` removes them), and ids that aren't actions are refused with the closest matches suggested. `action_names` (their names, in the same order) and `event_label_id` (derived from the first action) are read-only. `PublicEvent.facts` are what compaction established about a past event (see [Compacting notes](#compacting-notes)); `update_event` can replace them whole, or clear them. Each person they name (with, for or noted, but the user) also gets a private property on the event, `cascading-time-tracker-person-<id>` = `1`, written and removed with the facts, so `list_events`' `person_id` lists a person's events over any span: from what's kept for the last 400 days, and Calendar's own `privateExtendedProperty` filter before that, without reading every event (`calendar_cli index_people` indexes those written before the index was).

`list_events`/`get_event` still don't surface a cancelled event at all: `list_events` omits it, and `get_event` raises a `ToolError`. But when an operation like `create_event` cancels an event as a side effect of making room, or `delete_event` cancels the event it was asked to remove, that cancellation is a direct result of the agent's own action, so it's worth surfacing rather than hiding — its `PublicEvent` comes back with the rest of its fields intact and `is_cancelled=True`. `is_cancelled` is read-only: `update_event` refuses to set it, so `delete_event` is the one way to cancel an event — and it says whether the cancellation counts against follow-through (`counts_against_follow_through`, `False` by default: a change of plan). There's no way to un-cancel an event through this API.

Calendar creation is deliberately *not* an MCP tool — see [Calendar access model](#calendar-access-model) — so the model can't create new calendars on its own; that's a one-time, human-run bootstrap step: `create_calendar`, or the [`/setup` page](#setting-up-google-access-from-a-browser) a person signs in to Google on (`google_setup_link` only hands out its link, and only while there's no working calendar).

The action, group, people, circle, location, habit and trait tools manage what events are tagged with and what traits are read from — see [Actions](#actions), [People, circles and locations](#people-circles-and-locations) and [Traits](#traits) below. Each kind has tools to list them all, get one by id or name (suggesting close matches when there's none), create one (returning the new id as `created_id`) and update one (whichever fields are given are set, and those in `clear_fields` blanked; ids never change). Action groups, circles, locations, location groups and travel times have no status, so they have delete tools; actions, people and habits are archived or deleted by status instead, so events naming them still make sense.

The `note` tool records a new time note (`rust/src/stores/notes.rs`'s `NotedTime`: a required `timestamp`, and an optional free-text `description` of what it marks) by appending it to this calendar's noted-times tab (via `NotedTimeSheet.append`, which writes only the new row — see [Calendar metadata sheets](#calendar-metadata-sheets) below), returning the note as recorded along with its id (`NoteWithId`: the note's timestamp and sheet row together, e.g. `2026-01-01T09:05:00+00:00#5`). A caller can't set a note's `compaction_id`; only compaction does. `get_notes` lists the notes that haven't been compacted yet, sorted by timestamp and each with its id (or all of them with `include_compacted`).

`edit_note` corrects an uncompacted note by id — a new `timestamp` and/or `description` (whichever is left out keeps its value; an empty `description` clears it) — and returns it with its id, which changes if its timestamp did. `delete_note` removes one, by blanking its row rather than deleting it, so no other note's id changes. Both refuse a stale id (the note was edited or removed since it was listed), an already-compacted note (change the calendar event it became instead), and a note in a compaction that's partway through being applied — that compaction stamps its notes last, so changing one midway would get the changed note stamped. A proposal that included the note is planned again when it's confirmed (confirming re-checks the notes), for the user to confirm that instead. Notes are otherwise turned into calendar changes by compacting them — see [Compacting notes](#compacting-notes) below.

Every label write reads the full label list, changes it in memory, and writes the whole thing back (the API has no way to touch a single label in place), which is a lost-update race if two callers do this concurrently. `CalendarClient.replace_event_labels` (what `Actions` builds every label change on) guards against that with the calendar's own `etag`: it's sent back as an `If-Match` precondition on the write, so a write based on a label list that's since changed fails with `EventLabelConflictError` (surfaced as a `ToolError`) instead of silently overwriting the other change. Confirmed empirically against the real API, since Google's docs only document `If-Match` for Events, not Calendars.

**A write sent again is made once, by its ids and versions.** Everything the app writes -- people, circles, locations and their groups, travel times, habits, traits, actions and their groups, notes -- has an id and a `version` that goes up by one each time it changes; proposals have their revision, and events Calendar's `etag`. A client may name what it creates with its own id (2 to 40 lowercase letters, digits and dashes; an event's, Calendar's form), so a create sent again -- its answer lost -- finds what it made. The rules are the same for every kind ([`rows::Versioned`](rust/src/sheet/rows.rs)): a create naming a free id makes it, one naming an item already as it gives it is given that item, and one naming an id used otherwise is refused; an update given the version it was made from is made at that version, given the item as it is at the next one if it's already as the update leaves it, and refused as a conflict (`_meta.conflict`, with the item as it is now) at any other; a delete given its version is made at that version, done if the item's gone, and a conflict if it's changed. Every update and delete of an item that has a version on record must say which version it was made from (its `version`, a delete's `if_version`, an event's `etag`), from every client, Claude included: one that doesn't is refused, saying to read the item again. An item saved before versions existed is version 0, and needs it all the same; its next write makes it 1. On a conflict the tools tell Claude to read the item again, make its change again on top when what changed elsewhere is in other fields, and otherwise stop and ask the user, never overwriting their change or putting back what was deleted without their OK. A refusal names every item that's changed (`_meta.conflicts`; `_meta.conflict` is the first), and when Calendar stops an `update_event` batch partway -- it writes each event on its own -- `_meta.partly` says which changes were written, so the batch can be sent again (what was written is given as it is; a create made without an id of its own would be made again).

There's deliberately no MCP tool or CLI command that creates the metadata tabs: each store creates its tab the first time it's used.

#### Why tools, not resources

MCP has both **tools** (model-controlled: the model decides when to call one, with whatever arguments it computes, as part of its own reasoning) and **resources** (application-controlled: a human typically browses and attaches one via the host's UI, like Claude Desktop's "Attach from MCP" picker). This server only uses tools, for two reasons:

- **Portability.** Resources depend on the host having built UI (or another bridging mechanism) for the model to reach them at all; a lot of MCP clients — agentic ones especially — only implement tool-calling and skip resources entirely. Tools work everywhere.
- **Fit.** The natural workflow here is model-driven, not human-browsing-driven: the model discovers an event's ID via `list_events`, then immediately wants to act on it — fetch details, update, delete. That's a tool-calling pattern (one tool's output, the `id` field, feeds directly into the next tool's input) with no need for a resource-URI layer in between. Nobody is going to browse a picker UI for an event by its opaque Google Calendar ID.

### Command-line utilities

The tools are built with the server (see [Setup](#setup)), into `rust/target/release/` (or run one with `cargo run --release --manifest-path rust/Cargo.toml --bin <tool> -- <args>`). Each reads the same [configuration](#configuration), a `.env` included.

[`create_calendar`](rust/src/cli/create_calendar.rs) makes the calendar this app needs — see [Calendar access model](#calendar-access-model).

[`probe <name>`](rust/src/bin/probe.rs) runs one of the probes: each finds out empirically, against Google, how its APIs behave where their docs don't say, or checks the server's own writes, on a scratch calendar it deletes afterward. If the calendar got a metadata spreadsheet, that's renamed after it ("… (safe to delete)") and trashed; trashing needs the Drive API enabled in the app's Google Cloud project, and without it the spreadsheet stays in Drive, renamed. `--keep` keeps both. What each found is in its comments.

- `cancelled_events [--days N] [--raw]` — what Google Calendar returns for your cancelled events. Nothing reads them from Calendar any more (`list_events` leaves them out, and the Cancellations tab records the ones that count). It lists the configured calendar's last days with and without `showDeleted`, and only reads.
- `clear_fields` — that clearing an event's fields (`clear_fields`) removes them, on events and series.
- `instance_cap` — how far Google expands a long recurring series (730 instances from its start, past which they aren't there at all), and what reaches the ones after.
- `instance_etags` — whether editing one instance of a recurring series on its own gives the series, and its other instances, a new etag, and that `update_event` changes several of its instances in one batch all the same.
- `label_lifecycle [--pause]` — what an event does when its label is removed, then added back.
- `other_client --client PATH` — whether another OAuth client (a web application's, for [`/setup`](#setting-up-google-access-from-a-browser)) can see the calendar `GOOGLE_CALENDAR_ID` names, which your usual client made: it signs in with that client in the browser (register `http://localhost:8765/` as one of its redirect URIs) into a throwaway token, and only reads.
- `metadata_tabs` — the actions, groups, people, circles and locations tabs end to end, and facts on events. It leaves its scratch spreadsheet in Drive, for you to trash by hand: this app can't.
- `series_edits`, `series_deletes`, `series_splits` — which of a recurring series' instances an edit or delete reaches, and ending a series Google split itself.
- `sync_tokens`, `sync_masters` — how `syncToken` listings expand recurring series (never-ending ones are capped at 730 instances from their start) and what each kind of edit sends in the next incremental listing, with and without `singleEvents`.
- `local_expansion`, `expansion_on_calendar` — that expanding recurring series locally ([`rust/src/google/expand.rs`](rust/src/google/expand.rs), from a listing with `singleEvents=false`) gives what Google's own expansion does, every field the server reads, etags included: on a scratch calendar with series of every kind, and (read only) on the configured one.
- `sheets_version` — whether a Sheets write says which version it made, and how Drive's file `version` moves with the server's writes.
- `server` — the server itself, over MCP against Google, on a scratch calendar: the stores, events, a whole compaction (a proposal, an edit, confirming, judging), a habit backfill and health. Run it before deploying a change you're unsure of.

[`calendar_cli`](rust/src/cli/calendar_cli.rs) is a dev tool for calling the calendar directly from a terminal, without going through an MCP host — useful for poking around or debugging.

```bash
# Events from 1 hour ago to 1 hour from now (the default window)
calendar_cli list

# Events from 30 minutes ago to 2 hours from now
calendar_cli list 30m 2h

# A single event by id
calendar_cli get <event-id>

# Set one or more properties on an existing event
calendar_cli update_properties <event-id> priority=1 location="Room A"

# Move/resize an existing event (refused if it would overlap another)
calendar_cli update <event-id> start=2026-01-01T09:30:00-05:00 end=2026-01-01T10:00:00-05:00

# Create a new event (refused if it would overlap another)
calendar_cli create summary="Focus block" start=2026-01-01T09:00:00-05:00 end=2026-01-01T10:00:00-05:00 priority=1

# Delete an event by id
calendar_cli delete <event-id>

# Index every event, back to the calendar's first, under the people its
# facts name (what list_events' person_id lists by): once, for events
# written before the index was. --dry-run says what it would change.
# A series' master is listed, not patched (a patch would reset its
# instances); one changed meanwhile fails -- run it again. A running
# server warns of each change it makes, as of any made outside it.
calendar_cli index_people --dry-run

# List this calendar's custom event labels, as Calendar itself stores
# them (each action in play holds one -- see the action commands below)
calendar_cli list_raw_labels

# Create a new event label -- background_color is required
calendar_cli create_raw_label background_color="#8e24aa" name="Design Work"

# Update an existing event label's color and/or name
calendar_cli update_raw_label <label-id> background_color="#d50000"

# Delete an event label by id
calendar_cli delete_raw_label <label-id>

# List the proposed and active actions (--status for others, --all for every status)
calendar_cli list_actions

# Create an action (its id is assigned; list_actions shows it)
calendar_cli create_action name="Play guitar" status=active priority=1

# Update an action's properties -- archiving frees its label
calendar_cli update_action <action-id> status=archived

# Blank properties instead (here, so it's in no group)
calendar_cli update_action <action-id> --clear group_id

# Tie an event to actions (the first sets its color), which also sets its label
calendar_cli update_properties <event-id> action_ids=<action-id>,<other-action-id>

# Record a note for right now -- description is optional
calendar_cli note 0s "Started focus block"

# A note for 30 minutes ago, with no description
calendar_cli note 30m

# List the notes that haven't been compacted yet, each with its id
calendar_cli get_notes

# Correct a note's description, or move it to 20 minutes ago / an exact time
calendar_cli edit_note "2026-01-01T09:05:00+00:00#5" --description "Started standup"
calendar_cli edit_note "2026-01-01T09:05:00+00:00#5" --ago 20m
calendar_cli edit_note "2026-01-01T09:05:00+00:00#5" --at 2026-01-01T09:10:00-04:00

# Delete a note
calendar_cli delete_note "2026-01-01T09:05:00+00:00#5"
```

`from`/`to` are each a duration relative to *now*, as [pytimeparse](https://pypi.org/project/pytimeparse/) reads them (e.g. `"1h"`, `"90m"`, `"2d"`, `"1:30"`), giving a window from `now - from` to `now + to`. Both are optional and default to `1h`.

`update_properties` takes one or more `key=value` pairs, each an event attribute (`summary`, `start`, `end`, `description`, `location`, `status`, `priority`, `event_label_id`, `action_ids`, `facts`, `judgments` — not `id`, since changing it would repoint the patch at a different event), and patches just those straight in, without fetching the event first: anything not mentioned is left as it was. `start`/`end` take an ISO 8601 datetime with a UTC offset (e.g. `2026-01-01T09:00:00-05:00`, or a trailing `Z`). `facts` is JSON as stored, e.g. `'{"locations":["l7k2qp"],"with":["p3x9aa"],"notes":{"self":"tired"}}'`, and replaces the event's facts whole.

`update` takes the same pairs (at least one of `start`/`end`; whichever is omitted is kept) and moves the event the way the `update_event` tool does: nothing else is moved to make room, so a new time that would overlap another event is refused, printing every problem and the events around them, and exiting non-zero. `create` takes them too (`summary`, `start` and `end` required) and creates the event the way `create_event` does. Both print the event as written.

For a recurring event, the id from `list`/`get` names one specific *instance*. To change a property for the entire series, use the `recurring_event_id` that `get` shows. See Google's [recurring events guide](https://developers.google.com/workspace/calendar/api/guides/recurringevents) for how instances and series relate.

`list_raw_labels`/`create_raw_label`/`update_raw_label`/`delete_raw_label` manage this calendar's event labels exactly as Google Calendar's API represents them — with no concept of priority: Calendar itself has no field for one, so they take only `background_color=value`/`name=value`. Labels are normally managed through actions, which leave any label that isn't an action's alone.

`list_actions` (proposed and active actions; `--status <status>`, repeatable, or `--all`), `create_action` and `update_action <action_id>` manage this calendar's actions, the same way the MCP tools do (see [Actions](#actions)), each printing the resulting actions one per line: id, status, and path. They take `key=value` pairs for an action's fields (`name`, `group_id`, `status`, `background_color`, `priority`, `note`); `update_action` also takes `--clear <attribute>`, repeatable.

`note` takes how long ago the note is for (a duration, like `list`'s; `0s` for right now) and an optional description. `get_notes` lists every uncompacted note with its id. `edit_note <note_id>` takes `--ago` (a duration before now) or `--at` (an ISO 8601 time, local if it has no UTC offset), and/or `--description` (`""` clears it); `delete_note <note_id>` removes the note. Both refuse a compacted note, a stale id, or a note in a compaction that's partway through being applied, printing why and exiting non-zero.

## How it works

The ideas behind the tools.

### Calendar metadata sheets

Each calendar this app manages has one shared **calendar metadata spreadsheet** ([`rust/src/sheet/mod.rs`](rust/src/sheet/mod.rs)), titled "Calendar Metadata (do not edit by hand)" — one tab per kind of Sheet-backed data this app keeps for that calendar. Only the server should change it: change what's in it through the tools. A spreadsheet made under the old title, "Calendar Metadata", is renamed when the server starts, and so is one renamed by hand.

The server keeps its own copy of every tab it reads ([`rust/src/google/kept.rs`](rust/src/google/kept.rs)), for as long as it runs: the first read of a tab is one request, later reads come from memory, and a write sends only the rows it changes (nothing at all when nothing changes), keeping the copy up to date. Every 5 minutes (`TIME_TRACKER_SHEETS_REFRESH`) a background thread reads every kept tab in one request and compares it with the copy. Whatever was changed by hand — a cell edited, a row inserted or removed, a tab deleted — is put back as the server keeps it (a deleted tab is made again with its id, title and rows), and the server warns of it: `get_health`'s `sheet_warnings` lists each time (the tab, the cells changed — what was found and what was put back — and whether it was put back), kept in the Health tab across restarts; and while any came in the last 7 days, the MCP handshake and every tool result carry a `_meta` flag, `"time-tracking/sheetWarnings": {"recent": <how many>, "latest": <when>}`, for the app to show a banner. The refresh gives way to tools: it reads without the write lock, leaves a tab written while it was reading for the next refresh, and puts things back only when no tool is writing. The Health tab isn't checked. A server that starts reads the spreadsheet as it is, so an edit made while no server runs is taken as it stands. Today it holds:

- **Actions** and **Action Groups**, **People** and **Circles**, **Locations**, **Location Groups** and **Travel Times** — one row per item, read by header name (see [Actions](#actions) and [People, circles and locations](#people-circles-and-locations) below). Ids are short and assigned; a list or object (a person's circles, their traits) is JSON in its cell. A cell edited by hand while no server ran that can't be read as its column's kind (a priority that isn't a whole number, JSON that isn't JSON) makes its tab unreadable until it's fixed: every tool that reads the tab refuses, naming the tab and each such cell by row and column.
- **Traits** — one row per trait: id, name, status, definition, parts (JSON) and icon (SVG). See [Traits](#traits) below.
- **Trait Examples** — one row per example of a trait done well: its trait, when, who and what. See [Traits](#traits) below.
- **Outcome Goals** — one row per goal: id, title, parent, deadline, status and its history (JSON), and the rest. See [Goals](#goals) below. (Not the **Goals** tab, which the old goals, replaced by actions, may have left.)
- **Compaction Schedule** — when the user's scheduled routines (compacting notes, answering the notes left on a proposal) usually run: one row per hint, its `time` ("HH:MM", 24-hour, in the calendar's time zone) and an optional `label` ([`rust/src/stores/schedule.rs`](rust/src/stores/schedule.rs)). Nothing runs at them: a routine sets them with `set_compaction_schedule_hints`, the whole list at once, and the user's app reads them with `get_compaction_schedule_hints` to fetch soon after each, so it has what the routine made.
- **Scoring Defaults** — how scores combine wherever nothing says otherwise: one row per level (`traits`, `circles`, `habit_layers`), its `scoring` an aggregation as JSON ([`rust/src/stores/scoring.rs`](rust/src/stores/scoring.rs); see [Traits](#traits)). Set with `set_scoring_defaults`, read with `get_scoring_defaults`.
- **Natural Wake Times** — when the user woke naturally: one row per revision, its `date` ("YYYY-MM-DD"), `time` ("HH:MM", 24-hour, in the calendar's time zone) and an optional `note` ([`rust/src/stores/circadian.rs`](rust/src/stores/circadian.rs); see [Circadian rhythm](#circadian-rhythm)). Set a date at a time with `set_natural_wake_time`; rows dated more than 366 days before the newest are dropped.
- **Circadian Windows** — how long the windows around the temperature minimum are: one row per setting (`minimum_before_waking_minutes`, `dim_before_minutes`, `bright_after_minutes`), its `minutes`. Empty until `set_circadian_windows` sets them; until then, and for any row missing, the defaults apply (120, 360 and 240).
- **Health** — the server's health metrics ([`rust/src/health.rs`](rust/src/health.rs)), for `get_health` to give back to graph: one row per series, its samples compactly encoded (about a kilobyte for a hundred). Each tool's last 100 calls -- when each ended, how long the tool's own work took, how long the whole request took (auth and transport included, when it came over HTTP), and whether it succeeded; the server's resident memory, sampled after each call and each background refresh of what it keeps and kept per interval at its highest (a minute: `MEMORY_INTERVAL_SECONDS` in [`rust/src/health.rs`](rust/src/health.rs), which `get_health` reports as `memory_interval_seconds` for the app to go by), for the last 500 intervals anything happened in -- with what made it up (`memory-parts`): an estimate of each kept Sheet tab and of the kept calendar (the heap blocks each holds, as glibc's malloc sets them aside: [`rust/src/heap.rs`](rust/src/heap.rs), checked against a counting allocator by [`rust/tests/memory_estimates.rs`](rust/tests/memory_estimates.rs)), the rest being the rest of the server, for `get_health` to give as each sample's `parts`, and the app to stack; and its last 100 starts (there's one server, so each after the first is a restart -- a crash or a deploy). A call is recorded in memory, a few microseconds' work; a background thread writes what changed every 30 seconds, and as the server exits, holding a lock of its own rather than the one tools' writes hold, so it never makes a tool wait. A `source` column leaves room for the app's own series. The `sheet-warnings` row holds the last 100 hand edits the server found in the spreadsheet, as JSON.
- **Noted Times** — time notes: three columns, **Timestamp**, **Description** (optional) and **Compaction ID** (blank until the note has been compacted; see [Compacting notes](#compacting-notes)). A note's id is its timestamp and row together, and stamping a note verifies its row still holds that timestamp — which also catches a row shifted by garbage collection (below), not just a hand edit.
- **Compactions** — the write-ahead journal of note compactions: one row per fact (each proposal's revisions, each decision, each calendar change with its before/after state and whether it's been applied, and the user's edits and feedback). See `rust/src/stores/journal.rs` and [docs/compaction-proposals.md](docs/compaction-proposals.md).

Both the Noted Times and Compactions tabs only ever grow, so each keeps itself under a row budget (50 for notes, 100 for compactions) by physically deleting old, no-longer-needed rows once it goes over — trimming it to half that (25 and 50), so the very next append doesn't set it off again. That keeps both small enough to read whole, in one request each, every time (Google Sheets throttles read requests to 60 a minute). `NotedTimeSheet.garbage_collect` (run before `note` appends a new one) deletes already-*compacted* notes, always keeping the one with the latest timestamp (the next compaction shows it as context), and `CompactionJournal.garbage_collect` (run as each compaction step starts) deletes finished compactions and proposals, oldest first and wherever they are in the tab, always preserving the open proposal and the most recently *stamped* compaction (its `now` anchors the next round — see [Compacting notes](#compacting-notes)); of the open proposal's replaced revisions, it keeps the newest three whole and only the first row of older ones. The notes tab stops at the first row it can't safely delete, so an unusually large uncompacted backlog, or an unusually long-lived proposal, can leave a tab over budget rather than lose something still needed. Deleting rows also shrinks the tab's grid, and a write past the end of the grid fails, so whenever garbage collection leaves a tab with fewer than 1000 rows in all (`calendar_metadata_sheet.MIN_TAB_ROWS`, what Sheets gives a new tab), empty rows are added at the bottom to make up the difference.

**Finding a tab doesn't rely on its title or position.** Both the spreadsheet and each tab within it are located by a stable tag instead, so renaming a tab (or the spreadsheet itself), or reordering tabs, never breaks the app's ability to find the right one again:

- The spreadsheet's id is recorded directly on the calendar itself, via `CalendarClient.get_calendar_metadata`/`set_calendar_metadata`: since the Calendars resource has no dedicated field for arbitrary app metadata (confirmed against the API reference — unlike Events' `extendedProperties`), these embed a small `[cascading-time-tracker:key=value]` marker as its own line in the calendar's `description`, clearly delimited from whatever human-readable text is already there, and guarded by the calendar's `etag` exactly like the event-label writes below.
- Each tab is tagged with Google Sheets [developer metadata](https://developers.google.com/workspace/sheets/api/guides/metadata) — a `sheet-role` key (`actions`, `uncompacted-time-notes`, ...) attached to that tab's `sheetId`, `PROJECT`-scoped so only this app's own OAuth client can see or query it. `SheetsClient.create_sheet_metadata`/`find_sheet_id` are the low-level calls; `calendar_metadata_sheet.ensure_tab` is what everything else uses — find the tagged tab, or create (and tag) a new one if there isn't one yet.

**A tab's title and color are purely a visible cue for you, not how the app finds it again.** Every tab this app manages gets a human-readable title and the same tab color, set once at creation, so you can tell at a glance which tabs it's using when you open the spreadsheet — but since the actual lookup is by tag, you're free to rename a tab (or the spreadsheet) afterwards without breaking anything.

### Actions

Actions replaced goals: an action is a verb for what the user is doing in a moment ("play guitar", "eat a meal"), and events are tagged with them. Groups roll actions up ("Creative" → "Guitar" → "play guitar") for targets and finding one's way around, but aren't actions themselves: no event can be tagged with one, and actions are always the leaves.

- **Each action reserves one event label.** Active actions always hold theirs; proposed ones (made by the assistant and not yet reviewed) hold theirs while there's room among the calendar's 200; archived and deleted ones don't, and get the same label back if they're made active again. A label is named after its action and colored with its own `background_color`, else its nearest group's, else its priority's color (its own or inherited, from the [priority labels](#event-colors)); that's its `effective_color`, and the priority its events take is its `effective_priority`. Labels that aren't any action's — Calendar's own unnamed ones, and the labels of the goals actions replaced — are left alone, but for the four [priority labels](#event-colors). A change that would need more labels than the calendar has room for for its active actions is refused before anything is written.
- **Events do actions.** `Event.action_ids` (a private extended property) records which; the first decides the event's label (`rust/src/stores/action_calendar.rs`). Calendar rejects *inserting* an event with a label it doesn't have, but accepts re-sending one an existing event already has, so an update keeps an archived action's own label on an event that already carries it. An event's actions are only ever the ones stored: one never given actions does none, whatever label it carries (one picked in Calendar, say).
- **Priority is inherited.** An action without its own priority takes its nearest group's, and an event without its own takes the highest (lowest-numbered) among its actions'. `Event.action_priority` holds what it inherits (filled in on read, never written), and `effective_priority` — what compaction and the time summaries read — combines the two.
- **Names are unique**, ignoring case: among actions (whatever their status) and, separately, among groups — an action may share a group's name. Deleting a group moves its actions and groups up into its own enclosing group.

### People, circles and locations

- **People** are who the user spends time with: a name, a `context` that tells them apart ("met at salsa" — a name and context together are unique), a status (`active`, `archived` or `deleted`), the `circles` they're in, their `traits` (which traits apply to them, and their own parts for any — see [Traits](#traits)), and their summary of each trait fact (`facts`, see [Traits](#traits)). The user is always one of them, with the id `self`, whether or not the People tab has a row for them.
- **Circles** are groups people belong to ("Family"), a person belonging to any number; names are unique. Deleting a circle takes its people out of it. Each has a `kind`, set when it's made and never changed: a plain `circle` (the default) stands for its members, and a `community` stands for itself, as a group, like a person. An event's or goal's `with_ids` and `for_ids` can name either: a plain circle names every member it has now, but those in its entry's `except` (`{"circle_id": ..., "except": [...]}`; a bare id works too), each taking its share of an event whole, as a person does, while naming a community assumes none of its members. Everything that asks who was at an event or who a goal is with -- judgments, cancellations counting against follow-through, `list_events`' `person_id` -- goes through one function, `Circles::attendees` ([`rust/src/attendees.rs`](rust/src/attendees.rs)), by who's in each circle now. A member can't be with while their circle is for, or the other way round. A community is a subject in its own right, as a person is: it has `traits` (checked as a person's), trait facts (summaries, and Claude's logs on events), judgments under its own id, `cancelled_events`, goals and habits (`circle_id`) -- and its score is its own traits', never its members' (so it takes no `scoring`); a plain circle takes no traits. People and communities alike are `Subject`s ([`rust/src/stores/people.rs`](rust/src/stores/people.rs)), which judgments, cancellations and trait facts go by.
- **Follow-through counts what the user cancelled**, not what's cancelled on the calendar (a deleted series, a reshuffled plan, a merge). A cancellation is recorded ([`rust/src/stores/cancellations.rs`](rust/src/stores/cancellations.rs)) in the **Cancellations** tab, one row per person per event, when a compaction's `cancel` decision (it didn't happen) is applied, or `delete_event` is called with `counts_against_follow_through` — and only for the people a follow-through part matches, as the event was planned: the user and everyone it was with (`with_ids`) for a `with` part, everyone it was for (`for_ids`) for a `for` part, and only an event of the part's `action`, if it has one. The compaction timeline lists each such cancellation at the end of its day, under `Follow-through:` (`✗`, with whom it counts against). A row recorded by mistake can be deleted from the tab by hand, with no server running; rows are kept for 490 days. `get_people` and `get_person` return each person with theirs (`cancelled_events`, newest first).
- **Locations** are where events happen: a unique name, a `hint` for recognizing when an event or note refers to it, a `map_location` -- an address, a place's name or a link -- that the app opens for an event there with no location of its own, and the location group it's in (`group_id`).
- **Location groups** gather locations: a neighborhood, a city. A group can be inside another (`group_id`), and a location is in at most one group, so they form a tree; `get_locations` and `get_location_groups` give each one's `path` through it ("New York › Brooklyn › Home"), and compaction is sent each grouped location's path. Group names are unique (a location may share one), a group can't be inside itself, and a group's id is never a location's, so either can be named by id where both are taken. Deleting a group moves its locations and groups up into its own enclosing group.
- **Travel times** ([`rust/src/stores/travel_times.rs`](rust/src/stores/travel_times.rs)) are rough estimates of how long it takes to get between two places, each a location or a location group: `times`, each a `mode_id` (an action or action group: "Drive", "Transit") and `minutes`, or `minutes` to `max_minutes`; and a `note`. One counts both ways unless it's `one_way`, and only one travel time can say how long each way takes: a two-way one, and a one-way one for a way that's different. `estimate_travel_time` answers from the most specific: the places themselves, or else the groups they're in, the fewest steps out first -- and of those, the same steps out on each side, so it's the same either way round -- and a one-way travel time before a two-way one between the same places. Given a `mode_id`, it takes the travel time with a time for that mode, or else for its nearest action group that has one. Deleting a location or location group deletes the travel times from or to it.
- **Habits** ([`rust/src/stores/habits.rs`](rust/src/stores/habits.rs); the design is in [`docs/habits.md`](docs/habits.md)) are what the user wants to do well, rated by traits as a person is: a unique name, the action or action group whose events they're about (`action_id` — only the user's events with that action, or any action under that group, are in scope, as the actions and groups are when it's used), a status (`active`, `archived` or `deleted`), a `note` (what it's for, and what doing it well looks like) and `traits`, as a person's: every active trait by default, and their own parts — their own rubrics — for any. They live in the **Habits** tab. An event in a habit's scope is judged for it as for a person there, under `habit:<id>` (see Traits below), and a cancel that counts is recorded against it as against the user; `get_habits` returns each habit's `cancelled_events`. A habit made, or given a new rubric, has its settled events judged only when the user asks: `prepare_habit_judgments` gives a backfill of them (a `backfill_id`, and what's due, as `prepare_judgments` gives a compaction's), and `record_judgments` records them by that id. Habits form a graph: each one's `foundations` are the habits (`habit:<id>`) it's built on, checked for unknown ids and cycles; a person or circle is on it by their habits (`person_id`, `circle_id`); see [`docs/habits.md`](docs/habits.md).

### Goals

Goals ([`rust/src/stores/goals.rs`](rust/src/stores/goals.rs); the design is in [`docs/goals.md`](docs/goals.md)) are outcomes the user means to reach and can mark done -- an ongoing practice with no "done" is a habit instead. Each has a title, an optional `expected_minutes` (a guide to compare the time spent with, never enforced), a `deadline` (a date, due at the end of that day, or a date and time, in the calendar's time zone; needed while active), a status (`inactive`, `active`, `done`, `missed` or `obsolete`) with its `history` of changes, a `description` and `definition_of_done` (each with its format: `plain`, `html` or `markdown`; without one, HTML if it has tags, else plain text) and `attribution_hints`, a guide for telling which events are for it. A goal can sit under another (`parent_id`) to any depth, a sub-goal being a piece of its parent (`required` if the parent needs it done); a sub-goal is due no later than its parent and expected to take no longer, can't be active under an inactive parent, and can't be open under a done, missed or obsolete one. `update_goals` changes several at once, checked whole -- so a goal can be closed while its open sub-goals are closed, moved or deleted in the same call -- and refuses a call that breaks a rule rather than changing anything to make it fit. They live in the **Outcome Goals** tab.

Events are tagged with goals apart from their actions, people and places: an event's `goals` are its goal shares, each a goal with a fixed share of the event (`minutes`), a percent of what the fixed shares leave, or neither (the whole event). They're kept in the event's private properties as `goal_shares` ("a b=45m c=30%") -- not the old goals' `goal_ids`, which old events may still carry. A write is refused if its shares don't fit the event; read back, minutes are cut to fit an event shortened since, and goals deleted since are left out. The assistant tags an event with a goal only when the goal is open, has `attribution_hints`, and the event clearly matches them -- never guessing for one without hints -- choosing the most specific goal (a sub-goal over its parent). Compaction does it as it settles events' facts: `prepare_compaction` lists the open goals with hints (`goals`), and `compact_notes` takes goal shares on its updates and creates, written when the proposal is applied.

### Traits

How the user wants to be with people (and with themselves): Thoughtful, Reliable, Creative, Adventurous and Generous to start with. Nothing about a trait is hard-coded.

- **The Traits tab** of the metadata spreadsheet holds each trait's id (a slug of its first name, never changed), name, status (`active`, `off` or `archived`), definition, parts (JSON), scoring (JSON) and icon. It's created and seeded the first time it's needed, and `create_trait`/`update_trait` check a trait before saving it ([`rust/src/stores/traits.rs`](rust/src/stores/traits.rs)'s `trait_problems`), so a bad part is refused rather than silently unrated.
- **Icons.** A trait's `icon` is SVG markup the app draws for it, tinted to fit where it's drawn (black or white on an event's block, the theme's text colour elsewhere), so it must be one colour: every `fill` and `stroke` (attribute or inline `style`) `currentColor` or `none`. `create_trait`/`update_trait` refuse one that isn't, saying which rule it broke ([`rust/src/stores/icons.rs`](rust/src/stores/icons.rs)): at most 8192 characters, well-formed XML whose root is an `<svg>` with a `viewBox`, no `<script>`, `<foreignObject>`, `<image>`, `<style>`, `<a>` or animation elements, no `on*` attributes, and `href` and `url(...)` only to a `#fragment` within it. One edited by hand into one that breaks a rule is listed among the trait's `problems`, and `get_traits` leaves it out. Clear it with `clear_fields: ["icon"]`.
- **Examples.** Stories of the user or someone else embodying a trait well ([`rust/src/stores/trait_examples.rs`](rust/src/stores/trait_examples.rs)), kept in the **Trait Examples** tab, one row per example: its `trait_id` (a trait), `when` (the day, `YYYY-MM-DD`), who did it -- `person_id` (a person, `self` for the user, or a community) and/or `who` (in words, for someone not in People) -- `what` they did and `why` it embodies the trait (each at most 2000 characters), and the `event_id` of the calendar event it happened at, if there's one. Made with `create_trait_example` (its id made by the server, or the client's own), changed with `update_trait_example` (version-checked; `clear_fields` for `person_id`, `who` and `event_id`) and deleted with `delete_trait_example`; `get_trait_examples` lists them newest first, by trait or by the events they happened at. Traits are archived, never deleted, so a trait's examples stay with it. The app marks the events they happened at with the trait's icon. Compaction proposes them too: `prepare_compaction` lists the active traits, and when a note tells of a trait done well, `compact_notes`' `trait_examples` proposes one -- checked, shown to the user with the proposal (`get_proposal`'s `trait_examples`), dropped or changed in review (`amend_proposal`'s `trait_examples`), and created when the proposal is applied (see [docs/compaction-proposals.md](docs/compaction-proposals.md)). Judging is shown them to calibrate by: `prepare_judgments` and `prepare_habit_judgments` give the latest five of each trait being judged (`examples`: `{trait id: [{when, who, what, why}]}`, `who` the person's name or the words given), most recent first.
- **Parts.** Each part is one of `judgment` (each event judged by the assistant against a `rubric`, on a scale of `ratings` such as `{"0": "routine", ..., "3": "adventurous"}`, from the `facts` it names: `action`, `action_history`, `location`, `location_history` (the history ones with a `lookback_days`, 30 by default), `general_notes`, and the trait's own facts as `fact:<id>` (its summary of the person, as it is now)), `continuity`, `count`, `duration`, `follow_through`, `spacing` (a clock each event of its `action` resets to `max_gap_hours`, stopped during its `exceptions`' events and then set to their `reset_hours`) or `schedule` (when its `action`'s events happen: each of its `days` scored by a window `from`–`to` -- an event that `starts` or `ends` in it, or how much of it they've `covered`, less `slack_minutes` -- over its last `window_days`, 7 by default). Every part has an `id`, and can take an `engagement_type`: `with` (the default; the events the person was at) or `for` (what was done for them while they weren't there). A part's id is made when it's added (six random letters and digits) and never changes, and its judgments and weight are kept under it, so deleting a part never hands its judgments to another. Parts kept before they had ids take the names they had then -- `judgment`, `judgment#2`, ... by their place among their kind -- so the judgments already kept under those still find them; that, and moving a part's old `weight` into its trait's scoring, happens as a tab is read, and is saved with its next write. `continuity`, `count`, `duration` and `follow_through` can take an `action` (an action or action group id), to count only its events. `get_traits` describes each.
- **Per person.** A person's `traits` ([`rust/src/stores/people.rs`](rust/src/stores/people.rs)) select which traits apply to them (`"select": "all"` or a list of trait ids) and can replace a trait's parts for them alone (`"parts": {"reliable": [...]}`), so each person keeps their own cadences. Without it, every active trait applies, as the Traits tab has it. A habit's `traits` are the same. A person's `traits` can also give them prompts of their own for a trait's facts (`"facts": {trait id: {fact id: {"summary_prompt": {"text", "how"}, "log_prompt": {...}}}}`): `replace` (the default) keeps their summary by their text in place of the trait's, `append` by the trait's with theirs after it. Compaction is given the prompts each person's facts go by, saying whose they are; an override of a fact its trait no longer has is let go of when the person is next saved. A habit's traits have none.
- **Scoring.** How scores combine is set where they combine, and checked and kept by the server, which never scores ([`rust/src/stores/scoring.rs`](rust/src/stores/scoring.rs)). A judgment part's `scoring` says how its judgments combine: by event or by duration (`weight_by`), their mean or a percentile (`statistic`), and only the best, worst or most recent events or hours (`limit`, `limit_by`). Everywhere else it's an aggregation -- `statistic`, `weights` (by id), `limit` and `limit_by` (best or worst), `cap_below` and `missing` -- for a trait's parts (its `scoring`, weights by part id; or for one person, their traits' `part_scoring` for it), a person's or habit's traits (their traits' `scoring`), a circle's people (its `scoring`), and failing those, the Scoring Defaults tab. `get_scoring_defaults` describes each field.
- **Facts.** Traits are read off the facts compaction establishes for each event (see [Compacting notes](#compacting-notes)).
- **Trait facts.** A trait's `facts` are what it keeps about each person it applies to, for its judgments: each `{id, name, summary_prompt, log_prompt?}` (the id made from the name, and never changed). Each person's summary of each ([`rust/src/stores/person_facts.rs`](rust/src/stores/person_facts.rs)) is kept in the **Person Facts** tab, one row per person and fact, at most 50,000 characters (a cell). Compaction rewrites a summary whole, in `compact_notes`' `fact_summaries`, only beside a log of what changed in the facts of the event whose notes showed it (`logs`, at most 500 characters each), and the user reviews both with the proposal; once it's applied, each log is also indexed in the **Fact Logs** tab, one row per event, person and fact, for `get_fact_logs`. The user can set a summary themself (`update_person`'s `facts`), with no log. A judgment part names a trait fact as `fact:<id>`; `prepare_judgments` gives each person's summaries of the facts their parts name (`facts`), as they are after the event. The seeded Thoughtful trait has a `what_matters` fact ("What matters"), which its parts judge from; like any fact, it can be changed or removed.
- **Scores.** The client scores each person's traits itself, from the calendar: their events' judgments, facts and actions, and their cancellations (`get_people`), combined as their scoring says. The server keeps no scores.
- **Judgments complete a compaction.** Once its facts are written, each event with facts is judged ([`rust/src/compaction/judgments.rs`](rust/src/compaction/judgments.rs)) for each person it was about — the user (`self`) and everyone there, for a trait's `with` judgment parts; everyone it was done for, for its `for` parts — against every judgment part of the traits that apply to them — and for each of the user's habits it's in the scope of, for their `with` parts, under `habit:<id>`, its note standing in for what matters. Nothing about judging is sent before the user approves the plan. The applied compaction's result carries the plan's final `timeline` and, beside it, the judgments due (`judgments`), in one compact list: each event with the people it was about and the parts to judge for each (`<trait id>/<part id>`), then each of those parts once — its rubric and ratings, keyed `<trait id>/<part id>`, or `…@<person id>` for a person's own parts — and each person's history (what they did and where) over the days their parts look back. The events are judged as that timeline shows them, and each judgment's request id is `<event id>/<person id>/<trait id>/<part id>`. The model makes them all itself, never asking the user — a rating and one succinct line of reasoning each — and records them with `record_judgments`; the compaction isn't complete until every one is, and `prepare_compaction` and `get_compaction_status` say so (`judgments_pending`). They're kept on the event (`Event.judgments`, JSON in private properties like facts) by person, trait and part, with the scale they were rated on; nothing rolls them up yet. `prepare_judgments(redo=True)` hands them back, with the judgments made, to redo one with more context, and `update_event` can overwrite a rating by hand.

**`get_compaction_status()`** says when notes were last compacted into the calendar, and which note was the latest compacted.

### Event colors

An event's color is its label's. An event doing actions gets its first action's label (see [Actions](#actions) above); one without an action's label gets its priority's: four labels, "Priority 0" to "Priority 3", reserved for that ([`rust/src/stores/groups.rs`](rust/src/stores/groups.rs)) -- its own priority's, or else its actions', or else priority 2's. They have fixed ids, are made the first time they're needed, and count against the calendar's 200 labels. The server checks they're there once per run, not on every write; if one has been removed since, and Calendar refuses an event for it, they're added back and the event sent again. They start out as:

| Priority | Color |
| --- | --- |
| <=0 | `#e1e1e1` (gray) |
| 1 | `#fbd75b` (yellow) |
| 2 (and none) | `#a4bdfc` (the calendar's default blue) |
| >=3 | `#7ae7bf` (soft green) |

**`get_priority_colors()`** lists them; **`update_priority_color(priority, color)`** recolors one, and with it every action's label that takes its color from that priority (an action or group with no color of its own, nor its groups'), returning those actions as `affected_actions`.

The server never writes an event's own `colorId`: it overrides the label's color, and writing one -- even clearing it -- can drop the event's label.

`event_label_id` (the API's own `eventLabelId` field) is derived from the event's actions (see [Actions](#actions) above) and is read-only to the MCP tools; `calendar_cli`'s `update_properties` can still set it directly (`event_label_id=<label-id>`). Calendar itself tolerates an existing event pointing at a label that's since been removed (it keeps the id, and the event can still be updated), but it rejects *inserting* an event with one. So a created event's label always follows its actions, and one a compaction plan creates that names a removed label quietly drops it rather than failing the whole commit. A `create` decision in compaction naming an unknown label fails its dry run. Updating an event doesn't check its label.

### Circadian rhythm

The user's body clock, from the time they wake naturally ([`rust/src/stores/circadian.rs`](rust/src/stores/circadian.rs), [`rust/src/tools/circadian.rs`](rust/src/tools/circadian.rs)). **`set_natural_wake_time(date, time, note)`** records that they woke without an alarm at `time` on `date`; it applies from that date on, until a later one (one per date: setting a date again replaces it). From a day's wake time come:

- its **temperature minimum**, the low point of the body clock: `minimum_before_waking_minutes` (120) before waking, so it can fall the evening before;
- the **dim window**, the `dim_before_minutes` (360) before the minimum, when bright light and hard exercise shift the schedule later;
- the **bright window**, the `bright_after_minutes` (240) after it, when bright light and exercise hold the schedule or shift it earlier.

**`set_circadian_windows`** sets the three lengths. **`get_circadian_rhythm(from, to)`** gives the wake times (each with its own date's minimum as a clock time) and the windows' lengths, and, given a range of days (at most 400), each day's minimum and windows as instants in the calendar's time zone, as events are given. The arithmetic is on instants, so a window across a daylight saving change is an hour longer or shorter on the clock. The user's app shades its timeline with the windows; routines can plan around them -- winding down in the dim window, getting outside in the bright one. No second calendar is kept: the windows are derived each time.

### Compacting notes

Notes are jotted down as things happen ("leaving for salsa early to prep", "done with dinner"), and they're sparse: you note what's notable, not every event boundary. Compacting realigns the day's planned events to those notes: the past becomes fact, and whatever the notes show running into what follows moves it, as the plan says. **Silence means on schedule.** A past event that no note contradicts is recorded exactly as planned. A missing start or end note never makes an event disappear or merge into its neighbor.

Reading free-form text is a job for a model, and the MCP client already is one — so the server has no LLM of its own. Instead the work is split. The client compares the notes to the plan and decides what changed; the server validates those decisions and does everything risky deterministically, previewably, and recoverably.

**The flow.** A compaction is a *proposal* the user confirms: "this is what happened, from the last compaction to now". Claude proposes it — on a schedule, as a Claude routine, or in a conversation — and the user reviews it in the app, where they confirm it, edit it, or leave Claude feedback, which Claude answers with a revised proposal. Only the user's confirmation applies it. The design, and the contract the tools enforce, are in [docs/compaction-proposals.md](docs/compaction-proposals.md).

1. **`prepare_compaction`** (read-only) returns every day from the last compaction up to now, notes or not — each note with an id that is its timestamp and sheet row together (`2026-01-01T09:05:00+00:00#5`) and a shortlist of nearby planned events as `candidates` — plus those days' planned events, a **`timeline`** showing the two side by side (below), and instructions for the next step. A backlog of more than a week takes more than one round, oldest first; notes written after now wait for the next.
2. **`compact_notes(updates, creates, cancels)`** takes the model's decisions, as `update_event` takes a batch: an update for each event the notes show happened differently (or settle the facts of), a create for each that wasn't planned, and a cancel — counting against follow-through or not — for each that didn't happen. It validates them, plans the changes, writes the plan to the journal as a proposal (or, with the open proposal's `proposal_id` and the `revision` it started from, a new revision of it), and returns it with the resulting `timeline` — **without touching the calendar**. Claude can't apply it.
3. **In the app**, the user reviews the proposal (`get_proposal`) and confirms it (`confirm_proposal`), edits it (`amend_proposal`: their edits are laid over Claude's decisions in every later revision), or leaves Claude a note (`add_proposal_note`), which blocks confirming until Claude's next revision answers it. Confirming plans it again: if anything changed since, that's a new revision to confirm instead; otherwise it's applied.

**One span, from the last compaction to now.** One compaction takes on everything from where the last one stopped up to now, notes or not, and plans it together, as one span, which you review whole; the timeline heads each calendar day it takes in with its date. It runs to now, however much of a day that is: a round in the evening settles the evening, and the night is settled by the next one, in the morning. A night's sleep is an event like any other, with one decision at most. The model judges which note, if any, marks waking up: making it the night's `end_note` moves its end there, so a 05:30 "woke up early" ends it early, and an 08:30 "finally up" late. A note in the night that doesn't end it ("can't sleep") is just added to the night's description. If you slept in, the morning the night now runs over is the span's too: a past event under it, or one still to come that it reaches, is an overlap the plan names for the model to resolve, never silently pushed along. A night you didn't sleep at all is cancelled. Applying the compaction applies the whole span, then stamps its notes; if it stops partway, what's done stays done, and `finish_proposal` carries on from there.

**Or up to a time you choose.** Asked to compact only so far — yesterday, say, the next morning — `prepare_compaction` and `compact_notes` take a `through` (no later than now, and after the last compaction) that ends the span there instead: everything above holds with `through` in place of now. Notes written for later wait for the next round, an event still going on at `through` (last night's sleep, at midnight) is settled up to it, and nothing past it can be decided (`past_through`). The proposal keeps to it (`requested_through`, in the journal and in `get_proposal` and `prepare_compaction`'s `proposal`): Claude's later revisions, and the scheduled routine's, run to it rather than on to now, until a later `through` — Claude's, when you ask, or your extension in the app (`amend_proposal`'s `through`) — moves it; it can't be cut short (`not_extended`). Once it's applied, the next round starts where it stopped.

**Which events are offered: the compaction window.** The span starts where the last compaction stopped — its `now` — or, before there's been one, at the start of the day the oldest uncompacted note falls in (midnight), as that note may end something that began before it. A backlog of more than a week is taken a week at a time: the span ends exactly a week after it starts, and the next round carries on from there. Whatever an earlier compaction already settled isn't offered again — and nothing after it is skipped, notes or not: time that went to plan is confirmed as planned. The events offered — the *compaction window* — are those that overlap the span, and those that start within the hour after it ends (a note may start one early: "starting lunch" at 11:45, with lunch planned at noon). The one event that ended within 15 minutes before the compaction window starts is offered too, so an event the last compaction closed off ("done reading", or last night's sleep) can still be stretched. The latest compacted note, however long ago it was written, comes along as `previous_note` — context only, for what was going on as the window began — and the timeline shows it too, beside when the last compaction ran.

**Historical notes revisit what's settled.** A note written for a time before the last compaction — jotted down after the fact, at a past time — doesn't move the span: it starts where it would without it. The note goes with this round's notes, and the settled event it falls within (as a note's text is placed, below) is *revisited*: offered with the round's events, first, with `revisited` set (in `prepare_compaction`'s `events` and the proposal's), and shown at the head of the timeline under its date, marked `revisited`. It's settled whole: the decisions can change what happened at it — its actions, facts, goals and summary, the note's text added to it, and the trait facts the note shows (logged on it) — but not when, nor whether: moving its start or end, cancelling it or merging it is refused (`compacted`), for the user to change with `update_event` if they say so. An update that doesn't mention it leaves it as it was, the note's text added. Once the proposal is applied, the revisited event's judgments are cleared (the journal keeps which events a revision revisits, `revisits`), so it's judged again on what it now says, with the round's other events. A historical note that falls within no event is stamped with the rest, its text added nowhere.

**Decisions** (`updates`, `creates` and `cancels`, which the server turns into `EventDecision`s):

- an update (`CompactionUpdate`, an `event_id`): it happened. Each edge stays where it was planned unless the update moves it: `start_note`/`end_note` (a note id) sets that edge to the note's time and links the note to it; `start`/`end` gives an explicit time (alongside a note, when the note gives a time relative to itself — "leaving 15 minutes early"). It also takes `summary` (rename it) and `annotate` (add text to its description). **Compaction records the past:** the model's decisions reach no further than the span's now — no time later than it, and nothing about an event that starts at or after it unless an update brings its start before now — so a note about a later event ("skipping the gym tonight") changes nothing, and a reschedule asked for in chat uses the event tools (refused as `past_through`, in `rust/src/compaction/compactor.rs`'s `past_through`). Your edits in the app may go further: an end you set may run past `through`. One moved (or created) past the span's events takes in the events it lands among as the span's (`cut`, in `rust/src/compaction/compactor.rs`); what no decision reaches stays outside. An event that starts after now hasn't happened, so it records no facts — one moved there from the past loses those it had, and its judgments — and it isn't judged.
- a cancel (`EventCancel`, an `event_id` and `counts_against_follow_through`): it didn't happen — counting against follow-through if you dropped it, not if the plan changed for another reason.
- a create (`CompactionCreate`: `summary`, a start and an end — each a time or a note): something unplanned happened.
- **Not remembering where one event ended and the next began** is an update growing one (renamed after both, if you like) and a cancel of the other that doesn't count. The model is told to do this only after you've confirmed it — never just because the notes are sparse.

**Actions and facts.** Compaction establishes each past event's facts, which traits are judged from later: what the user was doing (its **actions**), where it was, who was there, who it was for, and a subjective note on each person who was there (`self` for the user) — whatever might help judge it later. `prepare_compaction` sends every active and proposed action (their groups left out), every active person and every location, to settle them from -- and the open goals that have attribution hints (`goals`: id, title, path and hints), the only ones it tags events with, by those hints (see [Goals](#goals)). Updates and creates take `goals` (goal shares, as `update_event` takes them), `action_ids` (the first setting the event's color; for an update, leaving them out keeps them, and `[]` clears them) and `facts` ([`rust/src/facts.rs`](rust/src/facts.rs): `location_ids` (usually one place; several when it moved between them), `with_ids`, `for_ids`, `notes`, and `commute` -- true for getting from one place to another, which needs no location of its own -- replacing the event's facts whole). For a past event with no actions, `suggested_action_ids` are those of the latest event with the same title in the previous 4 weeks. When an action, a person or a place isn't there yet, the model adds it in the same call — `new_actions`, `new_people` and `new_locations`, each with a `ref` like `new:ukulele` that the updates and creates use in place of its id — rather than by separate tools, so the user confirms them with the plan; they're created when it's applied (or found again, if a commit is resumed), and every ref is replaced by the real id as events are written. The user can settle one sooner in the app, without confirming the rest (`amend_proposal`'s `additions`): create it now, say it's one already there, or drop it. Facts are stored in the event's private extended properties as JSON, split across several when they're long. Unknown or deleted actions, people and locations that aren't there, and refs that aren't added are all refused at the dry run.

Notes that don't set an edge have their text added to the description of the event they fall within (with their time), so they survive compaction. `compact_notes`'s `ignore_notes` lists any that shouldn't be added, and `annotate_notes` any that belong with another event; the user can change either for a note in the app (`amend_proposal`'s `notes`). Google Calendar silently cuts a description longer than 8,192 characters (`MAX_DESCRIPTION_BYTES`, counted as UTF-8 bytes to be safe), so a plan that would grow one past that is rejected, naming the notes to leave out.

**What happens to the rest of the calendar** (all in `rust/src/compaction/plan.rs`'s `plan_compaction`). Every resulting past event — decided, or untouched and so on schedule — is settled: once the compaction is stamped, everything before its `now` is history. Nothing is written on an event to say so, so an event that happened as planned isn't written at all. **Only what's happened is settled:** an event still going on is settled up to now — its start, and its lasting until now, are fact — and it can run on past its planned end; the next compaction says where it ended. A later compaction keeps to what an earlier one settled: it can't move the start of an event that started before the last compaction, end it before then, or cancel or merge it away (refused as `compacted`), though its end can run later; nor can any event it places run back over one before its window (refused as an `overlap`). `prepare_compaction` gives such an event a `history_until`: how far it's settled. Each event a compaction settles is also given the priority its actions give it then, as its own `priority`, unless it has one: actions' priorities change often, and what happened keeps the priority it had. **The proposal is a layer over the calendar.** Every decided event — kept with its times, created or merged into, by the model or by you — overwrites the plan under it: if dinner's noted end runs into the reading planned after it, the reading is *cut* to start there; an event run right over is *covered* (cancelled, counting against follow-through as a cancel does); one a decided event falls inside is *split* around it, its later piece a new event like it. These are *implied*: worked out from the layer on every plan (`imply` in `plan.rs`), never stored as decisions, each change saying what did it (`implied_by`; in the timeline and the proposal's events, `cut_by` or `covered_by`). The proposal's `layer_end` is where the layer ends: `through`, or later where the last decided event going on at `through` ends. The proposal's `events` end with the layer: a planned event nothing changed that starts at or after `layer_end` isn't listed (the app draws it from the calendar), while what the layer cut, split or covered is, however late. Two decided events that overlap are still refused — the same refusal, from the same code, as a batch of event changes (see [MCP tools](#mcp-tools)): every problem, and the day as it would leave it — and so is one run over what an earlier compaction settled, or over a revisited event: a note can't eat into what last night's compaction settled of the night. A covered event's follow-through can be answered by you (`amend_proposal`'s `follow_through`): the answer cancels nothing and applies only while the layer covers it. While a proposal is open, the event tools check writes against the calendar with the layer on top -- one under a decided event is refused (`under_layer`), one into time the layer freed is allowed -- and those the layer bears on are listed in the proposal's `calendar_edits`, with what each will overlap once the layer is gone; abandoning the proposal leaves them as they are.

**Moving bedtime** is moving the night's start, like any other event's. A later bedtime just leaves the evening free; an earlier one cuts whatever runs past it. Its end is your wake-up time: moving it later, to the note that marks waking, covers or cuts the morning's events it now runs over.

**The timeline** (`rust/src/timeline.rs`) is the notes and events in time order, so you can see which note moved which event and which notes just describe what was going on. It's plain data — each note with the edges it set or the event it was added to, each event with its planned and resulting times and a status (`on_schedule`, `adjusted`, `new`, `cancelled`, `merged`, `planned`) — for a client that can draw it, plus `text`, a fixed-width rendering for one that can't — one column, 40 characters wide so it reads on a phone, each moment's notes followed by the event edges at it:

```
17:00 ┌ Work
18:15 ● Leaving for salsa early to prep
     →├ Salsa prep · new
18:30 ├ Google Salsa class
19:00 ● Learned the cross-body lead
        ↳ Google Salsa class
19:30 ├ Dinner
20:10 ● Done with dinner
     →└ Dinner ends · +10m (was 20:00)
     →├ Reading · +10m (was 20:00)
20:30 ┄┄ now ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄
21:00 └ Reading ends
```

`→` marks an edge the note just above it set, and `↳` the event a note's text was added to. A past event with no tag happened as planned; `+`/`−` is how late or early an edge was, and `⇢`/`⇠` how far a whole event moved. Each event's actions go on the line under it (`◆` had, `◇` being given), then its facts — where, with whom, for whom, then a line per person's note (`▸` had, `▹` being set) — each action's total time follows the events, and a short legend ends it. Long lines wrap, indented under their text.

**Safety.** Before anything is applied, the whole proposal — the decisions, and every step with its before-state — is written to the **Compactions** tab (see [Calendar metadata sheets](#calendar-metadata-sheets)). Confirming first checks the notes and calendar still match what was proposed, then applies the steps — sent to Calendar in batches of up to 50, one HTTP request each, which Calendar answers step by step — and checks off together, in one Sheets write, the ones that applied; a failure partway leaves the journal showing exactly which did, and `finish_proposal` finishes only what's left. (If it dies between applying steps and checking them off, finishing applies them again, which changes nothing.) A write that can never succeed (its event was deleted meanwhile) marks the revision `failed`, and what's left of it is proposed again, for the user to confirm. Created events get deterministic ids (Calendar accepts a caller-chosen id), so a retried create can't duplicate. Each day's notes are stamped compacted only after everything for that day applied, so nothing is lost if it dies. While a compaction is unfinished a new one is refused until it's finished or `abandon_compaction`ed (steps already applied stay applied).

**Changing a proposal.** Nothing touches the calendar until it's confirmed, so a proposal you don't like costs nothing: edit it in the app, or tell Claude what's wrong — a note in the app, or in a conversation — and it calls `compact_notes` again with corrected decisions. Every change is a new revision, and only the newest can be confirmed, so a stale one can't be applied by mistake. Once a compaction has been applied, its events are ordinary events: adjust them with `update_event` like any other.

**Rejections are logged.** Every compaction or event tool call refused with a `ChangeError` (a `CompactionError` is one) — `compact_notes`, `get_proposal`, `amend_proposal`, `add_proposal_note`, `withdraw_proposal_note`, `confirm_proposal`, `finish_proposal`, `edit_note`, `delete_note`, `prepare_judgments`, `record_judgments`, `abandon_compaction`, `create_event`, `update_event`, `delete_event` — logs one warning line naming the tool, the categories of mistake it held, and the full message: `compaction rejected: tool=compact_notes categories=overlap,unknown_note: ...`. Each problem is tagged where it's found (`rust/src/compaction/plan.rs`'s `Problem`) — `overlap`, `unknown_note`, `unknown_event`, `duplicate_decision`, `nonpositive_length`, `malformed_decision`, `note_after_now`, `description_too_long`, `compacted`, `duplicate_change`, `unknown_event`, `facts`, `actions`, `additions`, `stale`, `open_compaction`, `judgment`, and a few for refused state changes — so the logs show which instructions a model gets wrong, and how often.

There's no CLI command for this: comparing the notes to the plan needs a model, which is what the MCP client is.

## Deploying

Hosting the server where other people, apps and Claude.ai can reach it.

### On Render, with WorkOS sign-in

Wherever it's hosted, the server compresses what it sends, gzip or Brotli, to a client that accepts either ([`rust/src/mcp/http.rs`](rust/src/mcp/http.rs)'s `compression`): bandwidth is what a host like Render limits, and JSON shrinks to a tenth or so (the tool list, from about 700 KB to under 90). That's each reply on `/mcp` too, though it's an event stream, but not the `GET /mcp` stream held open, which is never written to; and not images, or anything under 256 bytes.

Hosting this remotely (e.g. on [Render](https://render.com/)) involves **two independent OAuth concerns** — don't confuse them:

1. **This server's own credential to talk to Google** (`credentials.json`/`token.json`, already covered above) — who *this app* is, as far as Google Calendar is concerned.
2. **Who's allowed to talk to *this server*** — once it's reachable at a public URL instead of spawned locally as a subprocess, that URL alone is no longer enough access control. This is what `MCP_TRANSPORT=streamable-http` and WorkOS AuthKit below are for.

A [`render.yaml`](render.yaml) blueprint is included, covering the build/start command and plain env vars. The build and start commands are [`scripts/render-build.sh`](scripts/render-build.sh) and [`scripts/render-start.sh`](scripts/render-start.sh) (set in the dashboard as `bash scripts/render-build.sh`/`bash scripts/render-start.sh` if the service wasn't created from the blueprint), so changing how the server builds or starts is a commit, not a dashboard edit. Two things still need to be done by hand in Render's dashboard regardless (a blueprint can't express either):

**1. Google Calendar credentials** (unchanged from before): don't put `credentials.json`/`token.json` in the repo or a regular env var — Render's **Secret Files** feature is built for exactly this: add each file under the service's Environment tab, and Render mounts it at `/etc/secrets/<filename>` at runtime, separate from your source and the regular env var list.
- Run `create_calendar` locally first — it needs an interactive browser for the OAuth consent flow, so it can't run on Render itself. This both generates `token.json` and creates the dedicated calendar in one step; paste the resulting `token.json` into the Secret File, and set `GOOGLE_CALENDAR_ID` on Render to the ID it printed.
- Or skip `create_calendar`: deploy with `credentials.json` but no token, connect from Claude.ai (below), and [set Google access up from a browser](#setting-up-google-access-from-a-browser) — ask for a `google_setup_link`, sign in, then paste the token it shows into the Secret File and set `GOOGLE_CALENDAR_ID` to the ID it shows. The same link is how to replace a token that stops working, later.
- Secret File mounts may be read-only, so `token.json`'s refresh-and-rewrite (see [Google OAuth credentials](#google-oauth-credentials) above) is best-effort by design — a failed write there just means the next process restart refreshes again from the same cached refresh token, which Google doesn't rotate on a normal refresh.

**2. A WorkOS account, configured for AuthKit**, to authenticate *callers* of this server. This app never issues tokens or holds a password itself — over `streamable-http` it's only an OAuth *Resource Server*, checking that a request's bearer token was really issued by WorkOS for this server ([`rust/src/mcp/http.rs`](rust/src/mcp/http.rs) does the actual JWT/JWKS verification). WorkOS AuthKit is the *Authorization Server*: it's what Claude.ai's connector UI talks to when it discovers this server needs auth, dynamically registers itself as a client, and runs you through the login/consent flow — none of that is code in this repo. **You don't create or configure any OAuth application/client yourself** — Claude.ai registers its own at connect time, which is the entire point of Dynamic Client Registration/CIMD below.

To set that up:

1. Sign up at [workos.com](https://workos.com/) — there's nothing else to create; skip straight to the dashboard settings below.
2. Under **Connect → Configuration**, turn on **"Allow MCP clients to authenticate using Dynamic Client Registration (DCR) or Client ID Metadata Document (CIMD)"** — this is required: it's off by default, and it's what lets Claude.ai register itself as a client automatically. This same page is where you add this server's deployed URL plus `/mcp` (e.g. `https://your-service.onrender.com/mcp`) as a **Resource Indicator** — mark it as the default one.
3. Find your AuthKit domain under the **Domains** section of the dashboard sidebar (a separate section from Connect, easy to miss). In a Staging environment WorkOS auto-assigns one that looks like `https://your-tenant.authkit.app`; in a Production environment you'll instead see a **Configure AuthKit domain** button to set one up. Set `WORKOS_AUTHKIT_DOMAIN` on Render to that value.
4. Find your own WorkOS user id on the **Users** page of the dashboard (it looks like `user_01ABC...`), and set `MCP_ALLOWED_USER_IDS` on Render to it. This is what keeps the server yours: a token WorkOS issued only proves *someone* signed in to your AuthKit environment, and depending on your WorkOS settings, anyone may be able to sign up there. The server rejects tokens for any other user (and logs their id, which is another way to find yours: try connecting, then check Render's logs), and refuses to start if this isn't set. To also stop strangers creating accounts at all, turn off sign-ups in WorkOS's Authentication settings.

**Staging is fine to stay on** for a personal tool like this one — don't feel pushed toward Production just because it's the other option. Per WorkOS's own [Staging vs. production environments](https://workos.com/docs/authkit/environments) docs, Staging is "fully functional and secure," and the only things gated behind Production are a custom AuthKit domain (cosmetic — `*.authkit.app` works identically otherwise) and billing details. Production's SLA/"customer-facing traffic" language in WorkOS's terms is aimed at real multi-tenant SaaS products serving external customers out of staging by mistake; it doesn't really describe a single hobbyist authenticating only themselves. The billing requirement is also moot in practice for this project either way — what actually gets charged is SSO/Directory Sync connections, features this project never touches (it only uses Connect/OAuth).

Don't try to test this by visiting the AuthKit domain directly in a browser — that's AuthKit's own generic hosted sign-in page (it'll ask you to log in and then complain about a missing sign-in callback), a completely different, unrelated flow that really does expect a manually-configured application. It has nothing to do with the MCP/DCR setup above. The real test is connecting from Claude.ai (below): Claude.ai itself constructs the correct authorization request, with its own dynamically-registered client id and redirect URI, so there's nothing to configure or test by hand first.

With both in place, set `MCP_TRANSPORT=streamable-http` (already in `render.yaml`) and deploy. `MCP_PUBLIC_URL` doesn't need setting explicitly on Render — it's derived from `RENDER_EXTERNAL_URL`, which Render provides automatically.

Local development is entirely unaffected by any of this: the server with no `MCP_TRANSPORT` set (the default) runs over stdio, and none of `WORKOS_AUTHKIT_DOMAIN`/`MCP_PUBLIC_URL` is read in that case.

### Connecting from Claude.ai

Once deployed, add it under claude.ai's **Settings → Connectors → Add custom connector**, using your server's URL plus `/mcp` (e.g. `https://your-service.onrender.com/mcp`). Claude.ai takes it from there — discovering that the server requires auth, finding your WorkOS AuthKit project, registering itself as a client, and walking you through the login/consent flow — before it can call any tool.

Claude.ai shows a custom connector with its host's favicon. The server serves the app's icon (the Android and web apps' launcher icon) at `/favicon.svg`, `/favicon.png` and `/favicon.ico`, and lists it as `icons` in `initialize`'s `serverInfo` (see [`rust/src/mcp/icon.rs`](rust/src/mcp/icon.rs)). An `onrender.com` host may be shown with Render's favicon instead, so for the icon to show, serve the server from a domain of your own: add it under the service's **Settings → Custom Domains**, point a CNAME for it at the service's `onrender.com` host, set `MCP_PUBLIC_URL` to its `/mcp` URL, add that URL in WorkOS (**Connect → Configuration**) as a Resource Indicator and make it the default, then add the connector with that URL — or remove and re-add it, and sign the app in again. Tokens are good for one URL only: WorkOS issues them for its default Resource Indicator, and the server takes only those for `MCP_PUBLIC_URL`, so until the two match, signing in fails.

### Browser-based clients

A client running in a web page (like the Time Tracker web app) can't talk to AuthKit's registration and token endpoints directly: AuthKit answers them without CORS headers, so the browser hides the responses. For those clients only, this server offers `POST /oauth/register` and `POST /oauth/token`, which forward the request to the same endpoints under `WORKOS_AUTHKIT_DOMAIN` and return AuthKit's response unchanged (see [`rust/src/mcp/http.rs`](rust/src/mcp/http.rs)). Nothing to configure in WorkOS: the web client still registers itself through DCR, just via this server. Its origin does need to be allowed by `MCP_CORS_ALLOWED_ORIGINS` (localhost always is). Claude.ai and the native apps never use these routes.

### Keeping the web app signed in

A page can't keep a token safely: whatever it stores, a script in it can read and carry off, so the web app used to keep its tokens in memory and sign in again on each page load. With **`SESSION_SECRET`** set, it signs in through this server instead, and stays signed in with a cookie ([`rust/src/mcp/session.rs`](rust/src/mcp/session.rs)):

- **`POST /session`** takes the authorization code the app got from AuthKit (JSON: `code`, `code_verifier`, `redirect_uri` and `client_id`), trades it for tokens at AuthKit, and sets them as the cookie `time_tracker_session`: sealed (ChaCha20-Poly1305, with a key derived from `SESSION_SECRET`) and `HttpOnly`, so the page never sees them. Only a user in `MCP_ALLOWED_USER_IDS` gets a cookie (a 403 for anyone else); AuthKit's refusal passes through as it is.
- **`/mcp` takes the cookie in place of a bearer token.** The server opens it, checks the access token as it would a bearer token, and once that has expired refreshes it at AuthKit with the refresh token inside, setting a new cookie on the answer. A request with the cookie must come from an allowed origin (`MCP_CORS_ALLOWED_ORIGINS`, this server's own, or localhost): browsers send `Origin` with every request but a `GET`, so a form on another site can't act as the user. A bearer token, when there is one, is taken instead.
- **`GET /session`** says whether the browser is signed in (a 204, or a 401), and **`DELETE /session`** signs it out by dropping the cookie.
- A session lasts **7 days unused**: each use within that renews the cookie (hourly, not on every request), and one that has ended, can't be refreshed, or was tampered with is dropped (a 401, with the cookie cleared), so the app signs in afresh. WorkOS's own session limits apply underneath.

The server keeps no sessions: every instance with the same `SESSION_SECRET` opens any cookie, a restart signs no one out, and changing the secret signs every browser out at once. Set it to any long random text (32 characters at least; `openssl rand -base64 48` makes one) -- the blueprint has Render generate one. Without it, the routes aren't served and the app signs in again on each page load, as before.

Cookies travel only same-site, so the app must be served from the same site as this server: by the server itself ([below](#serving-the-web-app)), or from a subdomain of the server's domain (`app.example.com` beside `mcp.example.com`), named in `MCP_CORS_ALLOWED_ORIGINS`. From another site (GitHub Pages' own domain, say) the cookie would be third-party, which browsers drop. A build that skips sign-in has no sessions.

### Serving the web app

The server can serve the Time Tracker web app itself, from the same origin as `/mcp`: build it (`flutter build web` in the client repo) and point `STATIC_SITE_DIR` at the result, e.g. `STATIC_SITE_DIR=/srv/time-tracker/build/web`. The app then calls `/mcp` on its own origin, so it needs no `MCP_CORS_ALLOWED_ORIGINS` entry, and it works behind whatever hostname a proxy gives it. It works in both kinds of build: with sign-in, the app is public (it holds no secrets) and signs in as usual; [without sign-in](#without-sign-in-behind-a-corporate-proxy), the proxy in front signs people in to both.

The server refuses to start if the directory has no `index.html`. What it serves ([`rust/src/mcp/http.rs`](rust/src/mcp/http.rs)):
- **The endpoints come first.** `/mcp`, the protected-resource metadata and the OAuth proxy answer as always; the site only gets the paths they don't.
- **The site's files,** for a `GET` or `HEAD`, with their content types (`application/wasm` included) and `Last-Modified`, each marked `Cache-Control: no-cache` so a browser revalidates and a new deploy is picked up at once. Nothing outside the directory is served, and directories aren't listed.
- **Compressed,** as everything the server sends is (below).
- **`index.html` for any other page a browser loads** (a request that accepts `text/html`), so the app's own paths survive a reload. Anything else — a script or asset that isn't there, any other method, and anything under `/.well-known/`, which MCP clients probe for sign-in — gets the same `404` as without a site.

Copy a new build over the directory to deploy it; the server needn't restart.

### Setting up Google access from a browser

Over HTTP, the server can get its Google token — or a new one, when the old stops working — from a browser, instead of from `create_calendar` on a machine of yours ([`rust/src/setup.rs`](rust/src/setup.rs)). Ask for a link with the `google_setup_link` tool (from Claude, say: "give me a Google setup link"), open it, and sign in with Google; the server takes on the token at once:
- **With no calendar** (`GOOGLE_CALENDAR_ID` unset), it makes this app's calendar and its spreadsheet, as `create_calendar` does, and shows the calendar's id — set `GOOGLE_CALENDAR_ID` to it, or a restart starts over.
- **With one**, it checks the new token can see that calendar before taking it on: signed in with another account (or another OAuth client — see below), it's refused, and the old token stays.
- Either way it keeps the token: with `SETUP_TOKEN_SECRET` (below), in Secret Manager itself; otherwise it shows the token, to keep as the server's `token.json` (on Render, paste it into the Secret File; elsewhere, wherever `GOOGLE_OAUTH_TOKEN_PATH` points). It writes it to `GOOGLE_OAUTH_TOKEN_PATH` itself too, if it can — a read-only secret mount can't be, so keep it, or the next restart has only the old token.

The tool gives a link only when there's something to set up: when Google access works, it refuses, and so does `/setup`. Whoever can call the tool can set up the server's Google access, so it's exactly as protected as the server's tools: WorkOS sign-in, or the [IAP proxy](#behind-an-iap-proxy). The link works once, for 10 minutes; the setup it starts belongs to the browser that opened it (an HTTP-only cookie) and lasts 15 minutes. The pages are never cached, and the token is never logged.

It signs in with the OAuth client in `GOOGLE_OAUTH_CREDENTIALS_PATH`, so the server needs `credentials.json` too:
- **A web application's client** (Google Cloud Console → Credentials → OAuth client ID → "Web application") sends the browser straight back: register `<this server's URL>/setup/callback` (e.g. `https://your-service.onrender.com/setup/callback`) as one of its authorized redirect URIs.
- **A desktop app's client** (the kind `create_calendar` uses) can only send the browser back to `localhost`, where nothing answers: the page tells you to copy the address the sign-in tab lands on, and paste it in to finish.

**On Cloud Run, the server can keep the token in Secret Manager itself**, with nothing to copy: set `SETUP_TOKEN_SECRET` to the secret mounted at `GOOGLE_OAUTH_TOKEN_PATH` (its `latest` version, e.g. `--set-secrets=/secrets/token.json=time-tracker-google-token:latest`, `GOOGLE_OAUTH_TOKEN_PATH=/secrets/token.json`), and let the service's own account add versions to that one secret:

```bash
gcloud secrets add-iam-policy-binding time-tracker-google-token --member=serviceAccount:<the service's account> --role=roles/secretmanager.secretVersionAdder
```

A setup then adds the new token as the secret's next version, as that account (its token comes from the metadata server: no key is kept anywhere), and the page shows the version instead of the token. The running server uses the token at once; a new instance reads the `latest` version as it starts. Old versions stay until you destroy them (`gcloud secrets versions destroy`) — Secret Manager's free tier covers six. If the write fails (a missing role, say), the setup still finishes, and the page says why and shows the token to add by hand.

A calendar belongs to the app that made it (`calendar.app.created`), and whether that means the OAuth client or its whole Cloud project isn't documented. Before switching an existing calendar to a new web client, check with [`probe other_client --client <its credentials.json>`](#command-line-utilities): if the new client can't see the calendar, keep using the client that made it (a desktop app's, with the paste).

### Without sign-in, behind a corporate proxy

For a network where a proxy in front of the server already signs people in, the server can be built to skip WorkOS altogether:

```bash
AUTH_DISABLED=true cargo build --release --manifest-path rust/Cargo.toml --bin time-tracker-server
```

`AUTH_DISABLED` is read when the server is **built**, not when it runs ([`rust/src/auth_mode.rs`](rust/src/auth_mode.rs), [`rust/build.rs`](rust/build.rs)): `true`, `1` or `yes`, in any case, turn sign-in off, and anything else leaves it on. A binary built without it always requires WorkOS sign-in, whatever its environment says. Setting `AUTH_DISABLED` in the environment of a normal build just logs that it's ignored.

Such a build trusts every request as the server's single user, token or not, and it makes this hard to miss:
- **It won't run on Render.** It refuses to start if `RENDER_EXTERNAL_URL` is set, so the public deployment can't lose its sign-in. On Cloud Run (`K_SERVICE` set) it runs only [behind an IAP proxy](#behind-an-iap-proxy).
- **It needs no WorkOS settings.** `WORKOS_AUTHKIT_DOMAIN` and `MCP_ALLOWED_USER_IDS` aren't read, and it logs any that are set as ignored.
- **It says so.** It logs a warning at startup and for every new session, and tells every client in the MCP handshake: a `_meta` flag, `"time-tracking/authDisabled": true`, for clients to check (the Time Tracker app shows a banner for it), plus `instructions` and a server title ending "(sign-in off)" for people to read. `get_health` reports `"auth": "disabled"` instead of `"required"`.
- **It offers nothing to sign in with.** There's no protected-resource metadata, no `WWW-Authenticate` challenge, and no OAuth proxy.

The proxy's own header isn't read: the server can't tell who's behind it, and doesn't need to, since it serves one user. CI builds and tests this variant on every PR (`cargo test (AUTH_DISABLED)`), but never deploys it.

### Linux release packages

Every push to `main` that changes the server builds it for Linux with **`AUTH_DISABLED`** ([without sign-in](#without-sign-in-behind-a-corporate-proxy)) and publishes it ([`.github/workflows/linux-release.yml`](.github/workflows/linux-release.yml)): `time-tracker-server-AUTH_DISABLED-<date>-<commit>-linux-x86_64.tar.gz`, with its SHA-256. It holds the `time-tracker-server` binary, the LICENSE and `AUTH_DISABLED.txt`, which says what the build means. The binary is x86_64 and statically linked (musl), so it runs on any Linux distribution. Pair it with the client repository's web app package (`time-tracker-web-<version>-for-AUTH_DISABLED-server.tar.gz`): unpack that and point `STATIC_SITE_DIR` at it ([Serving the web app](#serving-the-web-app)).

It's published to a Google Drive folder (`TimeTracker` at the top of the Drive, or the repository variable `DRIVE_FOLDER`, an rclone path), which holds only the latest package: each run copies the new one in and removes the older server packages, leaving the web app's alone ([`scripts/publish_to_drive.sh`](scripts/publish_to_drive.sh)). rclone moves what it removes to Drive's trash, so an older package can be got back for 30 days. It needs the `DRIVE_RCLONE_CONF` secret, an rclone config with a Google Drive remote called `gdrive`; the client repository's README says how to make it ("Linux release packages"). Without it nothing is published, with a warning. The packages aren't published as GitHub Releases.

A pull request that changes the workflow or the script builds and packages the server too, but publishes nothing.

### Behind an IAP proxy

Where an IAP-style proxy signs people in and forwards their requests (on Cloud Run, say), the server can take only what came through it: set `ALLOWED_PROXY_EMAIL` (the proxy's service account), `ALLOWED_HOST` (the hostname it forwards) and `PROXY_AUDIENCE` (the audience its tokens are minted for). Then every request — `/mcp`, the static site, everything — must carry the proxy's OIDC token in `X-Serverless-Authorization`, and is refused with `403 Forbidden` unless ([`rust/src/mcp/proxy.rs`](rust/src/mcp/proxy.rs)):
- its `Host` is `ALLOWED_HOST` (in any case, any port);
- the token is Google's (`iss` `https://accounts.google.com`), for `PROXY_AUDIENCE` (`aud`, or one of a list), unexpired (`exp`, and an `iat` not in the future, a minute's leeway each way);
- its `email` is `ALLOWED_PROXY_EMAIL` (in any case), with `email_verified` true;
- with `PROXY_TOKEN_SIGNATURE` set, its signature part — what the proxy leaves in the signature's place — is exactly that text.

The log says why a request was refused, never with its token. Set all three or none: the server refuses to start with only some. A build [without sign-in](#without-sign-in-behind-a-corporate-proxy) refuses to start on Cloud Run without them; a build with sign-in can use them too, checking both the proxy's token and the user's.

**The proxy strips the token's signature, so the server checks its claims, not the signature**: anyone who could reach the server directly could write a token that passes. The check is only as strong as the guarantee that nothing but the proxy can reach the server — on Cloud Run, set ingress to internal (or internal and Cloud Load Balancing, behind the proxy), and grant `roles/run.invoker` only to the proxy's service account, never `allUsers` or `allAuthenticatedUsers`.

## Development

Working on the server itself.

### Project layout

All of it is in [`rust/src/`](rust/src/) (`lib.rs` lists the modules the server and the tools share):

- [`main.rs`](rust/src/main.rs) — the server: loads `.env`, builds the [`App`](rust/src/app.rs) (configuration, the Google clients, and each store, built the first time a tool needs it), and serves MCP over stdio or streamable HTTP ([`mcp/`](rust/src/mcp/): the protocol, argument checks against each tool's input schema, and the HTTP transport with WorkOS bearer-token checks, CORS and the OAuth proxy for browser clients).
- [`tools/`](rust/src/tools/) — the MCP tools, each taking its checked arguments and returning its result as JSON. Their names, descriptions and input/output schemas, which tools/list sends, are derived from the code ([`contract.rs`](rust/src/contract.rs): each tool's doc comment and its parameters' and result's types, via `#[tool]` and `#[derive(Schema)]` from [`derive/`](rust/derive/)). [`contract/tools.json`](contract/tools.json) is a snapshot of them that a test keeps current: after a deliberate change, `TIME_TRACKER_UPDATE_CONTRACT=1 cargo test` rewrites it, and its diff shows what clients will see change.
- [`google/`](rust/src/google/) — Google API access: the OAuth token (refreshed as it expires, and the consent flow the command-line tools run for a first one), [`calendar.rs`](rust/src/google/calendar.rs) (`CalendarClient`: events, labels, the calendar's own metadata) and [`sheets.rs`](rust/src/google/sheets.rs) (`SheetsClient`). The calendar is kept for the process's life ([`synced.rs`](rust/src/google/synced.rs)), its last 400 days (`KEPT_DAYS`, about the 13 months the app reads) so what's kept stays about a year's size however long the history: every event, series master and exception, unexpanded, brought up to date by Calendar's incremental sync (`syncToken`, which sends only what changed), and listed and got from memory -- anything from before those 400 days asked of Calendar itself -- series expanded as Google expands them ([`expand.rs`](rust/src/google/expand.rs), checked against Google by the `local_expansion` probes). A write marks it stale, so the next read syncs first; a tool that writes syncs as it first reads the calendar, so it writes on what's there now; a tool that only reads, after one that didn't write, asks Calendar nothing. A background thread syncs every 5 minutes (`TIME_TRACKER_CALENDAR_SYNC`), and again 15 seconds after one a write overlapped. What a sync brings that the server didn't write -- an event changed in Google Calendar, say -- is taken as it is, and warned of in `get_health`'s `sheet_warnings` (kind `calendar`). A write stays the server's own until a sync brings back the etag Calendar answered its event's last write with, since Calendar's feed can lag a write; one never brought back (an answer lost, the instances a series edit reaches) stops being the server's own once 5 minutes have passed and two syncs begun after the write have been taken in (an hour at most). Whenever it comes, the very version a write was answered with -- or an event the server deleted (or its series' instances), or a series' instances after the end the server gave it (a split), coming back cancelled (bare, too: Calendar's feed may leave out an instance's series and original start, which its id then gives) -- isn't warned of, unless something newer came first (a day at most). A write's answer is kept at once, so what's read next has it before the feed does, and a sync never replaces what's kept with an older version (by `updated`). An edit made on a version newer than what's kept is checked against Calendar itself before it's refused as changed since. What a write changes besides the event it answers with -- a series an import ends, the properties a series edit resets on its instances -- is read from Calendar itself where a write depends on it. A full listing (the first sync, or after a 410) is merged into what's kept, not put in its place. A write made from an event as read -- judgments merged in, a series' rules ended or its fields patched, a compaction's changes -- is made onto that version (`If-Match`); Calendar refusing it (a 412) has the event read from Calendar itself, and the write made again on that (`retry_stale`); a compaction's is made again too, but only while what it changes is still as the compaction planned it from or leaves it -- only the version moved on, as a first edit to one of a series' instances moves on those of the rest not edited on their own -- and is otherwise refused as changed since rather than made anew unreviewed. Every tab read is kept for the process's life too ([`kept.rs`](rust/src/google/kept.rs); see [Calendar metadata sheets](#calendar-metadata-sheets)). Sheets requests retry with backoff on 429 (its read quota is 60 a minute).
- [`event.rs`](rust/src/event.rs) and [`facts.rs`](rust/src/facts.rs) — an event as the server sees it, its facts, and how both are written to Calendar.
- [`sheet/`](rust/src/sheet/) — the calendar's metadata spreadsheet and its tabs (see [Calendar metadata sheets](#calendar-metadata-sheets)), and tabs of one item per row, read and written by header name.
- [`stores/`](rust/src/stores/) — what's kept: actions and groups, people and circles, locations, traits, habits, goals, cancellations, the noted-times tab, the compaction schedule, the compaction journal; and [`event_changes.rs`](rust/src/stores/event_changes.rs) (batches of event changes, refused if they'd overlap), [`action_calendar.rs`](rust/src/stores/action_calendar.rs) (events read and written through their actions) and [`recurrences.rs`](rust/src/stores/recurrences.rs) (recurring series; and, from a background thread, daily, splitting each series whose 730 instances, all Google expands, run out within 180 days, so it goes on as a new series).
- [`compaction/`](rust/src/compaction/) — compacting notes: the planner ([`plan.rs`](rust/src/compaction/plan.rs)), proposals, what a compaction adds, judgments, and [`compactor.rs`](rust/src/compaction/compactor.rs), which ties them to the journal; [`timeline.rs`](rust/src/timeline.rs) draws them.
- [`health.rs`](rust/src/health.rs) — health metrics for `get_health`.
- [`allocator.rs`](rust/src/allocator.rs) — keeping glibc's malloc from holding what the server frees: its arenas capped at 2 as the server starts (`MALLOC_ARENA_MAX`, if set, wins), and what it holds free handed back once no tool call or background refresh is in flight, at most every 10 seconds. The runtime runs at most 16 tool calls at once.
- [`setup.rs`](rust/src/setup.rs) — setting up Google access from a browser, for `google_setup_link` and `/setup`.
- [`bin/`](rust/src/bin/) — the command-line tools: [`create_calendar`](rust/src/cli/create_calendar.rs), [`calendar_cli`](rust/src/cli/calendar_cli.rs) and [`probe`](rust/src/bin/probe.rs) (see [Command-line utilities](#command-line-utilities)).

The server began as a Python one, and was ported to Rust call for call: some names (and the error texts) still read the way Python wrote them.

Also here: [`conformance/`](conformance/) (the [tests](#tests)), [`scripts/`](scripts/) and [`render.yaml`](render.yaml) (see [Deploying](#deploying)).

### Tests

```bash
cargo test --manifest-path rust/Cargo.toml
cargo build --manifest-path rust/Cargo.toml
python -m pytest -n auto
```

`cargo test` runs the Rust unit tests — among them, that this README's table of contents follows its headings, and that its links to its own headings reach one (after adding, renaming or removing a heading, `TIME_TRACKER_UPDATE_README=1 cargo test` rewrites the contents). The rest is the conformance scenarios: [`conformance/`](conformance/) holds scenarios that drive the server the way a client does, over MCP, against [`conformance/fake_google.py`](conformance/fake_google.py): an in-memory fake of the parts of Google Calendar and Sheets this server uses, served over HTTP and faithful to what the [probes](#command-line-utilities) found Google does. When a scenario ends, three things are compared with its golden record in `conformance/golden/`: every tool result, every request the server sent Google, and Google's state afterwards. The records were first written by the original Python server, and the Rust one was ported to match them exactly; they're the spec of what the server does. If two servers send Google the same requests, Google does the same for both, so this holds even where the fake gets Google wrong. They need no credentials or configuration.

The scenarios run the debug build in `rust/target` (or else the release one); set `TIME_TRACKER_SERVER` to a command line to run another, and `TIME_TRACKER_SERVER_LOG` to a file to keep its logs. `TIME_TRACKER_ACTUAL_DIR` writes each scenario's record as this run made it, to compare whole. After a deliberate change of behaviour, rewrite the records with `TIME_TRACKER_UPDATE_GOLDEN=1`, and read the diff. The server under test runs with these variables set, and none of them is set outside the scenarios:

- `GOOGLE_API_ROOT`: where Google's APIs are (the fake's address).
- `TIME_TRACKER_NOW`: a fixed time the server takes as now.
- `TIME_TRACKER_DETERMINISTIC_IDS`: makes generated ids a fixed sequence (see [`rust/src/determinism.rs`](rust/src/determinism.rs)).
- `TIME_TRACKER_HEALTH_WRITER=off`: no background writes to the Health tab, which would interleave with the tools' requests.
- `TIME_TRACKER_SERIES_RENEWAL=off`: no background renewal of recurring series, for the same reason.
- `TIME_TRACKER_CALENDAR_SYNC`: how often the calendar is synced in the background, in seconds (default 300); `off` for never (a tool that writes still syncs as it first reads), as conformance runs, or `every_call` to sync before every tool call.
- `TIME_TRACKER_SHEETS_REFRESH`: how often the metadata spreadsheet is checked against the server's copy, in seconds (default 300); `off` for never, as conformance runs, or `every_call` to check before every tool call, as conformance's scenarios that edit the spreadsheet by hand do.

[`.github/workflows/tests.yml`](.github/workflows/tests.yml) runs all of it for every pull request into `main` and every push to it (`conformance (Rust server)`, the check `main`'s ruleset requires).
