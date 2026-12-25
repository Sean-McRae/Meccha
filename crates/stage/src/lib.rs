//! The bottom of the terminal, for a program that prints above it.
//!
//! - [`Stage`]: a live region of styled rows. A frame is compared with the
//!   one on screen, and only the cells that changed are sent, in one write.
//! - [`Clock`]: the one timer behind every motion. It sleeps when nothing
//!   moves.
//! - [`width`]: how many columns text takes, by grapheme cluster, as this
//!   terminal counts them.
//! - [`clean`]: text from programs without what a terminal would obey.
//! - [`ease`]: curves and color mixing for motions.
//!
//! Nothing here knows what is shown.

pub mod cells;
pub mod clean;
pub mod clock;
pub mod ease;
pub mod stage;
pub mod width;

pub use clock::Clock;
pub use stage::{Frame, Line, Picture, Size, Stage};
