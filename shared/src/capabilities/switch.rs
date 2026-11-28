//! The switch capability: the Matter Switch events of the buttons and the
//! wheel.
//!
//! The core decides which Switch event an input gives. Refer to
//! [`buttons`](crate::features::buttons) and [`wheel`](crate::features::wheel).
//! The shell sends the event to the Matter fabric.

use core::future::Future;

use crux_core::{Command, Request, command::NotificationBuilder, macros::Operation};

use crate::{Button, Direction};

/// A Generic Switch of the dimmer. Each switch has its own Matter endpoint.
/// The shell maps each switch to its endpoint. The core knows no endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    /// The switch of a button.
    Button(Button),
    /// The switch of one direction of the wheel. Each detent in this
    /// direction is one press of the switch.
    Wheel(Direction),
}

/// An event of the Matter Switch cluster for a momentary switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchEvent {
    /// The contact closed.
    InitialPress,
    /// The contact stayed closed for the long-press time.
    LongPress,
    /// The contact opened before the long-press time.
    ShortRelease,
    /// The contact opened after a [`SwitchEvent::LongPress`].
    LongRelease,
    /// A sequence of presses ended. The sequence had `count` presses.
    MultiPressComplete {
        /// The number of presses, from 1 to the `MultiPressMax` attribute of
        /// the switch.
        count: u8,
    },
}

/// Emits a Switch event for a switch.
///
/// The shell emits `event` on the Generic Switch endpoint of `switch`.
///
/// - `InitialPress` and `LongPress` have the new position 1.
/// - `ShortRelease`, `LongRelease` and `MultiPressComplete` have the previous
///   position 1.
///
/// When a press or a release changes the position of a button, the core asks
/// for a render before this operation. Thus the `CurrentPosition` attribute
/// of the button has the new value before the event. The position of a wheel
/// switch is always 0.
///
/// The operation is a notification, so the shell sends no answer.
#[derive(Operation, Debug, Clone, Copy, PartialEq, Eq)]
#[operation(notify)]
pub struct SwitchEmit {
    /// The switch that the event is for.
    pub switch: Switch,
    /// The event.
    pub event: SwitchEvent,
}

/// Emits `event` for `switch`. Refer to [`SwitchEmit`].
#[must_use]
pub fn emit<Effect, Event>(
    switch: Switch,
    event: SwitchEvent,
) -> NotificationBuilder<Effect, Event, impl Future<Output = ()>>
where
    Effect: From<Request<SwitchEmit>> + Send + 'static,
    Event: Send + 'static,
{
    Command::notify_shell(SwitchEmit { switch, event })
}
