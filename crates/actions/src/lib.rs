//! The one path for every change in Podnest.
//!
//! A change is a type that implements [`Action`]. [`run`] checks the permission, makes the change,
//! writes the audit record and saves how to undo it, all in one transaction. Nothing else may
//! change Podnest's data because of what a person, a key or an AI asked for.
//!
//! To add one, write it in `src/areas/<area>/` and put `register_action!(YourAction);` next to it.
//! `src/areas/projects` is the example to follow.

mod actor;
/// The actions of every area. The folders are found by `build.rs`.
pub mod areas {
    include!(concat!(env!("OUT_DIR"), "/areas.rs"));
}
mod audit;
pub mod features;
mod permission;
mod plan;
mod registry;
mod run;
pub mod testing;
mod undo;

pub use actor::{Actor, ActorKind};
pub use audit::{Change, Target, first_broken_record, mark, record};
pub use features::{Feature, Features};
pub use permission::{
    Access, BUILT_IN_ROLES, GIVE_ACCESS, LOCAL_SERVER, ROLE_ADMIN, ROLE_MEMBER, ROLE_OWNER,
    instance_team, seed, set_instance_team,
};
pub use plan::{approve, reject, reveal};
pub use registry::{Entry, Registry};
pub use run::{Action, Cx, Outcome, Risk, preview, run};
pub use undo::{Undo, preview_undo, undo};

/// What most changes give back: the ID of what was made or changed.
#[derive(Debug, serde::Serialize)]
pub struct Ref {
    pub id: String,
}

#[doc(hidden)]
pub use inventory;
