#[cfg(windows)]
pub mod demo;
#[cfg(windows)]
mod draw;
#[cfg(windows)]
mod gfx;
#[cfg(windows)]
mod look;
#[cfg(windows)]
mod motion;
pub mod path;
mod session;
#[cfg(windows)]
mod text;
#[cfg(windows)]
mod window;

pub use session::{Events, dismiss, show};

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub light: Option<bool>,
    pub corners: u8,
    pub accent: String,
    pub language: String,
    pub reduced: Option<bool>,
}

impl Default for Look {
    fn default() -> Self {
        Self { light: Some(false), corners: 100, accent: String::new(), language: String::new(), reduced: None }
    }
}
