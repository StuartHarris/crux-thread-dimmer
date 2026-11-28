//! The wheel feature: the policy that turns the detents of the wheel into
//! Matter Switch events.
//!
//! The wheel has two Generic Switches, one for each [`Direction`]. Each
//! detent is one press of the switch of its direction. The shell sends each
//! detent as [`Event::Wheel`](crate::Event::Wheel).
//!
//! The core collects the detents of one turn into a batch, and emits one
//! `MultiPressComplete` event with the number of detents. One event for a
//! batch uses less airtime on the Thread mesh than one event for each detent.
//! A batch ends when one of these occurs:
//!
//! - No detent comes for [`QUIET`].
//! - [`MAX_BATCH_TIME`] passes after the first detent of the batch. Thus a
//!   long, slow turn gives an event at regular intervals.
//! - The batch gets its detent number [`MAX_PRESSES`]. Thus a long, fast
//!   turn gives an event at regular intervals.
//! - A detent comes in the other direction. That detent starts a new batch.
//!
//! The core does not emit `InitialPress` at the start of a batch. This is a
//! deliberate difference from the Matter specification, to save airtime.
//!
//! The wheel switches have no position in the view model. A detent does not
//! hold a switch down, so the position of each wheel switch is always 0.

use core::time::Duration;

use crux_time::{TimerHandle, TimerOutcome, clock::Time};

use crate::{
    Cmd, Direction, Model,
    capabilities::switch::{self, Switch, SwitchEvent},
};

/// The time without a detent that ends a batch.
pub const QUIET: Duration = Duration::from_millis(300);

/// The maximum time from the first detent of a batch to the end of the
/// batch.
pub const MAX_BATCH_TIME: Duration = Duration::from_millis(600);

/// The maximum number of detents in a batch. The shell must use this value
/// for the `MultiPressMax` attribute of each wheel switch.
///
/// The Matter integration of Home Assistant makes an event type for each
/// count from 1 to the smaller of `MultiPressMax` and 8. It ignores an event
/// with a larger count. Thus this value must not be more than 8.
pub const MAX_PRESSES: u8 = 8;

const _: () = assert!(MAX_PRESSES >= 2 && MAX_PRESSES <= 8);

/// The internal events of the wheel feature. The core makes them from the
/// timers of a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A timer of a batch completed, or the core cleared it.
    Timer(TimerOutcome),
}

impl From<Event> for crate::Event {
    fn from(event: Event) -> Self {
        Self::Batch(event)
    }
}

/// Handles an internal event of the wheel feature.
pub fn update(event: Event, model: &mut Model) -> Cmd {
    match event {
        Event::Timer(outcome) => timer_ended(outcome, model),
    }
}

/// Where the wheel is in a batch of detents.
///
/// | From | Input | To | Effects |
/// | --- | --- | --- | --- |
/// | `Idle` | detent in `d` | `Turning { d, 1, q, l }` | start `q` and `l` |
/// | `Turning { d, n, q, l }` | detent in `d`, `n + 1 < MAX_PRESSES` | `Turning { d, n + 1, q', l }` | clear `q`, start `q'` |
/// | `Turning { d, n, q, l }` | detent in `d`, `n + 1 = MAX_PRESSES` | `Idle` | clear `q` and `l`, emit `n + 1` for `d` |
/// | `Turning { d, n, q, l }` | detent in the other direction `e` | `Turning { e, 1, q', l' }` | clear `q` and `l`, emit `n` for `d`, start `q'` and `l'` |
/// | `Turning { d, n, q, l }` | `q` completed | `Idle` | clear `l`, emit `n` for `d` |
/// | `Turning { d, n, q, l }` | `l` completed | `Idle` | clear `q`, emit `n` for `d` |
/// | any | another timer completed, or a timer was cleared | unchanged | nothing (stale) |
#[derive(Debug, Default)]
enum Turn {
    /// No batch is in progress.
    #[default]
    Idle,
    /// A batch is in progress.
    Turning {
        /// The direction of each detent in the batch.
        direction: Direction,
        /// The number of detents in the batch, from 1 to `MAX_PRESSES - 1`.
        count: u8,
        /// The timer that ends the batch after [`QUIET`] without a detent.
        quiet: TimerHandle,
        /// The timer that ends the batch [`MAX_BATCH_TIME`] after its first
        /// detent.
        limit: TimerHandle,
    },
}

/// The state of the wheel.
#[derive(Debug, Default)]
pub struct State {
    turn: Turn,
}

impl State {
    /// Returns the direction and the number of detents of the batch in
    /// progress, or `None` if no batch is in progress.
    #[must_use]
    pub const fn batch(&self) -> Option<(Direction, u8)> {
        match self.turn {
            Turn::Idle => None,
            Turn::Turning {
                direction, count, ..
            } => Some((direction, count)),
        }
    }
}

/// The wheel turned one detent in `direction`. Refer to [`Turn`]. Before
/// `Start`, the core ignores the detent.
pub fn detent(direction: Direction, model: &mut Model) -> Cmd {
    let Model::Running { wheel, .. } = model else {
        return Cmd::done();
    };
    match core::mem::take(&mut wheel.turn) {
        Turn::Idle => start_batch(direction, wheel),
        Turn::Turning {
            direction: current,
            count,
            quiet,
            limit,
        } if current == direction => {
            quiet.clear();
            let count = count + 1;
            if count >= MAX_PRESSES {
                limit.clear();
                return emit(direction, count);
            }
            let (timer, quiet) = start_timer(QUIET);
            wheel.turn = Turn::Turning {
                direction,
                count,
                quiet,
                limit,
            };
            timer
        }
        Turn::Turning {
            direction: current,
            count,
            quiet,
            limit,
        } => {
            quiet.clear();
            limit.clear();
            emit(current, count).and(start_batch(direction, wheel))
        }
    }
}

/// A timer of a batch ended. If it is a timer of the batch in progress, the
/// batch ends. A timer that the core cleared, or a timer of an older batch,
/// does nothing.
fn timer_ended(outcome: TimerOutcome, model: &mut Model) -> Cmd {
    let Model::Running { wheel, .. } = model else {
        return Cmd::done();
    };
    let TimerOutcome::Completed(completed) = outcome else {
        return Cmd::done();
    };
    match core::mem::take(&mut wheel.turn) {
        Turn::Turning {
            direction,
            count,
            quiet,
            limit,
        } if quiet == completed || limit == completed => {
            if quiet == completed {
                limit.clear();
            } else {
                quiet.clear();
            }
            emit(direction, count)
        }
        turn => {
            wheel.turn = turn;
            Cmd::done()
        }
    }
}

/// Forgets the batch in progress, and clears its timers. The core calls
/// this function at `Start`.
pub fn reset(model: &mut Model) {
    let Model::Running { wheel, .. } = model else {
        return;
    };
    if let Turn::Turning { quiet, limit, .. } = core::mem::take(&mut wheel.turn) {
        quiet.clear();
        limit.clear();
    }
}

/// Starts a batch with one detent in `direction`, and starts its timers.
fn start_batch(direction: Direction, wheel: &mut State) -> Cmd {
    let (quiet_timer, quiet) = start_timer(QUIET);
    let (limit_timer, limit) = start_timer(MAX_BATCH_TIME);
    wheel.turn = Turn::Turning {
        direction,
        count: 1,
        quiet,
        limit,
    };
    quiet_timer.and(limit_timer)
}

/// Starts a timer of `duration`. Returns the command of the timer and its
/// handle.
fn start_timer(duration: Duration) -> (Cmd, TimerHandle) {
    let (timer, handle) = Time::notify_after(duration);
    (
        timer.then_send(|outcome| Event::Timer(outcome).into()),
        handle,
    )
}

/// Emits a `MultiPressComplete` event with `count` presses for the switch of
/// `direction`.
fn emit(direction: Direction, count: u8) -> Cmd {
    switch::emit(
        Switch::Wheel(direction),
        SwitchEvent::MultiPressComplete { count },
    )
    .build()
}

#[cfg(test)]
mod tests;
