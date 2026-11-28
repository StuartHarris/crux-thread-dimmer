//! Tests of the buttons feature: short and long presses, repeated edges,
//! stale timers, two buttons at the same time, and a second `Start`.

use crux_core::{App, Request};
use crux_time::{TimerOutcome, operation::NotifyAfter};

use super::{Event as ButtonsEvent, LONG_PRESS};
use crate::{
    Button, Cmd, Contact, Dimmer, Event, Model, Switch, SwitchEmit, SwitchEvent, ViewModel,
    app::EffectTestExt,
};

/// Returns a model after `Start`.
fn started() -> Model {
    let mut model = Model::default();
    let _ = Dimmer.update(Event::Start, &mut model);
    model
}

/// Sends a change of the contact of `button`.
fn send(model: &mut Model, button: Button, contact: Contact) -> Cmd {
    Dimmer.update(Event::Button { button, contact }, model)
}

/// Returns the view model.
fn view(model: &Model) -> ViewModel {
    Dimmer.view(model)
}

/// Asserts that the next effect of `command` emits `event` for `button`.
fn expect_emit(command: &mut Cmd, button: Button, event: SwitchEvent) {
    let request = command.expect_effect().expect_switch_emit();
    assert_eq!(
        request.operation,
        SwitchEmit {
            switch: Switch::Button(button),
            event
        }
    );
}

/// The long-press timer of a press: the command of the close, which waits
/// for the timer, and the request of the timer.
struct Timer {
    command: Cmd,
    request: Request<NotifyAfter>,
}

impl Timer {
    /// Completes the timer, and returns the event of the command.
    fn complete(mut self) -> Event {
        let id = self.request.operation.id;
        self.request
            .resolve(id)
            .expect("the command waits for the timer");
        let event = self.command.expect_one_event();
        assert!(self.command.is_done());
        event
    }

    /// Checks that the command asks the shell to clear the timer, answers
    /// it, and returns the event of the command.
    fn cleared(mut self) -> Event {
        let id = self.request.operation.id;
        let event = self
            .command
            .resolve_time_clear(|clear| {
                assert_eq!(clear.id, id);
                clear.id
            })
            .expect_one_event();
        assert!(self.command.is_done());
        event
    }
}

/// Closes the contact of `button`, and checks the effects: a render, an
/// `InitialPress` and a long-press timer of [`LONG_PRESS`]. Returns the
/// timer.
fn press(model: &mut Model, button: Button) -> Timer {
    let mut command = send(model, button, Contact::Closed);
    command.expect_render();
    expect_emit(&mut command, button, SwitchEvent::InitialPress);
    let request = command.expect_effect().expect_time_notify_after();
    assert_eq!(
        core::time::Duration::from(request.operation.duration),
        LONG_PRESS
    );
    command.expect_no_effect_or_events();
    assert!(!command.is_done());
    Timer { command, request }
}

#[test]
fn a_change_before_start_does_nothing() {
    let mut model = Model::default();

    let mut command = send(&mut model, Button::Centre, Contact::Closed);

    command.expect_no_effect_or_events();
    assert!(command.is_done());
    assert!(matches!(model, Model::Idle));
    assert_eq!(view(&model), ViewModel::default());
}

#[test]
fn a_close_renders_emits_initial_press_and_starts_the_timer() {
    let mut model = started();

    let _timer = press(&mut model, Button::Centre);

    assert_eq!(view(&model).position(Button::Centre), 1);
    for button in [Button::Up, Button::Down, Button::Left, Button::Right] {
        assert_eq!(view(&model).position(button), 0);
    }
}

#[test]
fn a_long_press_emits_long_press_then_long_release() {
    let mut model = started();
    let timer = press(&mut model, Button::Up);

    let event = timer.complete();
    assert!(matches!(
        event,
        Event::Buttons(ButtonsEvent::LongPressTimer {
            button: Button::Up,
            outcome: TimerOutcome::Completed(_)
        })
    ));
    let mut command = Dimmer.update(event, &mut model);

    // The position stays at 1, so the long press does not render.
    let request = command.expect_one_effect().expect_switch_emit();
    assert_eq!(
        request.operation,
        SwitchEmit {
            switch: Switch::Button(Button::Up),
            event: SwitchEvent::LongPress
        }
    );
    assert!(command.is_done());
    assert_eq!(view(&model).position(Button::Up), 1);
    let Model::Running { buttons, .. } = &model else {
        panic!("not running");
    };
    assert!(buttons.is_long(Button::Up));

    let mut command = send(&mut model, Button::Up, Contact::Open);

    command.expect_render();
    expect_emit(&mut command, Button::Up, SwitchEvent::LongRelease);
    command.expect_no_effect_or_events();
    assert!(command.is_done());
    assert_eq!(view(&model).position(Button::Up), 0);
}

#[test]
fn a_short_press_clears_the_timer_and_emits_short_release() {
    let mut model = started();
    let timer = press(&mut model, Button::Down);

    let mut command = send(&mut model, Button::Down, Contact::Open);

    command.expect_render();
    expect_emit(&mut command, Button::Down, SwitchEvent::ShortRelease);
    command.expect_no_effect_or_events();
    assert!(command.is_done());
    assert_eq!(view(&model).position(Button::Down), 0);

    // The command of the close asks the shell to clear the timer. The shell
    // answers with the id of the timer.
    let event = timer.cleared();
    assert_eq!(
        event,
        Event::Buttons(ButtonsEvent::LongPressTimer {
            button: Button::Down,
            outcome: TimerOutcome::Cleared
        })
    );

    // The cleared timer does nothing.
    let mut command = Dimmer.update(event, &mut model);
    command.expect_no_effect_or_events();
    assert!(command.is_done());
    assert_eq!(view(&model).position(Button::Down), 0);
}

#[test]
fn a_timer_of_an_older_press_does_nothing() {
    let mut model = started();
    let first = press(&mut model, Button::Left);
    // The timer completes, but its event arrives after the next press.
    let stale = first.complete();
    let mut command = send(&mut model, Button::Left, Contact::Open);
    command.expect_render();
    expect_emit(&mut command, Button::Left, SwitchEvent::ShortRelease);
    let second = press(&mut model, Button::Left);

    let mut command = Dimmer.update(stale, &mut model);

    command.expect_no_effect_or_events();
    assert!(command.is_done());
    let Model::Running { buttons, .. } = &model else {
        panic!("not running");
    };
    assert!(!buttons.is_long(Button::Left));
    assert_eq!(view(&model).position(Button::Left), 1);

    // The timer of the second press still makes the press long.
    let event = second.complete();
    let mut command = Dimmer.update(event, &mut model);
    expect_emit(&mut command, Button::Left, SwitchEvent::LongPress);
}

#[test]
fn a_completed_timer_after_the_release_does_nothing() {
    let mut model = started();
    let timer = press(&mut model, Button::Right);
    let event = timer.complete();
    let _ = send(&mut model, Button::Right, Contact::Open);

    let mut command = Dimmer.update(event, &mut model);

    command.expect_no_effect_or_events();
    assert!(command.is_done());
    assert_eq!(view(&model).position(Button::Right), 0);
}

#[test]
fn repeated_edges_do_nothing() {
    let mut model = started();

    // An open contact that opens again.
    let mut command = send(&mut model, Button::Centre, Contact::Open);
    command.expect_no_effect_or_events();
    assert!(command.is_done());

    // A closed contact that closes again keeps the first timer.
    let timer = press(&mut model, Button::Centre);
    let mut command = send(&mut model, Button::Centre, Contact::Closed);
    command.expect_no_effect_or_events();
    assert!(command.is_done());

    // A long press that closes again.
    let event = timer.complete();
    let _ = Dimmer.update(event, &mut model);
    let mut command = send(&mut model, Button::Centre, Contact::Closed);
    command.expect_no_effect_or_events();
    assert!(command.is_done());
    assert_eq!(view(&model).position(Button::Centre), 1);
}

#[test]
fn two_buttons_are_independent() {
    let mut model = started();
    let centre = press(&mut model, Button::Centre);
    let up = press(&mut model, Button::Up);
    assert_eq!(view(&model).position(Button::Centre), 1);
    assert_eq!(view(&model).position(Button::Up), 1);

    // Only the press of the up button becomes long.
    let event = up.complete();
    let mut command = Dimmer.update(event, &mut model);
    expect_emit(&mut command, Button::Up, SwitchEvent::LongPress);
    let Model::Running { buttons, .. } = &model else {
        panic!("not running");
    };
    assert!(buttons.is_long(Button::Up));
    assert!(!buttons.is_long(Button::Centre));

    // The centre button opens first, with a short release.
    let mut command = send(&mut model, Button::Centre, Contact::Open);
    command.expect_render();
    expect_emit(&mut command, Button::Centre, SwitchEvent::ShortRelease);
    assert_eq!(view(&model).position(Button::Centre), 0);
    assert_eq!(view(&model).position(Button::Up), 1);
    centre.cleared();

    let mut command = send(&mut model, Button::Up, Contact::Open);
    command.expect_render();
    expect_emit(&mut command, Button::Up, SwitchEvent::LongRelease);
    assert_eq!(view(&model), ViewModel::default());
}

#[test]
fn a_second_start_clears_the_timers_and_releases_each_button() {
    let mut model = started();
    let timer = press(&mut model, Button::Centre);

    let mut command = Dimmer.update(Event::Start, &mut model);

    command.expect_only_render();
    assert_eq!(view(&model), ViewModel::default());
    timer.cleared();

    // The open contact after the start does nothing.
    let mut command = send(&mut model, Button::Centre, Contact::Open);
    command.expect_no_effect_or_events();
    assert!(command.is_done());
}
