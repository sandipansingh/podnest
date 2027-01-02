//! Empties the bin every hour, and removes from Docker what is gone for good.
//!
//! `bin.purge` deletes the rows and saves a job for each server in the same step. From then on only
//! the job knows the IDs, so it stays until it worked: [`try_again`] starts a failed one again.
//! Doing it twice is fine, because what is missing counts as removed.
//!
//! Something whose row is there is never touched, whatever the job says. That is looked up right
//! before each step, because the database may have been replaced by an older copy meanwhile.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use podnest_actions::{
    Action,
    areas::{
        audit::{PurgeItem, Removed, delete_old, empty_bin, is_newest, shorten},
        servers::{OFFLINE, WAITING},
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, environments, jobs, servers, services, volumes},
    kinds::JobState,
    queue::JobKind,
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, sea_query::Expr},
};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use crate::{
    Engine,
    deploy::SERVICE,
    host::{ContainerState, ENVIRONMENT, Host},
    routes::Caddy,
    work::{Every, Handler},
};

inventory::submit! {
    Handler {
        kind: JobKind::Purge,
        name: PurgeItem::NAME,
        run: |engine, job, stop| Box::pin(async move {
            let removed = serde_json::from_value(job.payload["removed"].clone());
            let removed = removed.context("a job that does not say what to remove")?;
            purge(&engine, &job.server_id, &removed, &stop).await
        }),
    }
}

inventory::submit! {
    Every {
        name: "bin",
        seconds: 60 * 60,
        run: |engine| Box::pin(async move {
            for (id, error) in empty_bin(&engine.cx).await?.failed {
                tracing::warn!("{id} stays in the bin for now: {error}");
            }
            Ok(())
        }),
    }
}

inventory::submit! {
    Every {
        name: "history",
        seconds: 60 * 60,
        run: |engine| Box::pin(async move {
            shorten(&engine.cx).await?;
            while delete_old(&engine.cx).await? {
                // Others want to save something too.
                sleep(Duration::from_millis(50)).await;
            }
            Ok(())
        }),
    }
}

inventory::submit! {
    Every {
        name: "purge",
        seconds: 60 * 60,
        run: |engine| Box::pin(async move { try_again(&engine).await }),
    }
}

inventory::submit! {
    Every {
        name: "old networks",
        seconds: 60 * 60,
        run: |engine| Box::pin(async move { old_networks(&engine).await }),
    }
}

/// Removes the networks whose environment is gone although no job knows them any more, such as after
/// an older copy of the database came back. Each keeps an address range, and there are only so many.
///
/// Only networks that our own Caddy is in: others may belong to another install in the same Docker,
/// or to an app that is just starting. One with any other container in it stays.
pub async fn old_networks(engine: &Engine) -> Result<()> {
    if !is_newest(&engine.cx).await? {
        return Ok(());
    }
    for server_id in there(engine).await? {
        if let Err(error) = old_networks_on(engine, &server_id).await {
            tracing::warn!("{server_id} was not searched for old networks: {error}");
        }
    }
    Ok(())
}

async fn old_networks_on(engine: &Engine, server_id: &str) -> Result<()> {
    let db = engine.cx.db.read();
    // It removes them itself, and two at once would only be in each other's way.
    let job = jobs::Entity::find()
        .filter(jobs::Column::Kind.eq(JobKind::Purge))
        .filter(jobs::Column::ServerId.eq(server_id))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    if job.one(db).await?.is_some() {
        return Ok(());
    }
    let (host, caddy) = (engine.host(server_id).await?, engine.caddy(server_id).await?);
    for id in caddy.environments().await? {
        // What is in the bin has its row, because it can come back.
        if environments::Entity::find_by_id(&id).one(db).await?.is_some() {
            continue;
        }
        match host.remove_network(&id, caddy.container()).await {
            Ok(()) => tracing::info!("removed the network of {id}, which is gone"),
            // The system check names the containers. They may be needed again.
            Err(error @ Error::Conflict { .. }) => tracing::debug!("{error}"),
            Err(error) => tracing::warn!("the network of {id} stays for now: {error}"),
        }
    }
    Ok(())
}

/// Removes the containers, images, volumes and networks on one server. What cannot go does not keep
/// the rest, and the error is the first reason.
pub async fn purge(
    engine: &Engine,
    server_id: &str,
    removed: &Removed,
    stop: &CancellationToken,
) -> Result<()> {
    let host = engine.host(server_id).await?;
    let caddy = engine.caddy(server_id).await?;
    let work = Purge { engine, host, caddy, stop, problem: None };
    work.all(removed).await
}

struct Purge<'a> {
    engine: &'a Engine,
    host: Arc<dyn Host>,
    caddy: Caddy,
    stop: &'a CancellationToken,
    problem: Option<Error>,
}

/// Whether the row with this ID is gone.
macro_rules! gone {
    ($self:ident, $table:ident, $id:expr) => {{
        let row = $table::Entity::find_by_id($id).one($self.engine.cx.db.read()).await?;
        if row.is_some() {
            tracing::warn!("{} is in the database, so nothing of it is removed", $id);
        }
        row.is_none()
    }};
}

impl Purge<'_> {
    async fn all(mut self, removed: &Removed) -> Result<()> {
        for id in &removed.services {
            let result = self.service(id).await;
            self.note(id, result);
        }
        for id in &removed.environments {
            let result = self.containers(id).await;
            self.note(id, result);
        }
        // After the containers, because Docker keeps a volume or network that one of them uses.
        for id in &removed.volumes {
            let result = self.volume(id).await;
            self.note(id, result);
        }
        for id in &removed.environments {
            let result = self.network(id).await;
            self.note(id, result);
        }
        self.problem.map_or(Ok(()), Err)
    }

    fn note(&mut self, id: &str, result: Result<()>) {
        if let Err(error) = result {
            tracing::warn!("{id} is not removed from Docker yet: {error}");
            self.problem.get_or_insert(error);
        }
    }

    /// Fails if another worker has the job now.
    fn go_on(&self) -> Result<()> {
        if self.stop.is_cancelled() { Err(Error::conflict("It was stopped.")) } else { Ok(()) }
    }

    async fn service(&self, id: &str) -> Result<()> {
        for container in self.labelled(SERVICE, id).await? {
            self.go_on()?;
            if !gone!(self, services, id) {
                return Ok(());
            }
            self.host.remove(&container.id).await?;
        }
        // Only what was built for it. Others, such as `postgres:17`, belong to nobody.
        for image in self.host.images(&format!("podnest-app/{id}")).await? {
            self.go_on()?;
            if !gone!(self, services, id) {
                return Ok(());
            }
            let user = deploys::Entity::find().filter(deploys::Column::Image.eq(&image));
            if user.one(self.engine.cx.db.read()).await?.is_some() {
                tracing::info!("the image {image} stays, because another app uses it");
                continue;
            }
            self.host.remove_image(&image).await?;
        }
        Ok(())
    }

    /// What is left in an environment without a service, such as a helper that a crash left behind.
    async fn containers(&self, environment_id: &str) -> Result<()> {
        for container in self.labelled(ENVIRONMENT, environment_id).await? {
            self.go_on()?;
            if !gone!(self, environments, environment_id) {
                return Ok(());
            }
            // Labels never change, so an app that moved away keeps this one until its next deploy.
            if let Some(service) = container.labels.get(SERVICE)
                && !gone!(self, services, service)
            {
                continue;
            }
            self.host.remove(&container.id).await?;
        }
        Ok(())
    }

    /// Found by its ID, which is its name in Docker and never used twice. Its environment label is no
    /// help, because it keeps naming the old one after the app moved. The host only removes what
    /// Podnest made.
    async fn volume(&self, id: &str) -> Result<()> {
        self.go_on()?;
        if !gone!(self, volumes, id) {
            return Ok(());
        }
        // A crash can leave this one behind, and it would keep the volume in use.
        self.host.remove(&format!("check-{id}")).await?;
        self.go_on()?;
        if gone!(self, volumes, id) {
            self.host.remove_volume(id).await?;
        }
        Ok(())
    }

    async fn network(&self, environment_id: &str) -> Result<()> {
        self.go_on()?;
        if gone!(self, environments, environment_id) {
            self.host.remove_network(environment_id, self.caddy.container()).await?;
        }
        Ok(())
    }

    /// The containers Podnest made with this label.
    async fn labelled(&self, label: &str, value: &str) -> Result<Vec<ContainerState>> {
        let all = self.host.list().await?.into_iter();
        Ok(all.filter(|state| state.labels.get(label).is_some_and(|is| is == value)).collect())
    }
}

/// The servers that answer.
async fn there(engine: &Engine) -> Result<Vec<String>> {
    let servers = servers::Entity::find()
        .filter(servers::Column::Status.is_not_in([OFFLINE, WAITING]))
        .all(engine.cx.db.read())
        .await?;
    Ok(servers.into_iter().map(|server| server.id).collect())
}

/// For so long a failed job is tried every hour. After that, probably something is in the way that
/// only a person can remove, so it is tried once in this time.
const OFTEN_MS: i64 = 24 * 60 * 60 * 1000;

/// Lets the jobs that failed run once more, on the servers that answer.
pub async fn try_again(engine: &Engine) -> Result<()> {
    let a_day_ago = engine.cx.clock.now_ms() - OFTEN_MS;
    let failed = jobs::Entity::find()
        .filter(jobs::Column::Kind.eq(JobKind::Purge))
        .filter(jobs::Column::State.eq(JobState::Failed))
        .filter(jobs::Column::ServerId.is_in(there(engine).await?))
        .filter(
            Condition::any()
                .add(jobs::Column::RunAt.gt(a_day_ago))
                .add(jobs::Column::FinishedAt.lte(a_day_ago)),
        );
    // Looking first keeps this from taking the write lock for nothing.
    let failed = failed.all(engine.cx.db.read()).await?;
    if failed.is_empty() {
        return Ok(());
    }
    let tx = engine.cx.db.begin_write().await?;
    jobs::Entity::update_many()
        .col_expr(jobs::Column::State, Expr::value(JobState::Waiting))
        .col_expr(jobs::Column::Tries, Expr::value(0))
        .col_expr(jobs::Column::Error, Expr::value(None::<String>))
        .col_expr(jobs::Column::FinishedAt, Expr::value(None::<i64>))
        .filter(jobs::Column::Id.is_in(failed.into_iter().map(|job| job.id)))
        .filter(jobs::Column::State.eq(JobState::Failed))
        .exec(&*tx)
        .await?;
    tx.commit().await
}
