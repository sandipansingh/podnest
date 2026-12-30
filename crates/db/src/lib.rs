//! Table structure, database access and the job queue, on SQLite and PostgreSQL.

mod connect;
pub mod entities;
pub mod kinds;
mod migrations;
pub mod queue;
pub mod testing;
pub mod values;

pub use connect::{Db, WriteTx};
// Areas use the same version of SeaORM as this crate by taking it from here.
pub use sea_orm;
