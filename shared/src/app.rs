//! The root of the app: the events, the effects, the model, the view model
//! and the dispatch to the features.

use crux_core::{App, Command, macros::effect, render::RenderOperation, render::render};
use crux_time::operation as time;

use crate::{
    capabilities::switch::SwitchEmit,
    features::{buttons, wheel},
};

/// A button of the ANO wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    /// The button in the centre of the wheel.
    Centre,
    /// The button at the top of the wheel.
    Up,
    /// The button at the bottom of the wheel.
    Down,
    /// The button at the left of the wheel.
    Left,
    /// The button at the right of the wheel.
    Right,
}

impl Button {
    /// The number of buttons.
    pub const COUNT: usize = 5;

    /// All the buttons, in the order of [`Button::index`].
    pub const ALL: [Self; Self::COUNT] =
        [Self::Centre, Self::Up, Self::Down, Self::Left, Self::Right];

    /// Returns the position of the button in [`Button::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// The direction of a detent of the wheel, as the user sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// A clockwise turn.
    Clockwise,
    /// An anticlockwise turn.
    Anticlockwise,
}

/// The state of a button contact, after the shell removed the bounce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Contact {
    /// The contact is closed: the button is down.
    Closed,
    /// The contact is open: the button is up.
    Open,
}

/// The events of the core.
///
/// The shell sends the public variants. The core makes the wrapper variant
/// at the end from the answers to its effects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The shell has started. The core does nothing until it gets this event.
    ///
    /// A second `Start` forgets the presses and the turn of the wheel that
    /// are in progress, and sends no Switch event for them.
    Start,
    /// The contact of a button changed. Refer to
    /// [`buttons`](crate::features::buttons).
    ///
    /// The shell removes the bounce, and sends each change once. The core
    /// ignores a contact that did not change.
    Button {
        /// The button.
        button: Button,
        /// The new state of the contact.
        contact: Contact,
    },
    /// The wheel turned one detent in a direction. Refer to
    /// [`wheel`](crate::features::wheel).
    ///
    /// The shell sends one event for each detent. The shell corrects the
    /// direction for the wiring.
    Wheel(Direction),

    /// The internal events of the buttons feature. The core makes them from
    /// its long-press timers. The shell never sends them.
    Buttons(buttons::Event),
    /// The internal events of the wheel feature. The core makes them from the
    /// timers of a turn of the wheel. The shell never sends them.
    Batch(wheel::Event),
}

/// The effects that the core asks the shell to do.
#[effect]
#[derive(Debug)]
pub enum Effect {
    /// Ask the shell to read the view model again, because the position of a
    /// button changed.
    Render(RenderOperation),
    /// Emit a Matter Switch event: a press, a long press or a release of a
    /// button, or a number of detents of the wheel.
    SwitchEmit(SwitchEmit),
    /// Start the long-press timer of a button, or a timer of a turn of the
    /// wheel.
    TimeNotifyAfter(time::NotifyAfter),
    /// Clear the long-press timer of a button that opened before the
    /// long-press time, or a timer of a turn or a batch that ended.
    TimeClear(time::ClearTimer),
}

/// The state of the core.
#[derive(Debug, Default)]
pub enum Model {
    /// The core has not got the `Start` event yet.
    #[default]
    Idle,
    /// The core has got the `Start` event.
    Running {
        /// The state of the buttons.
        buttons: buttons::State,
        /// The state of the wheel.
        wheel: wheel::State,
    },
}

/// The data that a shell shows or uses.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ViewModel {
    /// The position of each button, in the order of [`Button::ALL`].
    positions: [u8; Button::COUNT],
}

impl ViewModel {
    /// Returns the position of `button`, for the `CurrentPosition` attribute
    /// of the Switch cluster. The value is 0 if the button is up, and 1 if it
    /// is down. Before `Start`, each button is at 0.
    #[must_use]
    pub const fn position(self, button: Button) -> u8 {
        self.positions[button.index()]
    }
}

impl From<&Model> for ViewModel {
    fn from(model: &Model) -> Self {
        match model {
            Model::Idle => Self::default(),
            Model::Running { buttons, .. } => Self {
                positions: Button::ALL.map(|button| buttons.position(button)),
            },
        }
    }
}

/// The command type of the app.
pub type Cmd = Command<Effect, Event>;

/// The dimmer app. It has no state of its own: the [`Model`] holds the state.
#[derive(Default)]
pub struct Dimmer;

impl App for Dimmer {
    type Event = Event;
    type Model = Model;
    type ViewModel = ViewModel;
    type Effect = Effect;

    fn update(&self, event: Event, model: &mut Model) -> Cmd {
        match event {
            Event::Start => start(model),
            Event::Button { button, contact } => buttons::contact(button, contact, model),
            Event::Wheel(direction) => wheel::detent(direction, model),
            Event::Buttons(event) => buttons::update(event, model),
            Event::Batch(event) => wheel::update(event, model),
        }
    }

    fn view(&self, model: &Model) -> ViewModel {
        model.into()
    }
}

/// Starts the core, or starts it again. Each button is up, and no turn of
/// the wheel is in progress.
fn start(model: &mut Model) -> Cmd {
    buttons::reset(model);
    wheel::reset(model);
    *model = Model::Running {
        buttons: buttons::State::default(),
        wheel: wheel::State::default(),
    };
    render()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_renders_with_each_button_up() {
        let app = Dimmer;
        let mut model = Model::default();
        assert_eq!(app.view(&model), ViewModel::default());

        app.update(Event::Start, &mut model).expect_only_render();

        assert!(matches!(model, Model::Running { .. }));
        let view = app.view(&model);
        for button in Button::ALL {
            assert_eq!(view.position(button), 0);
        }
    }

    #[test]
    fn the_index_is_the_position_in_all() {
        for (index, button) in Button::ALL.into_iter().enumerate() {
            assert_eq!(button.index(), index);
        }
    }
}
