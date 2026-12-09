//! A round asked to run only so far (`through`): yesterday, say, compacted
//! the next morning. The notes and events are several_days': an email on
//! the first day, and on the second a late wake-up, then work; now is the
//! second day's 09:00, and the round runs through the first day's
//! midnight.

use super::*;

fn events() -> Vec<Event> {
    vec![
        event_at("09:00-10:00").id("e1").summary("Email").priority(2).build(),
        event_at("20:00-07:00+1").id("s1").summary("Sleep").priority(0).build(),
        event_at("07:00+1-08:00+1").id("gr1").summary("Getting Ready").priority(2).build(),
        event_at("08:00+1-12:00+1").id("w1").summary("Work").priority(3).build(),
    ]
}

fn setup() -> Setup {
    Setup::new(&[("09:05", "email"), ("08:30+1", "finally up"), ("08:50+1", "working")], Some(events()), "09:00+1")
}

fn midnight() -> Moment {
    time_at("00:00+1")
}

fn through(at: Moment) -> DryRun {
    DryRun { through: Some(at), ..Default::default() }
}

fn revising(p: &str, revision: i64, at: Option<Moment>) -> DryRun {
    DryRun { through: at, ..DryRun::revising(p, revision) }
}

/// The first day's email, from its note: the round's only decision.
fn email(setup: &Setup) -> Vec<EventDecision> {
    vec![EventDecision { start_note: Some(setup.note_id(2)), ..keep("e1") }]
}

#[test]
fn prepare_runs_through_the_time_asked_and_leaves_the_later_notes() {
    let setup = setup();

    let context = setup.try_prepare_through(midnight()).unwrap();

    assert_eq!(context.now, Some(midnight()));
    assert_eq!(ids(&context.notes, |n| n.id.as_str()), vec![setup.note_id(2)]);
    assert_eq!(context.remaining_note_count, 2);
    // The night going on at midnight is offered, to be settled up to it; the
    // morning isn't.
    assert_eq!(event_ids(&context), strings(&["e1", "s1"]));
}

#[test]
fn the_proposal_runs_through_it_and_keeps_to_it() {
    let setup = setup();

    let result = setup.try_dry_run(email(&setup), through(midnight())).unwrap();
    let p = result.proposal_id.clone().unwrap();
    assert!(result.message.contains("2 later note(s) aren't part of it"), "{}", result.message);

    let proposal = setup.get_proposal();
    assert_eq!(proposal.through, midnight());
    assert_eq!(proposal.requested_through, Some(midnight()));
    assert_eq!(proposal.notes.iter().map(|n| n.id.clone()).collect::<Vec<_>>(), vec![setup.note_id(2)]);

    // Claude's next revision, and the round prepared for it, run to it,
    // not now.
    let context = setup.prepare();
    assert_eq!(context.now, Some(midnight()));
    assert_eq!(context.proposal.as_ref().unwrap().requested_through, Some(midnight()));
    setup.try_dry_run(email(&setup), revising(&p, 1, None)).unwrap();
    let proposal = setup.get_proposal();
    assert_eq!((proposal.revision, proposal.through), (2, midnight()));
}

#[test]
fn a_later_through_extends_it_and_it_keeps_to_that() {
    let setup = setup();
    let p = setup.try_dry_run(email(&setup), through(midnight())).unwrap().proposal_id.unwrap();

    setup.try_dry_run(email(&setup), revising(&p, 1, Some(time_at("08:40+1")))).unwrap();
    let proposal = setup.get_proposal();
    assert_eq!((proposal.through, proposal.requested_through), (time_at("08:40+1"), Some(time_at("08:40+1"))));
    assert_eq!(proposal.notes.len(), 2);

    setup.try_dry_run(email(&setup), revising(&p, 2, None)).unwrap();
    assert_eq!(setup.get_proposal().through, time_at("08:40+1"));
}

#[test]
fn it_cant_be_cut_short_run_into_the_future_or_before_the_last_compaction() {
    let setup = setup();
    refused(setup.try_prepare_through(time_at("09:30+1")), "is after now");
    refused(setup.try_dry_run(email(&setup), through(time_at("09:30+1"))), "is after now");

    let p = setup.try_dry_run(email(&setup), through(midnight())).unwrap().proposal_id.unwrap();
    refused(setup.try_dry_run(email(&setup), revising(&p, 1, Some(time_at("23:00")))), "can only be extended, not cut short");
    refused(setup.try_prepare_through(time_at("23:00")), "can only be extended, not cut short");

    let setup = Setup::new(&[], Some(events()), "09:00+1");
    setup.start_plain("prev", midnight());
    setup.set_status("prev", STAMPED);
    refused(setup.try_prepare_through(time_at("23:00")), "isn't after the last compaction");
    refused(setup.try_prepare_through(midnight()), "isn't after the last compaction");
}

#[test]
fn the_users_extension_moves_the_time_it_keeps_to() {
    let setup = setup();
    let p = setup.try_dry_run(email(&setup), through(midnight())).unwrap().proposal_id.unwrap();

    let amended = setup.try_amend(&p, 1, Amend { through: Some(time_at("08:40+1")), ..Default::default() }).unwrap();
    assert_eq!((amended.through, amended.requested_through), (time_at("08:40+1"), Some(time_at("08:40+1"))));

    setup.try_dry_run(email(&setup), revising(&p, 2, None)).unwrap();
    assert_eq!(setup.get_proposal().through, time_at("08:40+1"));
}

#[test]
fn a_proposal_that_runs_to_now_asks_for_no_time() {
    let setup = setup();

    setup.dry_run(email(&setup));

    let proposal = setup.get_proposal();
    assert_eq!((proposal.through, proposal.requested_through), (time_at("09:00+1"), None));
    assert!(setup.prepare().proposal.unwrap().requested_through.is_none());
}

#[test]
fn once_applied_the_next_round_starts_where_it_ran_to() {
    let setup = setup();
    let p = setup.try_dry_run(email(&setup), through(midnight())).unwrap().proposal_id.unwrap();

    let confirmed = setup.call(|c| c.confirm(&p, 1)).unwrap();
    assert_eq!(confirmed.status, "applied", "{}", confirmed.message);

    let context = setup.prepare();
    assert_eq!(context.compaction_window_start, Some(midnight()));
    assert_eq!(context.now, Some(time_at("09:00+1")));
    assert_eq!(ids(&context.notes, |n| n.id.as_str()), vec![setup.note_id(3), setup.note_id(4)]);
    assert_eq!(context.events.iter().find(|e| e.id == "s1").and_then(|e| e.history_until), Some(midnight()));
}
