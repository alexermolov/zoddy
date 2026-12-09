pub use env_var::{EnvVar, bool_env_var, env_var};
use std::sync::LazyLock;

/// Whether Zoddy is running in stateless mode.
/// When true, Zoddy will use in-memory databases instead of persistent storage.
pub static ZODDY_STATELESS: LazyLock<bool> = bool_env_var!("ZODDY_STATELESS");
