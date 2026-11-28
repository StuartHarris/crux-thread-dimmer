//! The switch capability: the Matter Switch events of the buttons.
//!
//! The core decides which Switch event a press gives. Refer to
//! [`buttons`](crate::features::buttons). The shell sends the event to the
//! Matter fabric.

use core::future::Future;

use crux_core::{Command, Request, command::NotificationBuilder, macros::Operation};

use crate::Button;

/// An event of the Matter Switch cluster for a momentary button.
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
}

/// Emits a Switch event for a button.
///
/// The shell emits `event` on the Generic Switch endpoint of `button`. The
/// shell maps each button to its endpoint. The core knows no endpoints.
///
/// - `InitialPress` and `LongPress` have the new position 1.
/// - `ShortRelease` and `LongRelease` have the previous position 1.
///
/// When a press or a release changes the position of a button, the core asks
/// for a render before this operation. Thus the `CurrentPosition` attribute
/// of the button has the new value before the event.
///
/// The operation is a notification, so the shell sends no answer.
#[derive(Operation, Debug, Clone, Copy, PartialEq, Eq)]
#[operation(notify)]
pub struct SwitchEmit {
    /// The button that the event is for.
    pub button: Button,
    /// The event.
    pub event: SwitchEvent,
}

/// Makes the commands for the switch operations.
pub struct Switch;

impl Switch {
    /// Emits `event` for `button`. Refer to [`SwitchEmit`].
    #[must_use]
    pub fn emit<Effect, Event>(
        button: Button,
        event: SwitchEvent,
    ) -> NotificationBuilder<Effect, Event, impl Future<Output = ()>>
    where
        Effect: From<Request<SwitchEmit>> + Send + 'static,
        Event: Send + 'static,
    {
        Command::notify_shell(SwitchEmit { button, event })
    }
}
