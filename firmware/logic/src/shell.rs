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
//! - `SwitchEmit`: the shell gives a [`Job::Emit`]. [`endpoint_id`] gives
//!   the endpoint of the switch.
//! - `TimeNotifyAfter`: the shell keeps the timer with its due time. At the
//!   due time, [`Shell::expire`] answers the request.
//! - `TimeClear`: the shell removes the timer and answers the request at
//!   once.

use alloc::vec::Vec;

use crux_core::{Request, capability::Operation};
use crux_time::operation::NotifyAfter;
use shared::{Button, Core, Dimmer, Direction, Effect, Event, Switch, SwitchEmit, ViewModel};

/// Returns the Matter endpoint of the Generic Switch `switch`.
///
/// Endpoint 0 is the root endpoint. Endpoint 1 is not used. Thus the
/// buttons keep the endpoints 2 to 6, and a controller keeps its entities
/// for them.
#[must_use]
pub const fn endpoint_id(switch: Switch) -> u16 {
    match switch {
        Switch::Button(Button::Centre) => 2,
        Switch::Button(Button::Up) => 3,
        Switch::Button(Button::Down) => 4,
        Switch::Button(Button::Left) => 5,
        Switch::Button(Button::Right) => 6,
        Switch::Wheel(Direction::Clockwise) => 7,
        Switch::Wheel(Direction::Anticlockwise) => 8,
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
    /// Emit the Switch event on the endpoint of the switch.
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

    /// Sends an input `event` (a change of a button contact or a detent of
    /// the wheel) at the time of the input, `at_ms`, and returns the jobs.
    ///
    /// First, the timers that were due at `at_ms` expire. Thus a release
    /// after the long-press time is a long release, and a detent after the
    /// quiet time starts a new turn. This is also true when the task gets
    /// the input before it gets the timer.
    pub fn input(&mut self, event: Event, at_ms: u64) -> Vec<Job> {
        let mut jobs = self.expire(at_ms);
        jobs.extend(self.send(event, at_ms));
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

    use shared::{Contact, SwitchEvent};

    use super::*;

    /// The long-press time of the core, in milliseconds.
    const LONG_MS: u64 = 500;

    /// The quiet time of a batch of detents, in milliseconds.
    const QUIET_MS: u64 = 150;

    /// The maximum time of a batch of detents, in milliseconds.
    const BATCH_MS: u64 = 300;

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
        Job::Emit(SwitchEmit {
            switch: Switch::Button(button),
            event,
        })
    }

    const fn emit_turn(direction: Direction, count: u8) -> Job {
        Job::Emit(SwitchEmit {
            switch: Switch::Wheel(direction),
            event: SwitchEvent::MultiPressComplete { count },
        })
    }

    fn turn(shell: &mut Shell, direction: Direction, at_ms: u64) -> Vec<Job> {
        shell.input(Event::Wheel(direction), at_ms)
    }

    fn contact(shell: &mut Shell, button: Button, contact: Contact, at_ms: u64) -> Vec<Job> {
        shell.input(Event::Button { button, contact }, at_ms)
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

        let jobs = contact(&mut shell, Button::Centre, Contact::Open, 1600);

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

        let jobs = contact(&mut shell, Button::Centre, Contact::Open, 1499);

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
    fn each_button_has_its_own_endpoint_from_2() {
        let endpoints = Button::ALL.map(|button| endpoint_id(Switch::Button(button)));
        assert_eq!(endpoints, [2, 3, 4, 5, 6]);
    }

    #[test]
    fn each_direction_of_the_wheel_has_its_own_endpoint_after_the_buttons() {
        assert_eq!(endpoint_id(Switch::Wheel(Direction::Clockwise)), 7);
        assert_eq!(endpoint_id(Switch::Wheel(Direction::Anticlockwise)), 8);
    }

    #[test]
    fn the_first_detent_emits_at_once_and_the_next_detents_give_one_event() {
        let mut shell = started();

        assert_eq!(
            turn(&mut shell, Direction::Clockwise, 1000),
            [emit_turn(Direction::Clockwise, 1)]
        );
        assert_eq!(turn(&mut shell, Direction::Clockwise, 1100), []);
        assert_eq!(turn(&mut shell, Direction::Clockwise, 1200), []);
        assert_eq!(shell.next_due(), Some(1200 + QUIET_MS));

        assert_eq!(shell.expire(1200 + QUIET_MS - 1), []);
        assert_eq!(
            shell.expire(1200 + QUIET_MS),
            [emit_turn(Direction::Clockwise, 2)]
        );
        // The end of the turn clears the limit timer.
        assert_eq!(shell.timer_count(), 0);
        // A detent moves no button.
        assert_eq!(shell.view(), ViewModel::default());
    }

    #[test]
    fn one_detent_gives_one_event_and_nothing_after_the_quiet_time() {
        let mut shell = started();

        assert_eq!(
            turn(&mut shell, Direction::Anticlockwise, 1000),
            [emit_turn(Direction::Anticlockwise, 1)]
        );
        assert_eq!(shell.next_due(), Some(1000 + QUIET_MS));
        assert_eq!(shell.expire(1000 + QUIET_MS), []);
        assert_eq!(shell.timer_count(), 0);

        // The turn ended, so the next detent emits at once again.
        assert_eq!(
            turn(&mut shell, Direction::Anticlockwise, 2000),
            [emit_turn(Direction::Anticlockwise, 1)]
        );
    }

    #[test]
    fn the_limit_timer_and_then_the_quiet_timer_due_at_once_give_one_event() {
        let mut shell = started();
        for at_ms in [1000, 1100, 1200, 1300] {
            turn(&mut shell, Direction::Clockwise, at_ms);
        }

        // The run hook is late, so the limit timer (due at 1400) and the
        // quiet timer (due at 1450) are both due.
        assert_eq!(shell.expire(1500), [emit_turn(Direction::Clockwise, 3)]);
        assert_eq!(shell.timer_count(), 0);
    }

    #[test]
    fn the_quiet_timer_and_then_the_limit_timer_due_at_once_give_one_event() {
        let mut shell = started();
        turn(&mut shell, Direction::Clockwise, 1000);
        turn(&mut shell, Direction::Clockwise, 1100);

        // The run hook is late, so the quiet timer (due at 1250) and the
        // limit timer (due at 1400) are both due.
        assert_eq!(shell.expire(1500), [emit_turn(Direction::Clockwise, 1)]);
        assert_eq!(shell.timer_count(), 0);
    }

    #[test]
    fn a_slow_turn_gives_an_event_at_the_maximum_time_and_continues() {
        let mut shell = started();

        assert_eq!(
            turn(&mut shell, Direction::Anticlockwise, 1000),
            [emit_turn(Direction::Anticlockwise, 1)]
        );
        for at_ms in [1100, 1240, 1380] {
            assert_eq!(turn(&mut shell, Direction::Anticlockwise, at_ms), []);
        }
        assert_eq!(shell.next_due(), Some(1100 + BATCH_MS));

        assert_eq!(
            shell.expire(1100 + BATCH_MS),
            [emit_turn(Direction::Anticlockwise, 3)]
        );
        // The quiet timer of the last detent continues.
        assert_eq!(shell.timer_count(), 1);
        assert_eq!(shell.next_due(), Some(1380 + QUIET_MS));

        // The turn continues, so the next detent opens a new batch.
        assert_eq!(turn(&mut shell, Direction::Anticlockwise, 1450), []);
        assert_eq!(
            shell.expire(1450 + QUIET_MS),
            [emit_turn(Direction::Anticlockwise, 1)]
        );
        assert_eq!(shell.timer_count(), 0);
    }

    #[test]
    fn a_detent_after_a_missed_quiet_timer_starts_a_new_turn() {
        let mut shell = started();
        turn(&mut shell, Direction::Clockwise, 1000);
        turn(&mut shell, Direction::Clockwise, 1100);

        // The quiet timer was due at 1250, but the detent arrives first.
        let jobs = turn(&mut shell, Direction::Clockwise, 1300);

        assert_eq!(
            jobs,
            [
                emit_turn(Direction::Clockwise, 1),
                emit_turn(Direction::Clockwise, 1)
            ]
        );
        assert_eq!(shell.next_due(), Some(1300 + QUIET_MS));
        assert_eq!(shell.expire(1300 + QUIET_MS), []);
        assert_eq!(shell.timer_count(), 0);
    }

    #[test]
    fn a_reversal_gives_the_event_of_the_old_batch_and_the_new_detent_at_once() {
        let mut shell = started();
        turn(&mut shell, Direction::Clockwise, 1000);
        turn(&mut shell, Direction::Clockwise, 1050);
        turn(&mut shell, Direction::Clockwise, 1080);

        let jobs = turn(&mut shell, Direction::Anticlockwise, 1100);

        assert_eq!(
            jobs,
            [
                emit_turn(Direction::Clockwise, 2),
                emit_turn(Direction::Anticlockwise, 1)
            ]
        );
        assert_eq!(shell.timer_count(), 1);
        assert_eq!(shell.expire(1100 + QUIET_MS), []);
        assert_eq!(shell.timer_count(), 0);
    }

    #[test]
    fn a_fast_turn_gives_an_event_at_the_maximum_count() {
        let mut shell = started();
        let max = shared::features::wheel::MAX_PRESSES;
        assert_eq!(
            turn(&mut shell, Direction::Clockwise, 1000),
            [emit_turn(Direction::Clockwise, 1)]
        );

        for detent in 1..max {
            let at_ms = 1000 + u64::from(detent) * 20;
            assert_eq!(turn(&mut shell, Direction::Clockwise, at_ms), []);
        }
        let last_ms = 1000 + u64::from(max) * 20;
        let jobs = turn(&mut shell, Direction::Clockwise, last_ms);

        assert_eq!(jobs, [emit_turn(Direction::Clockwise, max)]);
        // The quiet timer of the turn runs.
        assert_eq!(shell.timer_count(), 1);
        assert_eq!(shell.expire(last_ms + QUIET_MS), []);
        assert_eq!(shell.timer_count(), 0);
    }

    #[test]
    fn a_button_and_the_wheel_at_the_same_time() {
        let mut shell = started();
        close(&mut shell, Button::Left, 1000);

        assert_eq!(
            turn(&mut shell, Direction::Clockwise, 1100),
            [emit_turn(Direction::Clockwise, 1)]
        );
        assert_eq!(shell.expire(1100 + QUIET_MS), []);
        assert_eq!(
            contact(&mut shell, Button::Left, Contact::Open, 1450),
            [
                moved(Button::Left, 0),
                emit(Button::Left, SwitchEvent::ShortRelease)
            ]
        );
        assert_eq!(shell.timer_count(), 0);
    }
}
