//! Finds databases whose data is not in their volume, and tells their team. An older Podnest has
//! started them. Nothing here starts, stops or changes a database.

use std::{collections::BTreeSet, time::Duration};

use podnest_actions::areas::databases::note_misplaced;
use podnest_core::{Clock, Result};
use podnest_db::{
    entities::{databases, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::{databases::DatabaseEngine, open, providers};
use tokio::time::timeout;

use super::{Databases, SERVICE, moving, place};
use crate::{Engine, work::Every};

/// A server that does not answer must not keep the others waiting.
const LONGEST: Duration = Duration::from_secs(60);

inventory::submit! {
    Every {
        name: "databases.misplaced",
        // The first time is right after an update. Later ones are for servers that did not answer.
        seconds: 10 * 60,
        run: |engine| Box::pin(async move { look(&engine).await }),
    }
}

async fn look(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    // Only servers that have one are asked.
    let ids = databases::Entity::find().filter(databases::Column::Engine.is_in(kinds())).all(db);
    let ids: Vec<_> = ids.await?.into_iter().map(|row| row.service_id).collect();
    let servers = services::Entity::find().filter(services::Column::Id.is_in(ids)).all(db).await?;
    let servers: BTreeSet<_> = servers.into_iter().map(|service| service.server_id).collect();
    for id in servers {
        let looked = async {
            let host = engine.host(&id).await?;
            let databases = Databases::new(engine.cx.db.clone(), engine.cx.secrets.clone(), host);
            databases.tell_misplaced(&*engine.cx.clock, &id).await
        };
        match timeout(LONGEST, looked).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!("the databases on {id} were not looked at: {error}"),
            Err(_) => tracing::warn!("the databases on {id} were not looked at: no answer"),
        }
    }
    Ok(())
}

/// The kinds of which an image can keep its data somewhere else.
fn kinds() -> Vec<&'static str> {
    let moves = |id: &&str| {
        open::<dyn DatabaseEngine>(id, Default::default())
            .is_ok_and(|engine| engine.says_data().is_some())
    };
    providers::<dyn DatabaseEngine>().map(|kind| kind.id).filter(moves).collect()
}

impl Databases {
    /// Looks where the containers of a server keep their data, and tells the team of each that would
    /// lose it.
    pub async fn tell_misplaced(&self, clock: &dyn Clock, server_id: &str) -> Result<()> {
        let db = self.db.read();
        let rows = databases::Entity::find().filter(databases::Column::Engine.is_in(kinds()));
        for row in rows.all(db).await? {
            let service = services::Entity::find_by_id(&row.service_id).one(db).await?;
            let service = service.filter(|service| service.server_id == server_id);
            let Some(service) = service else { continue };
            // Its container may be a copy for now.
            if moving().contains(&service.id) {
                continue;
            }
            // One that fails must not keep the others from being looked at.
            if let Err(error) = self.look_at(clock, &service, &row.engine).await {
                tracing::warn!("the data of {} was not looked at: {error}", service.id);
            }
        }
        Ok(())
    }

    async fn look_at(
        &self,
        clock: &dyn Clock,
        service: &services::Model,
        engine: &str,
    ) -> Result<()> {
        let engine = open::<dyn DatabaseEngine>(engine, Default::default())?;
        let state = self.host.state(&service.slug).await?;
        let own = state.filter(|state| state.labels.get(SERVICE) == Some(&service.id));
        let found = match own.filter(|_| service.deleted_at.is_none()) {
            Some(state) => place::is_outside(&*self.host, &*engine, &state.id).await?,
            None => None,
        };
        note_misplaced(&self.db, clock, &service.id, found.as_ref()).await
    }
}
