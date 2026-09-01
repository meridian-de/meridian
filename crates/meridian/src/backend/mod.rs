//! Where outputs are drawn and input comes from.

pub mod gpu;
pub mod headless;

use std::time::Instant;

use smithay::{
    output::{Mode, Output},
    utils::{Physical, Size},
};

pub use gpu::{Capture, Gpu};
use headless::Headless;

use crate::state::Shell;

pub enum Backend {
    Headless(Headless),
}

impl Backend {
    pub fn gpu(&self) -> &Gpu {
        match self {
            Self::Headless(headless) => &headless.gpu,
        }
    }

    pub fn gpu_mut(&mut self) -> &mut Gpu {
        match self {
            Self::Headless(headless) => &mut headless.gpu,
        }
    }

    /// Makes an output of the given size, or a default one.
    pub fn add_output(&mut self, size: Option<Size<i32, Physical>>) -> anyhow::Result<Output> {
        match self {
            Self::Headless(headless) => headless.add_output(size),
        }
    }

    pub fn remove_output(&mut self, output: &Output) {
        match self {
            Self::Headless(headless) => headless.remove_output(output),
        }
    }

    pub fn set_mode(&mut self, output: &Output, mode: Mode) -> anyhow::Result<()> {
        match self {
            Self::Headless(headless) => headless.set_mode(output, mode),
        }
    }

    pub fn capture(&mut self, output: &Output, capture: Capture) {
        match self {
            Self::Headless(headless) => headless.capture(output, capture),
        }
    }

    /// Draws what changed on every output, and hands out the pictures
    /// waiting for a frame. The outputs whose picture changed.
    pub fn render(&mut self, shell: &mut Shell, now: Instant) -> Vec<Output> {
        match self {
            Self::Headless(headless) => headless.render(shell, now),
        }
    }
}
