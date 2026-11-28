//! The press timing of one momentary button, as Matter Switch events.
//!
//! The Matter Switch cluster reports a momentary button with these events:
//!
//! - `InitialPress` when the contact closes.
//! - `LongPress` when the contact stays closed for the long-press time.
//! - `ShortRelease` when the contact opens before the long-press time.
//! - `LongRelease` when the contact opens after a `LongPress`.
//!
//! [`Button`] turns debounced contact edges into these events. It does not
//! read a clock. The caller gives it the time of each edge in milliseconds,
//! and calls [`Button::expire`] at the time that [`Button::deadline`] gives.

/// A Switch cluster event for a momentary button.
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

/// The state of a button. The press times are in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Released,
    Pressed { since_ms: u64 },
    LongPressed,
}

/// The press timing of one momentary button.
#[derive(Debug, Clone)]
pub struct Button {
    state: State,
    long_press_ms: u64,
}

impl Button {
    /// Makes a released button. A press that lasts `long_press_ms` or more
    /// is a long press.
    #[must_use]
    pub const fn new(long_press_ms: u64) -> Self {
        Self {
            state: State::Released,
            long_press_ms,
        }
    }

    /// Records that the contact closed at `now_ms`.
    ///
    /// Returns `InitialPress`. If the button is already pressed, returns
    /// nothing, because the contact did not change.
    pub const fn press(&mut self, now_ms: u64) -> Option<SwitchEvent> {
        match self.state {
            State::Released => {
                self.state = State::Pressed { since_ms: now_ms };
                Some(SwitchEvent::InitialPress)
            }
            State::Pressed { .. } | State::LongPressed => None,
        }
    }

    /// Records that the contact opened at `now_ms`.
    ///
    /// Returns `ShortRelease` or `LongRelease`. If the long-press time passed
    /// but [`Button::expire`] was not called, this method first counts the
    /// press as long, so the result is `LongRelease`. If the button is
    /// already released, returns nothing.
    pub const fn release(&mut self, now_ms: u64) -> Option<SwitchEvent> {
        let event = match self.state {
            State::Released => return None,
            State::Pressed { since_ms } if now_ms < since_ms + self.long_press_ms => {
                SwitchEvent::ShortRelease
            }
            State::Pressed { .. } | State::LongPressed => SwitchEvent::LongRelease,
        };
        self.state = State::Released;
        Some(event)
    }

    /// Returns the time at which the press becomes a long press, if the
    /// button is pressed and the press is not yet long.
    #[must_use]
    pub const fn deadline(&self) -> Option<u64> {
        match self.state {
            State::Pressed { since_ms } => Some(since_ms + self.long_press_ms),
            State::Released | State::LongPressed => None,
        }
    }

    /// Records that the time is `now_ms`.
    ///
    /// Returns `LongPress` if the press reached the long-press time.
    pub const fn expire(&mut self, now_ms: u64) -> Option<SwitchEvent> {
        match self.deadline() {
            Some(deadline) if now_ms >= deadline => {
                self.state = State::LongPressed;
                Some(SwitchEvent::LongPress)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: u64 = 500;

    #[test]
    fn a_short_press_gives_initial_press_then_short_release() {
        let mut button = Button::new(LONG);
        assert_eq!(button.press(1000), Some(SwitchEvent::InitialPress));
        assert_eq!(button.deadline(), Some(1500));
        assert_eq!(button.expire(1200), None);
        assert_eq!(button.release(1300), Some(SwitchEvent::ShortRelease));
        assert_eq!(button.deadline(), None);
    }

    #[test]
    fn a_long_press_gives_long_press_then_long_release() {
        let mut button = Button::new(LONG);
        assert_eq!(button.press(1000), Some(SwitchEvent::InitialPress));
        assert_eq!(button.expire(1500), Some(SwitchEvent::LongPress));
        assert_eq!(button.deadline(), None);
        assert_eq!(button.expire(2000), None);
        assert_eq!(button.release(2500), Some(SwitchEvent::LongRelease));
    }

    #[test]
    fn a_release_after_a_missed_deadline_is_a_long_release() {
        let mut button = Button::new(LONG);
        button.press(1000);
        assert_eq!(button.release(1600), Some(SwitchEvent::LongRelease));
    }

    #[test]
    fn a_release_at_the_deadline_is_a_long_release() {
        let mut button = Button::new(LONG);
        button.press(1000);
        assert_eq!(button.release(1500), Some(SwitchEvent::LongRelease));
    }

    #[test]
    fn repeated_edges_give_no_events() {
        let mut button = Button::new(LONG);
        assert_eq!(button.release(1000), None);
        button.press(1000);
        assert_eq!(button.press(1100), None);
        button.release(1200);
        assert_eq!(button.release(1300), None);
    }

    #[test]
    fn the_next_press_starts_a_new_cycle() {
        let mut button = Button::new(LONG);
        button.press(1000);
        button.expire(1500);
        button.release(1600);
        assert_eq!(button.press(2000), Some(SwitchEvent::InitialPress));
        assert_eq!(button.deadline(), Some(2500));
    }
}
