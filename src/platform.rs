//! What the app needs from the machine it runs on. `kindle.rs` is the device; the host build has
//! no screen and drives the app from tests and the screenshot command instead.
use crate::gfx::Rect;

/// How an area of the screen is refreshed. E-ink trades speed against quality:
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refresh {
    /// Black and white only, immediate: live pen strokes.
    Ink,
    /// Grays, quick, no flash: typing and other small black-and-white changes.
    Ui,
    /// Colour, no flash: the normal redraw.
    Color,
    /// Colour with a full flash that clears ghosting: changing screens.
    Full,
}

/// An area of the app's picture that changed and how to show it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Damage {
    pub rect: Rect,
    pub mode: Refresh,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Down,
    Move,
    Up,
}
