//! The person's camera. Only for who has their word for it: whoever calls
//! [`open`] switches it on. It is off again as soon as what it gives is
//! dropped, also while it is still opening.

use crate::stream::Views;

#[cfg(windows)]
#[path = "camera_win.rs"]
mod win;

/// The first camera of this computer.
pub fn open() -> Result<Box<dyn Views>, String> {
    #[cfg(windows)]
    return Ok(Box::new(win::Camera::open()?));
    #[cfg(not(windows))]
    return crate::stream::Film::open(&crate::stream::Place::Camera).map(|f| Box::new(f) as Box<dyn Views>);
}
