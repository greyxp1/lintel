pub mod audio;
pub mod media;
pub mod process;
pub mod state;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
