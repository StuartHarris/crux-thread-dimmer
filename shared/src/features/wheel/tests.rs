//! Tests of the wheel feature: the first detent of a turn at once, batches
//! that end after the quiet time, after the maximum time, at the maximum
//! count and at a reversal, stale timers, the buttons and the wheel at the
//! same time, and a second `Start`.

use core::time::Duration;

use crux_core::{App, Request};
use crux_time::{TimerOutcome, operation::NotifyAfter};

use super::{Event as WheelEvent, MAX_BATCH_TIME, MAX_PRESSES, QUIET};
use crate::{
    Button, Cmd, Contact, Dimmer, Direction, Event, Model, Switch, SwitchEmit, SwitchEvent,
    app::EffectTestExt,
};

/// Returns a model after `Start`.
fn started() -> Model {
    let mut model = Model::default();
    let _ = Dimmer.update(Event::Start, &mut model);
    model
}

/// Sends a detent in `direction`.
fn turn(model: &mut Model, direction: Direction) -> Cmd {
    Dimmer.update(Event::Wheel(direction), model)
}

/// Returns the direction of the turn in progress, and the direction and the
/// count of the open batch.
fn state(model: &Model) -> (Option<Direction>, Option<(Direction, u8)>) {
    let Model::Running { wheel, .. } = model else {
        panic!("not running");
    };
    (wheel.turn(), wheel.batch())
}

/// Asserts that the next effect of `command` emits a `MultiPressComplete`
/// with `count` for the switch of `direction`.
fn expect_emit(command: &mut Cmd, direction: Direction, count: u8) {
    let request = command.expect_effect().expect_switch_emit();
    assert_eq!(
        request.operation,
        SwitchEmit {
            switch: Switch::Wheel(direction),
            event: SwitchEvent::MultiPressComplete { count }
        }
    );
}

/// Asserts that the next effect of `command` starts a timer of `duration`,
/// and returns the request.
fn expect_timer(command: &mut Cmd, duration: Duration) -> Request<NotifyAfter> {
    let request = command.expect_effect().expect_time_notify_after();
    assert_eq!(Duration::from(request.operation.duration), duration);
    request
}

/// Completes the timer of `request`. The command of the timer must then give
/// the event of the timer.
fn complete(command: &mut Cmd, mut request: Request<NotifyAfter>) -> Event {
    let id = request.operation.id;
    request
        .resolve(id)
        .expect("the command waits for the timer");
    let event = command.expect_event();
    assert!(matches!(
        event,
        Event::Batch(WheelEvent::Timer(TimerOutcome::Completed(_)))
    ));
    event
}

/// Sends `event` to the core, and checks that it does nothing.
fn expect_stale(model: &mut Model, event: Event) {
    let before = state(model);
    let mut ignored = Dimmer.update(event, model);
    ignored.expect_no_effect_or_events();
    assert!(ignored.is_done());
    assert_eq!(state(model), before);
}

/// Checks that the next effect of `command` clears the timer of `request`,
/// answers it, and checks that the event of the cleared timer does nothing.
fn expect_cleared(model: &mut Model, command: &mut Cmd, request: &Request<NotifyAfter>) {
    let id = request.operation.id;
    let event = command
        .resolve_time_clear(|clear| {
            assert_eq!(clear.id, id);
            clear.id
        })
        .expect_event();
    assert_eq!(
        event,
        Event::Batch(WheelEvent::Timer(TimerOutcome::Cleared))
    );
    expect_stale(model, event);
}

/// Sends the first detent of a turn in `direction`, and checks that it
/// emits one press at once and starts only a quiet timer. Returns the
/// command and the request of the quiet timer.
fn first(model: &mut Model, direction: Direction) -> (Cmd, Request<NotifyAfter>) {
    let mut command = turn(model, direction);
    expect_emit(&mut command, direction, 1);
    let quiet = expect_timer(&mut command, QUIET);
    command.expect_no_effect_or_events();
    assert_eq!(state(model), (Some(direction), None));
    (command, quiet)
}

/// A detent that opens a batch: its command and the requests of its two
/// timers.
struct Opened {
    command: Cmd,
    quiet: Request<NotifyAfter>,
    limit: Request<NotifyAfter>,
}

/// Sends a detent in the direction of the turn in progress, between two
/// batches. Checks that it emits nothing and starts the two timers of a
/// batch.
fn open(model: &mut Model, direction: Direction) -> Opened {
    let mut command = turn(model, direction);
    let quiet = expect_timer(&mut command, QUIET);
    let limit = expect_timer(&mut command, MAX_BATCH_TIME);
    command.expect_no_effect_or_events();
    assert_eq!(state(model), (Some(direction), Some((direction, 1))));
    Opened {
        command,
        quiet,
        limit,
    }
}

/// Sends a detent in the direction of the open batch, and checks that it
/// starts only a new quiet timer. Returns the command and the request of
/// the new quiet timer.
fn again(model: &mut Model, direction: Direction) -> (Cmd, Request<NotifyAfter>) {
    let mut command = turn(model, direction);
    let quiet = expect_timer(&mut command, QUIET);
    command.expect_no_effect_or_events();
    (command, quiet)
}

#[test]
fn a_detent_before_start_does_nothing() {
    let mut model = Model::default();

    let mut command = turn(&mut model, Direction::Clockwise);

    command.expect_no_effect_or_events();
    assert!(command.is_done());
    assert!(matches!(model, Model::Idle));
}

#[test]
fn the_first_detent_emits_one_press_at_once() {
    let mut model = started();

    let (mut command, quiet) = first(&mut model, Direction::Clockwise);

    // The quiet time ends the turn, and emits nothing more.
    let event = complete(&mut command, quiet);
    let mut ended = Dimmer.update(event, &mut model);
    ended.expect_no_effect_or_events();
    assert!(ended.is_done());
    assert!(command.is_done());
    assert_eq!(state(&model), (None, None));
}

#[test]
fn after_the_quiet_time_the_next_detent_is_sent_at_once_again() {
    let mut model = started();
    let (mut command, quiet) = first(&mut model, Direction::Anticlockwise);
    let event = complete(&mut command, quiet);
    let _ended = Dimmer.update(event, &mut model);

    let _next = first(&mut model, Direction::Anticlockwise);
}

#[test]
fn a_fast_turn_gives_one_press_then_a_batch() {
    let mut model = started();
    let (mut first_command, first_quiet) = first(&mut model, Direction::Anticlockwise);

    let Opened {
        command: mut second,
        quiet: second_quiet,
        limit,
    } = open(&mut model, Direction::Anticlockwise);
    expect_cleared(&mut model, &mut first_command, &first_quiet);
    assert!(first_command.is_done());

    let (mut third, third_quiet) = again(&mut model, Direction::Anticlockwise);
    assert_eq!(
        state(&model),
        (
            Some(Direction::Anticlockwise),
            Some((Direction::Anticlockwise, 2))
        )
    );
    expect_cleared(&mut model, &mut second, &second_quiet);

    let (mut fourth, fourth_quiet) = again(&mut model, Direction::Anticlockwise);
    assert_eq!(
        state(&model),
        (
            Some(Direction::Anticlockwise),
            Some((Direction::Anticlockwise, 3))
        )
    );
    expect_cleared(&mut model, &mut third, &third_quiet);
    assert!(third.is_done());

    let event = complete(&mut fourth, fourth_quiet);
    let mut emitted = Dimmer.update(event, &mut model);

    expect_emit(&mut emitted, Direction::Anticlockwise, 3);
    emitted.expect_no_effect_or_events();
    assert_eq!(state(&model), (None, None));
    // The end of the turn clears the limit timer.
    expect_cleared(&mut model, &mut second, &limit);
    assert!(second.is_done());
    assert!(fourth.is_done());
}

#[test]
fn a_reversal_between_batches_emits_the_new_direction_at_once() {
    let mut model = started();
    let (mut first_command, first_quiet) = first(&mut model, Direction::Clockwise);

    let mut command = turn(&mut model, Direction::Anticlockwise);

    expect_emit(&mut command, Direction::Anticlockwise, 1);
    let quiet = expect_timer(&mut command, QUIET);
    command.expect_no_effect_or_events();
    assert_eq!(state(&model), (Some(Direction::Anticlockwise), None));
    expect_cleared(&mut model, &mut first_command, &first_quiet);

    let event = complete(&mut command, quiet);
    let mut ended = Dimmer.update(event, &mut model);
    ended.expect_no_effect_or_events();
    assert_eq!(state(&model), (None, None));
}

#[test]
fn a_reversal_in_a_batch_emits_the_batch_then_the_new_direction() {
    let mut model = started();
    let (mut first_command, first_quiet) = first(&mut model, Direction::Clockwise);
    let Opened {
        command: mut second,
        quiet: second_quiet,
        limit,
    } = open(&mut model, Direction::Clockwise);
    expect_cleared(&mut model, &mut first_command, &first_quiet);
    let (mut third, third_quiet) = again(&mut model, Direction::Clockwise);
    expect_cleared(&mut model, &mut second, &second_quiet);

    let mut command = turn(&mut model, Direction::Anticlockwise);

    // First the event of the old batch, then the first detent of the new
    // turn, then the quiet timer of the new turn.
    expect_emit(&mut command, Direction::Clockwise, 2);
    expect_emit(&mut command, Direction::Anticlockwise, 1);
    let _quiet = expect_timer(&mut command, QUIET);
    command.expect_no_effect_or_events();
    assert_eq!(state(&model), (Some(Direction::Anticlockwise), None));

    // The timers of the old batch are cleared.
    expect_cleared(&mut model, &mut third, &third_quiet);
    expect_cleared(&mut model, &mut second, &limit);
}

#[test]
fn the_maximum_count_emits_at_once_and_the_turn_continues() {
    let mut model = started();
    let (mut first_command, first_quiet) = first(&mut model, Direction::Clockwise);
    let Opened {
        command: mut opened,
        quiet,
        limit,
    } = open(&mut model, Direction::Clockwise);
    expect_cleared(&mut model, &mut first_command, &first_quiet);
    let (mut previous, mut previous_quiet) = again(&mut model, Direction::Clockwise);
    expect_cleared(&mut model, &mut opened, &quiet);
    for count in 3..MAX_PRESSES {
        let (command, quiet) = again(&mut model, Direction::Clockwise);
        assert_eq!(
            state(&model),
            (
                Some(Direction::Clockwise),
                Some((Direction::Clockwise, count))
            )
        );
        expect_cleared(&mut model, &mut previous, &previous_quiet);
        (previous, previous_quiet) = (command, quiet);
    }

    let mut command = turn(&mut model, Direction::Clockwise);

    expect_emit(&mut command, Direction::Clockwise, MAX_PRESSES);
    let _quiet = expect_timer(&mut command, QUIET);
    command.expect_no_effect_or_events();
    assert_eq!(state(&model), (Some(Direction::Clockwise), None));
    expect_cleared(&mut model, &mut previous, &previous_quiet);
    expect_cleared(&mut model, &mut opened, &limit);

    // The turn continues, so the next detent opens a new batch.
    let _next = open(&mut model, Direction::Clockwise);
}

#[test]
fn the_limit_timer_ends_a_batch_and_the_quiet_timer_continues() {
    let mut model = started();
    let (mut first_command, first_quiet) = first(&mut model, Direction::Clockwise);
    let Opened {
        command: mut opened,
        quiet: opened_quiet,
        limit,
    } = open(&mut model, Direction::Clockwise);
    expect_cleared(&mut model, &mut first_command, &first_quiet);
    let (mut third, third_quiet) = again(&mut model, Direction::Clockwise);
    expect_cleared(&mut model, &mut opened, &opened_quiet);

    let event = complete(&mut opened, limit);
    let mut emitted = Dimmer.update(event, &mut model);

    // The batch ends, but the core does not clear or start a timer.
    expect_emit(&mut emitted, Direction::Clockwise, 2);
    emitted.expect_no_effect_or_events();
    assert!(emitted.is_done());
    assert!(opened.is_done());
    assert_eq!(state(&model), (Some(Direction::Clockwise), None));

    // The quiet timer of the last detent ends the turn.
    let event = complete(&mut third, third_quiet);
    let mut ended = Dimmer.update(event, &mut model);
    ended.expect_no_effect_or_events();
    assert_eq!(state(&model), (None, None));
}

#[test]
fn after_the_limit_timer_the_next_detent_opens_a_batch() {
    let mut model = started();
    let (mut first_command, first_quiet) = first(&mut model, Direction::Clockwise);
    let Opened {
        command: mut opened,
        quiet: opened_quiet,
        limit,
    } = open(&mut model, Direction::Clockwise);
    expect_cleared(&mut model, &mut first_command, &first_quiet);
    let event = complete(&mut opened, limit);
    let mut emitted = Dimmer.update(event, &mut model);
    expect_emit(&mut emitted, Direction::Clockwise, 1);

    let _next = open(&mut model, Direction::Clockwise);

    // The detent clears the quiet timer that continued after the limit.
    expect_cleared(&mut model, &mut opened, &opened_quiet);
}

#[test]
fn a_stale_timer_in_idle_does_nothing() {
    let mut model = started();
    let (mut command, quiet) = first(&mut model, Direction::Clockwise);
    let event = complete(&mut command, quiet);
    let _ended = Dimmer.update(event.clone(), &mut model);

    // The same event again, for example from a duplicate.
    expect_stale(&mut model, event);
    assert_eq!(state(&model), (None, None));
}

#[test]
fn a_late_quiet_timer_of_an_older_turn_does_nothing_between_batches() {
    let mut model = started();
    let (mut command, quiet) = first(&mut model, Direction::Clockwise);
    // The quiet timer completes, but its event arrives after a reversal.
    let stale = complete(&mut command, quiet);
    let _reversal = first(&mut model, Direction::Anticlockwise);

    expect_stale(&mut model, stale);
    assert_eq!(state(&model), (Some(Direction::Anticlockwise), None));
}

#[test]
fn a_late_limit_timer_of_an_older_batch_does_nothing_between_batches() {
    let mut model = started();
    let _first = first(&mut model, Direction::Clockwise);
    let Opened {
        mut command, limit, ..
    } = open(&mut model, Direction::Clockwise);
    // The limit timer completes, but its event arrives after a reversal.
    let stale = complete(&mut command, limit);
    let mut reversal = turn(&mut model, Direction::Anticlockwise);
    expect_emit(&mut reversal, Direction::Clockwise, 1);
    expect_emit(&mut reversal, Direction::Anticlockwise, 1);

    expect_stale(&mut model, stale);
    assert_eq!(state(&model), (Some(Direction::Anticlockwise), None));
}

#[test]
fn a_late_quiet_timer_of_an_open_batch_does_nothing() {
    let mut model = started();
    let _first = first(&mut model, Direction::Clockwise);
    let Opened {
        mut command, quiet, ..
    } = open(&mut model, Direction::Clockwise);
    // The quiet timer completes, but its event arrives after the next
    // detent.
    let stale = complete(&mut command, quiet);
    let _third = again(&mut model, Direction::Clockwise);

    expect_stale(&mut model, stale);
    assert_eq!(
        state(&model),
        (Some(Direction::Clockwise), Some((Direction::Clockwise, 2)))
    );
}

#[test]
fn a_late_limit_timer_of_an_older_batch_does_nothing_in_a_batch() {
    let mut model = started();
    let _first = first(&mut model, Direction::Clockwise);
    let Opened {
        mut command, limit, ..
    } = open(&mut model, Direction::Clockwise);
    let stale = complete(&mut command, limit);
    // A reversal ends the batch, and a new batch opens before the event of
    // the old limit timer arrives.
    let _reversal = turn(&mut model, Direction::Anticlockwise);
    let _opened = open(&mut model, Direction::Anticlockwise);

    expect_stale(&mut model, stale);
    assert_eq!(
        state(&model),
        (
            Some(Direction::Anticlockwise),
            Some((Direction::Anticlockwise, 1))
        )
    );
}

#[test]
fn the_wheel_and_the_buttons_are_independent() {
    let mut model = started();
    let mut press = Dimmer.update(
        Event::Button {
            button: Button::Centre,
            contact: Contact::Closed,
        },
        &mut model,
    );
    press.expect_render();
    press.expect_effect().expect_switch_emit();
    let _long_press = expect_timer(&mut press, crate::features::buttons::LONG_PRESS);

    let (mut command, quiet) = first(&mut model, Direction::Clockwise);
    let event = complete(&mut command, quiet);
    let mut ended = Dimmer.update(event, &mut model);
    ended.expect_no_effect_or_events();
    assert_eq!(Dimmer.view(&model).position(Button::Centre), 1);

    let mut release = Dimmer.update(
        Event::Button {
            button: Button::Centre,
            contact: Contact::Open,
        },
        &mut model,
    );
    release.expect_render();
    let request = release.expect_effect().expect_switch_emit();
    assert_eq!(
        request.operation,
        SwitchEmit {
            switch: Switch::Button(Button::Centre),
            event: SwitchEvent::ShortRelease
        }
    );
    assert_eq!(state(&model), (None, None));
}

#[test]
fn a_second_start_when_idle_clears_nothing() {
    let mut model = started();

    let mut restart = Dimmer.update(Event::Start, &mut model);

    restart.expect_only_render();
    assert_eq!(state(&model), (None, None));
}

#[test]
fn a_second_start_between_batches_forgets_the_turn_and_clears_its_timer() {
    let mut model = started();
    let (mut command, quiet) = first(&mut model, Direction::Anticlockwise);

    let mut restart = Dimmer.update(Event::Start, &mut model);

    restart.expect_only_render();
    assert_eq!(state(&model), (None, None));
    expect_cleared(&mut model, &mut command, &quiet);
    assert!(command.is_done());
}

#[test]
fn a_second_start_in_a_batch_forgets_the_turn_and_clears_its_timers() {
    let mut model = started();
    let _first = first(&mut model, Direction::Anticlockwise);
    let Opened {
        mut command,
        quiet,
        limit,
    } = open(&mut model, Direction::Anticlockwise);

    let mut restart = Dimmer.update(Event::Start, &mut model);

    restart.expect_only_render();
    assert_eq!(state(&model), (None, None));
    expect_cleared(&mut model, &mut command, &quiet);
    expect_cleared(&mut model, &mut command, &limit);
    assert!(command.is_done());
}
