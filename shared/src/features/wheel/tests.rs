//! Tests of the wheel feature: batches that end after the quiet time, after
//! the maximum time, at the maximum count and at a reversal, stale timers,
//! the buttons and the wheel at the same time, and a second `Start`.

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

/// Returns the direction and the count of the batch in progress.
fn batch(model: &Model) -> Option<(Direction, u8)> {
    let Model::Running { wheel, .. } = model else {
        panic!("not running");
    };
    wheel.batch()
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
    let before = batch(model);
    let mut stale = Dimmer.update(event, model);
    stale.expect_no_effect_or_events();
    assert!(stale.is_done());
    assert_eq!(batch(model), before);
}

/// The first detent of a batch: its command and the requests of its two
/// timers.
struct First {
    command: Cmd,
    quiet: Request<NotifyAfter>,
    limit: Request<NotifyAfter>,
}

/// Sends the first detent of a batch in `direction`, and checks that it
/// starts the two timers and emits nothing.
fn first(model: &mut Model, direction: Direction) -> First {
    let mut command = turn(model, direction);
    let quiet = expect_timer(&mut command, QUIET);
    let limit = expect_timer(&mut command, MAX_BATCH_TIME);
    command.expect_no_effect_or_events();
    assert_eq!(batch(model), Some((direction, 1)));
    First {
        command,
        quiet,
        limit,
    }
}

/// Sends a detent in the direction of the batch in progress, and checks that
/// it starts only a new quiet timer. Returns the command and the request of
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
fn one_detent_then_quiet_emits_one_press() {
    let mut model = started();
    let First {
        mut command,
        quiet,
        limit,
    } = first(&mut model, Direction::Clockwise);

    let event = complete(&mut command, quiet);
    let mut emitted = Dimmer.update(event, &mut model);

    expect_emit(&mut emitted, Direction::Clockwise, 1);
    emitted.expect_no_effect_or_events();
    assert!(emitted.is_done());
    assert_eq!(batch(&model), None);

    // The end of the batch clears the limit timer.
    expect_cleared(&mut model, &mut command, &limit);
    assert!(command.is_done());
}

#[test]
fn several_detents_give_one_event_with_the_count() {
    let mut model = started();
    let First {
        command: mut first_command,
        quiet: first_quiet,
        limit,
    } = first(&mut model, Direction::Anticlockwise);

    let (mut second, second_quiet) = again(&mut model, Direction::Anticlockwise);
    assert_eq!(batch(&model), Some((Direction::Anticlockwise, 2)));
    expect_cleared(&mut model, &mut first_command, &first_quiet);

    let (mut third, third_quiet) = again(&mut model, Direction::Anticlockwise);
    assert_eq!(batch(&model), Some((Direction::Anticlockwise, 3)));
    expect_cleared(&mut model, &mut second, &second_quiet);
    assert!(second.is_done());

    let event = complete(&mut third, third_quiet);
    let mut emitted = Dimmer.update(event, &mut model);

    expect_emit(&mut emitted, Direction::Anticlockwise, 3);
    emitted.expect_no_effect_or_events();
    assert_eq!(batch(&model), None);
    expect_cleared(&mut model, &mut first_command, &limit);
    assert!(first_command.is_done());
    assert!(third.is_done());
}

#[test]
fn a_reversal_ends_the_batch_and_starts_a_new_one() {
    let mut model = started();
    let First {
        command: mut first_command,
        quiet: first_quiet,
        limit: first_limit,
    } = first(&mut model, Direction::Clockwise);
    let (mut second, second_quiet) = again(&mut model, Direction::Clockwise);
    expect_cleared(&mut model, &mut first_command, &first_quiet);

    let mut command = turn(&mut model, Direction::Anticlockwise);

    // First the event of the old batch, then the timers of the new batch.
    expect_emit(&mut command, Direction::Clockwise, 2);
    let quiet = expect_timer(&mut command, QUIET);
    let _limit = expect_timer(&mut command, MAX_BATCH_TIME);
    command.expect_no_effect_or_events();
    assert_eq!(batch(&model), Some((Direction::Anticlockwise, 1)));

    // The timers of the old batch are cleared.
    expect_cleared(&mut model, &mut second, &second_quiet);
    expect_cleared(&mut model, &mut first_command, &first_limit);

    // The new batch ends after the quiet time.
    let event = complete(&mut command, quiet);
    let mut emitted = Dimmer.update(event, &mut model);
    expect_emit(&mut emitted, Direction::Anticlockwise, 1);
    assert_eq!(batch(&model), None);
}

#[test]
fn the_maximum_count_emits_at_once_and_a_new_batch_starts() {
    let mut model = started();
    let First {
        command: mut first_command,
        quiet,
        limit,
    } = first(&mut model, Direction::Clockwise);
    let (mut previous, mut previous_quiet) = again(&mut model, Direction::Clockwise);
    expect_cleared(&mut model, &mut first_command, &quiet);
    for count in 3..MAX_PRESSES {
        let (command, quiet) = again(&mut model, Direction::Clockwise);
        assert_eq!(batch(&model), Some((Direction::Clockwise, count)));
        expect_cleared(&mut model, &mut previous, &previous_quiet);
        (previous, previous_quiet) = (command, quiet);
    }

    let mut command = turn(&mut model, Direction::Clockwise);

    expect_emit(&mut command, Direction::Clockwise, MAX_PRESSES);
    command.expect_no_effect_or_events();
    assert!(command.is_done());
    assert_eq!(batch(&model), None);
    expect_cleared(&mut model, &mut previous, &previous_quiet);
    expect_cleared(&mut model, &mut first_command, &limit);

    // The next detent starts a new batch with the count 1.
    let _next = first(&mut model, Direction::Clockwise);
}

#[test]
fn the_limit_timer_ends_a_slow_turn() {
    let mut model = started();
    let First {
        command: mut first_command,
        quiet: first_quiet,
        limit,
    } = first(&mut model, Direction::Clockwise);
    let (mut second, second_quiet) = again(&mut model, Direction::Clockwise);
    expect_cleared(&mut model, &mut first_command, &first_quiet);

    let event = complete(&mut first_command, limit);
    let mut emitted = Dimmer.update(event, &mut model);

    expect_emit(&mut emitted, Direction::Clockwise, 2);
    emitted.expect_no_effect_or_events();
    assert_eq!(batch(&model), None);
    assert!(first_command.is_done());
    // The end of the batch clears the quiet timer.
    expect_cleared(&mut model, &mut second, &second_quiet);

    // The turn goes on in a new batch.
    let _next = first(&mut model, Direction::Clockwise);
}

#[test]
fn a_late_quiet_timer_of_a_restarted_batch_does_nothing() {
    let mut model = started();
    let First {
        mut command,
        quiet,
        limit: _limit,
    } = first(&mut model, Direction::Clockwise);
    // The quiet timer completes, but its event arrives after the next
    // detent.
    let stale = complete(&mut command, quiet);
    let (_second, _second_quiet) = again(&mut model, Direction::Clockwise);

    let mut ignored = Dimmer.update(stale, &mut model);

    ignored.expect_no_effect_or_events();
    assert!(ignored.is_done());
    assert_eq!(batch(&model), Some((Direction::Clockwise, 2)));
}

#[test]
fn a_timer_of_an_older_batch_does_nothing() {
    let mut model = started();
    let First {
        mut command,
        quiet,
        limit: _limit,
    } = first(&mut model, Direction::Clockwise);
    let stale = complete(&mut command, quiet);
    // A reversal ends the batch before the event of its timer arrives.
    let mut reversal = turn(&mut model, Direction::Anticlockwise);
    expect_emit(&mut reversal, Direction::Clockwise, 1);

    let mut ignored = Dimmer.update(stale, &mut model);

    ignored.expect_no_effect_or_events();
    assert!(ignored.is_done());
    assert_eq!(batch(&model), Some((Direction::Anticlockwise, 1)));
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

    let First {
        mut command, quiet, ..
    } = first(&mut model, Direction::Clockwise);
    let event = complete(&mut command, quiet);
    let mut emitted = Dimmer.update(event, &mut model);

    expect_emit(&mut emitted, Direction::Clockwise, 1);
    emitted.expect_no_effect_or_events();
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
    assert_eq!(batch(&model), None);
}

#[test]
fn a_second_start_forgets_the_batch_and_clears_its_timers() {
    let mut model = started();
    let First {
        mut command,
        quiet,
        limit,
    } = first(&mut model, Direction::Anticlockwise);

    let mut restart = Dimmer.update(Event::Start, &mut model);

    restart.expect_only_render();
    assert_eq!(batch(&model), None);
    expect_cleared(&mut model, &mut command, &quiet);
    expect_cleared(&mut model, &mut command, &limit);
    assert!(command.is_done());
}
