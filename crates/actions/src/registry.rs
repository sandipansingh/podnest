use std::collections::BTreeMap;

use anyhow::Context;
use async_trait::async_trait;
use podnest_core::{OrInternal, Result, Secret};
use podnest_db::WriteTx;
use serde_json::Value;

use crate::{Action, Change, Cx, Feature, Risk, Target, Undo};

/// One registered action. `register_action!` makes it.
#[derive(Clone, Copy)]
pub struct Entry {
    pub name: &'static str,
    pub permission: &'static str,
    pub risk: Risk,
    /// Whether the setting `mcp.allowed_actions` may name it.
    pub ai_may_be_allowed: bool,
    parse: fn(Value) -> Result<Box<dyn AnyAction>>,
}

impl Entry {
    pub const fn of<A: Action>() -> Self {
        Self {
            name: A::NAME,
            permission: A::PERMISSION,
            risk: A::RISK,
            ai_may_be_allowed: A::AI_MAY_BE_ALLOWED,
            parse: parse::<A>,
        }
    }
}

fn parse<A: Action>(args: Value) -> Result<Box<dyn AnyAction>> {
    Ok(Box::new(serde_json::from_value::<A>(args).internal()?))
}

inventory::collect!(Entry);

/// Makes an action known by its name, so that plans and undo can run it. Put it next to the action.
#[macro_export]
macro_rules! register_action {
    ($action:ty) => {
        $crate::inventory::submit! { $crate::Entry::of::<$action>() }
    };
}

/// Every action in the program.
pub struct Registry(BTreeMap<&'static str, Entry>);

impl Registry {
    /// Finds all registered actions. Two with the same name are a mistake in the code, so that
    /// stops the program right at the start.
    pub fn collect() -> Self {
        let mut entries = BTreeMap::new();
        for entry in inventory::iter::<Entry> {
            assert!(
                entries.insert(entry.name, *entry).is_none(),
                "two actions are named {}",
                entry.name
            );
        }
        Self(entries)
    }

    /// Sorted by name.
    pub fn names(&self) -> Vec<&'static str> {
        self.0.keys().copied().collect()
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.0.values()
    }

    pub(crate) fn parse(&self, name: &str, args: Value) -> Result<Box<dyn AnyAction>> {
        let entry = self.0.get(name).with_context(|| format!("there is no action {name}"))?;
        (entry.parse)(args)
    }
}

/// An action whose type is only known while the program runs.
#[async_trait]
pub(crate) trait AnyAction: Send + Sync {
    fn entry(&self) -> Entry;
    fn args(&self) -> Result<Value>;
    async fn find_target(&self, tx: &WriteTx) -> Result<Target>;
    async fn find_needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>>;
    async fn find_features(&self, tx: &WriteTx) -> Result<Vec<Feature>>;
    async fn show(&self, tx: &WriteTx) -> Result<Change>;
    fn hidden_values(&self) -> Vec<(&'static str, Secret)>;
    fn actual_risk(&self) -> Risk;
    async fn make(&self, cx: &Cx, tx: &WriteTx) -> Result<(Value, Undo)>;
}

#[async_trait]
impl<A: Action> AnyAction for A {
    fn entry(&self) -> Entry {
        Entry::of::<A>()
    }

    fn args(&self) -> Result<Value> {
        serde_json::to_value(self).internal()
    }

    async fn find_target(&self, tx: &WriteTx) -> Result<Target> {
        self.target(tx).await
    }

    async fn find_needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        self.needs(tx).await
    }

    async fn find_features(&self, tx: &WriteTx) -> Result<Vec<Feature>> {
        self.needs_feature(tx).await
    }

    async fn show(&self, tx: &WriteTx) -> Result<Change> {
        self.preview(tx).await
    }

    fn hidden_values(&self) -> Vec<(&'static str, Secret)> {
        self.hidden()
    }

    fn actual_risk(&self) -> Risk {
        self.risk()
    }

    async fn make(&self, cx: &Cx, tx: &WriteTx) -> Result<(Value, Undo)> {
        let (output, undo) = self.apply(cx, tx).await?;
        Ok((serde_json::to_value(output).internal()?, undo))
    }
}
