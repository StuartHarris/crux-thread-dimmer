//! The root of the app: the events, the model, the view model and the effects.

use crux_core::{App, Command, macros::effect, render::RenderOperation, render::render};

/// The dimmer app. It has no state of its own: the [`Model`] holds the state.
#[derive(Default)]
pub struct Dimmer;

/// The events that a shell sends to the core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The shell has started. The core does nothing until it gets this event.
    Start,
}

/// The state of the core. It is an enum, so that each state holds only its own data.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum Model {
    /// The core has not got the `Start` event yet.
    #[default]
    Idle,
    /// The core has got the `Start` event.
    Running,
}

/// The data that a shell shows or uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewModel {
    /// The core is not running.
    Idle,
    /// The core is running.
    Running,
}

/// The requests that the core makes to the shell.
#[effect]
#[derive(Debug)]
pub enum Effect {
    /// Ask the shell to read the view model again.
    Render(RenderOperation),
}

impl App for Dimmer {
    type Event = Event;
    type Model = Model;
    type ViewModel = ViewModel;
    type Effect = Effect;

    fn update(&self, event: Event, model: &mut Model) -> Command<Effect, Event> {
        match event {
            Event::Start => {
                *model = Model::Running;
                render()
            }
        }
    }

    fn view(&self, model: &Model) -> ViewModel {
        match model {
            Model::Idle => ViewModel::Idle,
            Model::Running => ViewModel::Running,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_renders_and_runs() {
        let app = Dimmer;
        let mut model = Model::default();
        assert_eq!(app.view(&model), ViewModel::Idle);

        app.update(Event::Start, &mut model).expect_only_render();

        assert_eq!(model, Model::Running);
        assert_eq!(app.view(&model), ViewModel::Running);
    }
}
