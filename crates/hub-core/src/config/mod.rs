//! `config.json`: the model, its rules, its migrations and its storage
//! (BACKEND.md §2 `config`, DATA-MODEL.md §2–§3 and §8, ADR-0008).

pub mod migrate;
pub mod model;
pub mod store;
pub mod validate;
pub mod watch;

pub use model::*;
pub use store::{
    BACKUPS_KEPT, CONFIG_DIR_ENV, ConfigPaths, ConfigStore, LoadError, LoadSource, Loaded,
    SaveError, Saved, config_dir, load, save,
};
pub use validate::{Issue, check_secret_ref, is_loopback, validate};
pub use watch::{ConfigChange, ConfigWatcher};
