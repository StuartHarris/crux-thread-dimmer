//! The wheel feature: the policy that turns the detents of the wheel into
//! Matter Switch events.
//!
//! The wheel has two Generic Switches, one for each [`Direction`]. Each
//! detent is one press of the switch of its direction. The shell sends each
//! detent as [`Event::Wheel`](crate::Event::Wheel).
//!
//! A turn is a sequence of detents in one direction, with less than
//! [`QUIET`] between two detents. The core emits the first detent of a turn
//! at once, as one `MultiPressComplete` event with the count 1. Thus the
//! controller can start to change the light without a delay.
//!
//! The core collects the detents that follow in the same turn into batches.
//! For each batch, it emits one `MultiPressComplete` event with the number of
//! detents. One event for a batch uses less airtime on the Thread mesh than
//! one event for each detent. A batch ends when one of these occurs:
//!
//! - No detent comes for [`QUIET`]. This also ends the turn.
//! - [`MAX_BATCH_TIME`] passes after the first detent of the batch. Thus a
//!   long, slow turn gives an event at regular intervals.
//! - The batch gets its detent number [`MAX_PRESSES`]. Thus a long, fast
//!   turn gives an event at regular intervals.
//! - A detent comes in the other direction. That detent starts a new turn,
//!   so the core emits it at once.
//!
//! After the end of a batch by time or by count, the turn continues. The
//! next detent in the same direction starts a new batch. The core does not
//! emit it at once.
//!
//! The core does not emit `InitialPress`. This is a deliberate difference
//! from the Matter specification, to save airtime.
//!
//! The wheel switches have no position in the view model. A detent does not
//! hold a switch down, so the position of each wheel switch is always 0.

use core::time::Duration;

use crux_time::{TimerHandle, TimerOutcome, clock::Time};

use crate::{
    Cmd, Direction, Model,
    capabilities::switch::{self, Switch, SwitchEvent},
};

/// The time without a detent that ends a batch and the turn.
pub const QUIET: Duration = Duration::from_millis(150);

/// The maximum time from the first detent of a batch to the end of the
/// batch. The end of a batch by this time does not end the turn.
pub const MAX_BATCH_TIME: Duration = Duration::from_millis(300);

/// The maximum number of detents in a batch. The shell must use this value
/// for the `MultiPressMax` attribute of each wheel switch.
///
/// The Matter integration of Home Assistant makes an event type for each
/// count from 1 to the smaller of `MultiPressMax` and 8. It ignores an event
/// with a larger count. Thus this value must not be more than 8.
pub const MAX_PRESSES: u8 = 8;

const _: () = assert!(MAX_PRESSES >= 2 && MAX_PRESSES <= 8);

/// The internal events of the wheel feature. The core makes them from the
/// timers of a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A timer of a turn completed, or the core cleared it.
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

/// Where the wheel is in a turn and in a batch of detents.
///
/// In this table, `MAX` is [`MAX_PRESSES`], `q` is a quiet timer and `l` is
/// a limit timer.
///
/// | From | Input | To | Effects |
/// | --- | --- | --- | --- |
/// | `Idle` | detent in `d` | `Between { d, q }` | emit 1 for `d`, start `q` |
/// | `Between { d, q }` | detent in `d` | `Turning { d, 1, q', l }` | clear `q`, start `q'` and `l` |
/// | `Between { d, q }` | detent in the other direction `e` | `Between { e, q' }` | clear `q`, emit 1 for `e`, start `q'` |
/// | `Between { d, q }` | `q` completed | `Idle` | nothing |
/// | `Turning { d, n, q, l }` | detent in `d`, `n + 1 < MAX` | `Turning { d, n + 1, q', l }` | clear `q`, start `q'` |
/// | `Turning { d, n, q, l }` | detent in `d`, `n + 1 = MAX` | `Between { d, q' }` | clear `q` and `l`, emit `MAX` for `d`, start `q'` |
/// | `Turning { d, n, q, l }` | detent in the other direction `e` | `Between { e, q' }` | clear `q` and `l`, emit `n` for `d`, emit 1 for `e`, start `q'` |
/// | `Turning { d, n, q, l }` | `q` completed | `Idle` | clear `l`, emit `n` for `d` |
/// | `Turning { d, n, q, l }` | `l` completed | `Between { d, q }` | emit `n` for `d` |
/// | any | another timer completed, or a timer was cleared | unchanged | nothing (stale) |
///
/// When `l` completes, the quiet timer `q` continues. Thus the turn ends
/// [`QUIET`] after its last detent, also after the end of a batch by time.
#[derive(Debug, Default)]
enum Turn {
    /// No turn is in progress. The next detent starts a turn.
    #[default]
    Idle,
    /// A turn is in progress, but no batch is open. The core emitted each
    /// detent of the turn. The next detent in `direction` opens a batch.
    Between {
        /// The direction of the turn.
        direction: Direction,
        /// The timer that ends the turn after [`QUIET`] without a detent.
        quiet: TimerHandle,
    },
    /// A turn is in progress, and a batch is open.
    Turning {
        /// The direction of the turn and of each detent in the batch.
        direction: Direction,
        /// The number of detents in the batch, from 1 to `MAX_PRESSES - 1`.
        count: u8,
        /// The timer that ends the batch and the turn after [`QUIET`]
        /// without a detent.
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
    /// Returns the direction of the turn in progress, or `None` if no turn
    /// is in progress.
    #[must_use]
    pub const fn turn(&self) -> Option<Direction> {
        match self.turn {
            Turn::Idle => None,
            Turn::Between { direction, .. } | Turn::Turning { direction, .. } => Some(direction),
        }
    }

    /// Returns the direction and the number of detents of the open batch, or
    /// `None` if no batch is open.
    #[must_use]
    pub const fn batch(&self) -> Option<(Direction, u8)> {
        match self.turn {
            Turn::Idle | Turn::Between { .. } => None,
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
        Turn::Idle => start_turn(direction, wheel),
        Turn::Between {
            direction: current,
            quiet,
        } => {
            quiet.clear();
            if current == direction {
                open_batch(direction, wheel)
            } else {
                start_turn(direction, wheel)
            }
        }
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
                return emit(direction, count).and(wait_between(direction, wheel));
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
            emit(current, count).and(start_turn(direction, wheel))
        }
    }
}

/// A timer of a turn ended. If it is a timer of the turn in progress, the
/// batch or the turn ends. A timer that the core cleared, or a timer of an
/// older batch or turn, does nothing.
fn timer_ended(outcome: TimerOutcome, model: &mut Model) -> Cmd {
    let Model::Running { wheel, .. } = model else {
        return Cmd::done();
    };
    let TimerOutcome::Completed(completed) = outcome else {
        return Cmd::done();
    };
    match core::mem::take(&mut wheel.turn) {
        Turn::Between { quiet, .. } if quiet == completed => Cmd::done(),
        Turn::Turning {
            direction,
            count,
            quiet,
            limit,
        } if quiet == completed => {
            limit.clear();
            emit(direction, count)
        }
        Turn::Turning {
            direction,
            count,
            quiet,
            limit,
        } if limit == completed => {
            wheel.turn = Turn::Between { direction, quiet };
            emit(direction, count)
        }
        turn => {
            wheel.turn = turn;
            Cmd::done()
        }
    }
}

/// Forgets the turn in progress, and clears its timers. The core calls this
/// function at `Start`.
pub fn reset(model: &mut Model) {
    let Model::Running { wheel, .. } = model else {
        return;
    };
    match core::mem::take(&mut wheel.turn) {
        Turn::Idle => {}
        Turn::Between { quiet, .. } => quiet.clear(),
        Turn::Turning { quiet, limit, .. } => {
            quiet.clear();
            limit.clear();
        }
    }
}

/// Starts a turn in `direction`: emits its first detent at once, and waits
/// for the next detent.
fn start_turn(direction: Direction, wheel: &mut State) -> Cmd {
    emit(direction, 1).and(wait_between(direction, wheel))
}

/// Waits between two batches of a turn in `direction`, and starts the quiet
/// timer of the turn.
fn wait_between(direction: Direction, wheel: &mut State) -> Cmd {
    let (timer, quiet) = start_timer(QUIET);
    wheel.turn = Turn::Between { direction, quiet };
    timer
}

/// Opens a batch with one detent in `direction`, and starts its timers.
fn open_batch(direction: Direction, wheel: &mut State) -> Cmd {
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
