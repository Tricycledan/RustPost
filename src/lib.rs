pub mod account;
pub mod admin;
pub mod auth;
pub mod backup;
pub mod cli;
pub mod compression;
pub mod config;
pub mod console;
pub mod csrf;
pub mod db;
pub mod demo_seed;
pub mod error;
/// Original application error paths, retained for library callers.
pub mod errors {
    pub use crate::error::{AppError, AppResult, ComposerField};
}
pub mod favicon;
pub mod ffmpeg;
pub mod identity;
pub mod instance;
pub mod logging;
pub mod media;
pub mod portability;
pub mod rate_limit;
mod recovery;
pub mod registration_captcha;
mod rejection;
pub mod render;
pub mod runtime;
pub mod server;
pub mod social;
pub mod terminal;
pub mod tor;
pub mod validation;
pub mod youtube;

pub mod updates;

pub mod background;

pub mod storage_limits;

#[cfg(test)]
mod features_regressions;
