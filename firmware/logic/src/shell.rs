//! The shell logic of the firmware: it owns the Crux core, keeps the timers
//! of the core, and turns the effects of the core into [`Job`] values for the
//! Matter stack.
//!
//! The core locks panic if two tasks use the core at the same time, so one
//! task owns the [`Shell`]. The shell does not read a clock. The task gives
//! it the time in milliseconds with each call, and calls [`Shell::expire`]
//! at the time that [`Shell::next_due`] gives.
//!
//! The shell performs the effects of the core as follows:
//!
//! - `Render`: the shell compares the view model with the last one, and
//!   gives a [`Job::Moved`] for each button with a new position.
//! - `SwitchEmit`: the shell gives a [`Job::Emit`].
//! - `TimeNotifyAfter`: the shell keeps the timer with its due time. At the
//!   due time, [`Shell::expire`] answers the request.
//! - `TimeClear`: the shell removes the timer and answers the request at
//!   once.

use alloc::vec::Vec;

use crux_core::{Request, capability::Operation};
use crux_time::operation::NotifyAfter;
use shared::{Button, Contact, Core, Dimmer, Effect, Event, SwitchEmit, ViewModel};

/// Returns the Matter endpoint of the Generic Switch of `button`. Endpoint
/// 0 is the root endpoint, and endpoint 1 is the light.
#[must_use]
pub const fn endpoint_id(button: Button) -> u16 {
    match button {
        Button::Centre => 2,
        Button::Up => 3,
        Button::Down => 4,
        Button::Left => 5,
        Button::Right => 6,
    }
}

/// Work for the Matter stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    /// The position of `button` changed. Store the position for the
    /// `CurrentPosition` attribute of the Switch cluster of the button, then
    /// tell the Matter stack that the attribute changed.
    Moved {
        /// The button.
        button: Button,
        /// The new position: 0 if the button is up, 1 if it is down.
        position: u8,
    },
    /// Emit the Switch event on the endpoint of the button.
    Emit(SwitchEmit),
}

/// A timer that runs.
struct Timer {
    due_ms: u64,
    request: Request<NotifyAfter>,
}

/// The shell logic. One task owns it.
pub struct Shell {
    core: Core<Dimmer>,
    timers: Vec<Timer>,
    /// The view model at the last `Render`.
    view: ViewModel,
}

impl Default for Shell {
    fn default() -> Self {
        Self::new()
    }
}

impl Shell {
    /// Makes a shell with a new core. The core does nothing until it gets
    /// `Event::Start`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            core: Core::new(),
            timers: Vec::new(),
            view: ViewModel::default(),
        }
    }

    /// Sends `event` to the core at the time `now_ms`, and returns the jobs.
    pub fn send(&mut self, event: Event, now_ms: u64) -> Vec<Job> {
        let effects = self.core.process_event(event);
        let mut jobs = Vec::new();
        self.process(effects, now_ms, &mut jobs);
        jobs
    }

    /// Sends a change of the contact of `button` at the time of the edge,
    /// `at_ms`, and returns the jobs.
    ///
    /// First, the timers that were due at `at_ms` expire. Thus a release
    /// after the long-press time is a long release, also when the task gets
    /// the change before it gets the timer.
    pub fn contact(&mut self, button: Button, contact: Contact, at_ms: u64) -> Vec<Job> {
        let mut jobs = self.expire(at_ms);
        jobs.extend(self.send(Event::Button { button, contact }, at_ms));
        jobs
    }

    /// Returns the time at which the next timer is due, or `None` if no
    /// timer runs.
    #[must_use]
    pub fn next_due(&self) -> Option<u64> {
        self.timers.iter().map(|timer| timer.due_ms).min()
    }

    /// Answers each timer that is due at `now_ms`, from the earliest, and
    /// returns the jobs.
    pub fn expire(&mut self, now_ms: u64) -> Vec<Job> {
        let mut due = Vec::new();
        let mut index = 0;
        while index < self.timers.len() {
            if self.timers[index].due_ms <= now_ms {
                due.push(self.timers.remove(index));
            } else {
                index += 1;
            }
        }
        due.sort_by_key(|timer| timer.due_ms);
        let mut jobs = Vec::new();
        for mut timer in due {
            let id = timer.request.operation.id;
            let effects = resolve(&self.core, &mut timer.request, id);
            self.process(effects, now_ms, &mut jobs);
        }
        jobs
    }

    /// Returns the view model at the last `Render`.
    #[must_use]
    pub const fn view(&self) -> ViewModel {
        self.view
    }

    /// Returns the number of timers that run.
    #[must_use]
    pub const fn timer_count(&self) -> usize {
        self.timers.len()
    }

    /// Performs `effects` and the effects that follow from them. Adds the
    /// jobs to `jobs`.
    fn process(&mut self, effects: Vec<Effect>, now_ms: u64, jobs: &mut Vec<Job>) {
        let mut pending = effects;
        while !pending.is_empty() {
            for effect in core::mem::take(&mut pending) {
                pending.extend(self.perform(effect, now_ms, jobs));
            }
        }
    }

    /// Performs one effect. Adds the jobs to `jobs`, and returns the new
    /// effects of the core.
    fn perform(&mut self, effect: Effect, now_ms: u64, jobs: &mut Vec<Job>) -> Vec<Effect> {
        match effect {
            Effect::Render(_) => {
                let view = self.core.view();
                for button in Button::ALL {
                    let position = view.position(button);
                    if position != self.view.position(button) {
                        jobs.push(Job::Moved { button, position });
                    }
                }
                self.view = view;
                Vec::new()
            }
            Effect::SwitchEmit(request) => {
                jobs.push(Job::Emit(request.operation));
                Vec::new()
            }
            Effect::TimeNotifyAfter(request) => {
                let after = core::time::Duration::from(request.operation.duration);
                let after = u64::try_from(after.as_millis()).unwrap_or(u64::MAX);
                self.timers.push(Timer {
                    due_ms: now_ms.saturating_add(after),
                    request,
                });
                Vec::new()
            }
            Effect::TimeClear(mut request) => {
                let id = request.operation.id;
                self.timers.retain(|timer| timer.request.operation.id != id);
                resolve(&self.core, &mut request, id)
            }
        }
    }
}

/// Gives the core the answer to a request, and returns the new effects. If
/// the core no longer waits for the answer, returns no effects.
fn resolve<Op: Operation>(
    core: &Core<Dimmer>,
    request: &mut Request<Op>,
    output: Op::Output,
) -> Vec<Effect> {
    core.resolve(request, output).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use shared::SwitchEvent;

    use super::*;

    /// The long-press time of the core, in milliseconds.
    const LONG_MS: u64 = 500;

    fn started() -> Shell {
        let mut shell = Shell::new();
        assert_eq!(shell.send(Event::Start, 0), []);
        shell
    }

    fn close(shell: &mut Shell, button: Button, now_ms: u64) -> Vec<Job> {
        shell.send(
            Event::Button {
                button,
                contact: Contact::Closed,
            },
            now_ms,
        )
    }

    fn open(shell: &mut Shell, button: Button, now_ms: u64) -> Vec<Job> {
        shell.send(
            Event::Button {
                button,
                contact: Contact::Open,
            },
            now_ms,
        )
    }

    const fn moved(button: Button, position: u8) -> Job {
        Job::Moved { button, position }
    }

    const fn emit(button: Button, event: SwitchEvent) -> Job {
        Job::Emit(SwitchEmit { button, event })
    }

    #[test]
    fn start_gives_no_jobs_and_no_timers() {
        let shell = started();
        assert_eq!(shell.timer_count(), 0);
        assert_eq!(shell.next_due(), None);
        assert_eq!(shell.view(), ViewModel::default());
    }

    #[test]
    fn a_close_moves_the_button_emits_and_starts_a_timer() {
        let mut shell = started();

        let jobs = close(&mut shell, Button::Centre, 1000);

        assert_eq!(
            jobs,
            [
                moved(Button::Centre, 1),
                emit(Button::Centre, SwitchEvent::InitialPress)
            ]
        );
        assert_eq!(shell.next_due(), Some(1000 + LONG_MS));
        assert_eq!(shell.view().position(Button::Centre), 1);
    }

    #[test]
    fn a_long_press_emits_at_the_due_time() {
        let mut shell = started();
        close(&mut shell, Button::Up, 1000);

        assert_eq!(shell.expire(1499), []);
        assert_eq!(shell.timer_count(), 1);
        assert_eq!(
            shell.expire(1500),
            [emit(Button::Up, SwitchEvent::LongPress)]
        );
        assert_eq!(shell.timer_count(), 0);

        assert_eq!(
            open(&mut shell, Button::Up, 2000),
            [
                moved(Button::Up, 0),
                emit(Button::Up, SwitchEvent::LongRelease)
            ]
        );
    }

    #[test]
    fn a_short_press_clears_the_timer() {
        let mut shell = started();
        close(&mut shell, Button::Down, 1000);

        let jobs = open(&mut shell, Button::Down, 1200);

        assert_eq!(
            jobs,
            [
                moved(Button::Down, 0),
                emit(Button::Down, SwitchEvent::ShortRelease)
            ]
        );
        assert_eq!(shell.timer_count(), 0);
        assert_eq!(shell.expire(5000), []);
    }

    #[test]
    fn a_release_after_a_missed_timer_is_a_long_release() {
        let mut shell = started();
        close(&mut shell, Button::Centre, 1000);

        let jobs = shell.contact(Button::Centre, Contact::Open, 1600);

        assert_eq!(
            jobs,
            [
                emit(Button::Centre, SwitchEvent::LongPress),
                moved(Button::Centre, 0),
                emit(Button::Centre, SwitchEvent::LongRelease)
            ]
        );
        assert_eq!(shell.timer_count(), 0);
    }

    #[test]
    fn a_release_before_the_timer_is_a_short_release() {
        let mut shell = started();
        close(&mut shell, Button::Centre, 1000);

        let jobs = shell.contact(Button::Centre, Contact::Open, 1499);

        assert_eq!(
            jobs,
            [
                moved(Button::Centre, 0),
                emit(Button::Centre, SwitchEvent::ShortRelease)
            ]
        );
    }

    #[test]
    fn timers_of_two_buttons_expire_in_order() {
        let mut shell = started();
        close(&mut shell, Button::Right, 1100);
        close(&mut shell, Button::Left, 1000);
        assert_eq!(shell.timer_count(), 2);
        assert_eq!(shell.next_due(), Some(1500));

        assert_eq!(
            shell.expire(1600),
            vec![
                emit(Button::Left, SwitchEvent::LongPress),
                emit(Button::Right, SwitchEvent::LongPress)
            ]
        );
        assert_eq!(shell.next_due(), None);
    }

    #[test]
    fn each_button_has_its_own_endpoint_after_the_light() {
        let endpoints = Button::ALL.map(endpoint_id);
        assert_eq!(endpoints, [2, 3, 4, 5, 6]);
    }
}
