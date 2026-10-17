//! presentation-time: when what a surface committed was shown, told to the
//! clients that ask, as the display flips to the frame that holds it.

use std::time::Duration;

use smithay::{
    reexports::{
        wayland_protocols::wp::presentation_time::server::{
            wp_presentation::{self, WpPresentation},
            wp_presentation_feedback::{self, Kind, WpPresentationFeedback},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, Weak, protocol::wl_surface::WlSurface,
        },
    },
    utils::{ClockSource, Monotonic},
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{Cacheable, TraversalAction, with_states, with_surface_tree_downward},
    },
};

use crate::outputs::{Output, WeakOutput};
use crate::state::State;

const VERSION: u32 = 2;
const VARIABLE_SINCE: u32 = 2;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpPresentation, _>(VERSION, Presentation);
}

/// How a display refreshes: every period, or at most that often.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    Fixed(Duration),
    Variable(Duration),
}

#[derive(Debug, Default)]
struct Feedbacks(Vec<WpPresentationFeedback>);

impl Cacheable for Feedbacks {
    fn commit(&mut self, _display: &DisplayHandle) -> Self {
        Self(std::mem::take(&mut self.0))
    }

    /// An update not yet shown when a newer one comes is never shown, so
    /// what was asked of it is discarded, whether the newer asks or not.
    fn merge_into(mut self, into: &mut Self, _display: &DisplayHandle) {
        for feedback in std::mem::replace(&mut into.0, std::mem::take(&mut self.0)) {
            feedback.discarded();
        }
    }
}

impl Drop for Feedbacks {
    fn drop(&mut self) {
        for feedback in self.0.drain(..) {
            feedback.discarded();
        }
    }
}

/// What the surfaces drawn into a frame for an output asked to hear of
/// it, until the display shows it.
#[derive(Debug)]
pub struct Presented {
    output: WeakOutput,
    taken: Vec<(Weak<WlSurface>, WpPresentationFeedback)>,
}

impl Presented {
    pub fn new(output: &Output) -> Self {
        Self {
            output: output.downgrade(),
            taken: Vec::new(),
        }
    }

    /// Takes what the surfaces of `root`'s tree asked to hear of their
    /// updates as they stand.
    pub fn take(&mut self, root: &WlSurface) {
        with_surface_tree_downward(
            root,
            (),
            |_, _, ()| TraversalAction::DoChildren(()),
            |surface, states, ()| {
                let mut feedbacks = states.cached_state.get::<Feedbacks>();
                let taken = std::mem::take(&mut feedbacks.current().0);
                self.taken.extend(
                    taken
                        .into_iter()
                        .map(|feedback| (surface.downgrade(), feedback)),
                );
            },
            |_, _, ()| true,
        );
    }

    /// Tells that the frame was shown at `time` on the monotonic clock,
    /// at refresh `sequence` of the display.
    pub fn presented(mut self, time: Duration, refresh: Refresh, sequence: u64, flags: Kind) {
        let Some(output) = self.output.upgrade() else {
            return;
        };
        let (seconds, nanoseconds) = (time.as_secs(), time.subsec_nanos());
        for (surface, feedback) in self.taken.drain(..) {
            // What a surface destroyed meanwhile committed was never shown.
            let Some(client) = surface.upgrade().ok().and_then(|surface| surface.client()) else {
                feedback.discarded();
                continue;
            };
            for bound in output.client_outputs(&client) {
                feedback.sync_output(&bound);
            }
            let period = match refresh {
                Refresh::Fixed(period) => period,
                Refresh::Variable(period) if feedback.version() >= VARIABLE_SINCE => period,
                Refresh::Variable(_) => Duration::ZERO,
            };
            feedback.presented(
                (seconds >> 32) as u32,
                seconds as u32,
                nanoseconds,
                u32::try_from(period.as_nanos()).unwrap_or(u32::MAX),
                (sequence >> 32) as u32,
                sequence as u32,
                flags,
            );
        }
    }
}

impl Presented {
    /// Tells that the frame will never be shown.
    pub fn discarded(mut self) {
        for (_, feedback) in self.taken.drain(..) {
            feedback.discarded();
        }
    }
}

impl Drop for Presented {
    fn drop(&mut self) {
        for (_, feedback) in self.taken.drain(..) {
            feedback.discarded();
        }
    }
}

#[derive(Debug)]
struct Presentation;

impl GlobalDispatch2<WpPresentation, State> for Presentation {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpPresentation>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init
            .init(resource, Presentation)
            .clock_id(Monotonic::ID as u32);
    }
}

impl Dispatch2<WpPresentation, State> for Presentation {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WpPresentation,
        request: wp_presentation::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wp_presentation::Request::Feedback { surface, callback } = request else {
            return;
        };
        let feedback = data_init.init(callback, Asked);
        with_states(&surface, |states| {
            states
                .cached_state
                .get::<Feedbacks>()
                .pending()
                .0
                .push(feedback);
        });
    }
}

#[derive(Debug)]
struct Asked;

impl Dispatch2<WpPresentationFeedback, State> for Asked {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WpPresentationFeedback,
        _request: wp_presentation_feedback::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}
