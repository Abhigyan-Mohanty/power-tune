pub mod gui;
pub mod log;
pub mod model;
pub mod nvml;
pub mod root;
pub mod sys;
pub mod tui;
pub mod user;

pub type Res<T> = Result<T, String>;
