use std::sync::Arc;

use podnest_actions::Cx;
use podnest_core::Config;

use crate::{EngineClient, guard::Tries};

/// What every handler can use. Cloning it is cheap.
#[derive(Clone)]
pub struct AppState {
    pub cx: Cx,
    pub engine: EngineClient,
    pub config: Arc<Config>,
    /// Counts wrong passwords and codes, by email and by address.
    pub tries: Arc<Tries>,
}

impl AppState {
    pub fn new(cx: Cx, engine: EngineClient, config: &Config) -> Self {
        Self { cx, engine, config: Arc::new(config.clone()), tries: Arc::default() }
    }
}
