//! Reading a change as code rather than as lines.
//!
//! The screen is a plain function of [`App`]: the state is built once, the drawing
//! reads it and never writes, and the event loop only moves a cursor. That is what
//! makes a terminal interface testable without a terminal.

pub mod app;
pub mod ui;

pub use app::{
    App, Block, Body, Call, Caller, Candidate, ImpactRow, Outcome, Overlap, Reached, Row, View,
    is_test, key, reach,
};
pub use ui::{press, render_once, run, terminal_size};
