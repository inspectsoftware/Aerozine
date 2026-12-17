pub mod brand;
pub mod card;
pub mod follow;
pub mod game;
pub mod log;
pub mod model;
pub mod region;
pub mod spawn;
#[cfg(windows)]
mod strings;
pub mod turbo;
pub mod updater;
pub mod uri;

pub use brand::Brand;
pub use card::{Events, Look, dismiss, show, warm};
pub use follow::{Follow, Found, follow};
pub use turbo::{AerozineConfig, TurboConfig};

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
