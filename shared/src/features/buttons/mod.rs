//! The buttons feature: the press policy of the five buttons of the wheel.
//!
//! The shell sends each change of a button contact as
//! [`Event::Button`](crate::Event::Button). The core turns the changes into
//! the events of the Matter Switch cluster for a momentary button:
//!
//! - `InitialPress` when the contact closes.
//! - `LongPress` when the contact stays closed for [`LONG_PRESS`].
//! - `ShortRelease` when the contact opens before the long press.
//! - `LongRelease` when the contact opens after the long press.
//!
//! Each button has its own state and its own long-press timer, so two
//! buttons can be down at the same time. The core does not detect a
//! multi-press.
//!
//! The position of a button is 1 while its contact is closed, and 0 while it
//! is open. When a position changes, the core asks for a render before it
//! emits the Switch event.

use core::time::Duration;

use crux_core::render::render;
use crux_time::{TimerHandle, TimerOutcome, clock::Time};

use crate::{
    Button, Cmd, Contact, Model,
    capabilities::switch::{self, Switch, SwitchEvent},
};

/// The time that a contact must stay closed for a long press.
pub const LONG_PRESS: Duration = Duration::from_millis(500);

/// The internal events of the buttons feature. The core makes them from its
/// long-press timers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The long-press timer of `button` completed, or the core cleared it.
    LongPressTimer {
        /// The button of the timer.
        button: Button,
        /// How the timer ended.
        outcome: TimerOutcome,
    },
}

impl From<Event> for crate::Event {
    fn from(event: Event) -> Self {
        Self::Buttons(event)
    }
}

/// Handles an internal event of the buttons feature.
pub fn update(event: Event, model: &mut Model) -> Cmd {
    match event {
        Event::LongPressTimer { button, outcome } => timer_ended(button, outcome, model),
    }
}

/// Where a button is in a press.
///
/// | From | Input | To | Effects |
/// | --- | --- | --- | --- |
/// | `Released` | `Closed` | `Pressed { t }` | render, `InitialPress`, start `t` |
/// | `Pressed { t }` | `Open` | `Released` | clear `t`, render, `ShortRelease` |
/// | `Pressed { t }` | `t` completed | `LongPressed` | `LongPress` |
/// | `LongPressed` | `Open` | `Released` | render, `LongRelease` |
/// | `Pressed`, `LongPressed` | `Closed` | unchanged | nothing (a repeated edge) |
/// | `Released` | `Open` | unchanged | nothing (a repeated edge) |
/// | any | another timer completed, or a timer was cleared | unchanged | nothing (stale) |
#[derive(Debug, Default)]
enum Press {
    /// The contact is open.
    #[default]
    Released,
    /// The contact is closed, and the long-press timer runs.
    Pressed {
        /// The long-press timer.
        timer: TimerHandle,
    },
    /// The contact is closed, and the press is long.
    LongPressed,
}

/// The state of the buttons: one press for each button, in the order of
/// [`Button::ALL`].
#[derive(Debug, Default)]
pub struct State {
    presses: [Press; Button::COUNT],
}

impl State {
    /// Returns the position of `button`: 1 if its contact is closed, and 0
    /// if it is open.
    #[must_use]
    pub const fn position(&self, button: Button) -> u8 {
        match self.presses[button.index()] {
            Press::Released => 0,
            Press::Pressed { .. } | Press::LongPressed => 1,
        }
    }

    /// Returns `true` if the press of `button` is long.
    #[must_use]
    pub const fn is_long(&self, button: Button) -> bool {
        matches!(self.presses[button.index()], Press::LongPressed)
    }
}

/// The contact of `button` changed. Refer to [`Press`]. Before `Start`, the
/// core ignores the change.
pub fn contact(button: Button, contact: Contact, model: &mut Model) -> Cmd {
    let Model::Running { buttons, .. } = model else {
        return Cmd::done();
    };
    let press = &mut buttons.presses[button.index()];
    match (contact, core::mem::take(press)) {
        (Contact::Closed, Press::Released) => {
            let (timer, handle) = Time::notify_after(LONG_PRESS);
            *press = Press::Pressed { timer: handle };
            let timer =
                timer.then_send(move |outcome| Event::LongPressTimer { button, outcome }.into());
            render()
                .and(emit(button, SwitchEvent::InitialPress))
                .and(timer)
        }
        (Contact::Closed, held @ (Press::Pressed { .. } | Press::LongPressed)) => {
            *press = held;
            Cmd::done()
        }
        (Contact::Open, Press::Released) => Cmd::done(),
        (Contact::Open, Press::Pressed { timer }) => {
            timer.clear();
            render().and(emit(button, SwitchEvent::ShortRelease))
        }
        (Contact::Open, Press::LongPressed) => render().and(emit(button, SwitchEvent::LongRelease)),
    }
}

/// The long-press timer of `button` ended. If it is the timer of the press
/// now, the press becomes long. A timer that the core cleared, or the timer
/// of an older press, does nothing.
fn timer_ended(button: Button, outcome: TimerOutcome, model: &mut Model) -> Cmd {
    let Model::Running { buttons, .. } = model else {
        return Cmd::done();
    };
    let press = &mut buttons.presses[button.index()];
    match (outcome, &*press) {
        (TimerOutcome::Completed(completed), Press::Pressed { timer }) if *timer == completed => {
            *press = Press::LongPressed;
            emit(button, SwitchEvent::LongPress)
        }
        (TimerOutcome::Completed(_) | TimerOutcome::Cleared, _) => Cmd::done(),
    }
}

/// Forgets each press, and clears each long-press timer that runs. The
/// core calls this function at `Start`.
pub fn reset(model: &mut Model) {
    let Model::Running { buttons, .. } = model else {
        return;
    };
    for press in &mut buttons.presses {
        if let Press::Pressed { timer } = core::mem::take(press) {
            timer.clear();
        }
    }
}

/// Emits `event` for the switch of `button`.
fn emit(button: Button, event: SwitchEvent) -> Cmd {
    switch::emit(Switch::Button(button), event).build()
}

#[cfg(test)]
mod tests;
