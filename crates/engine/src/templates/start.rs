//! Starts a saved version of a one-click service. An update that does not work goes back to the
//! version before, with the data from before.
//!
//! The order is always the same: write a mark into the service's settings, stop, copy the data, note
//! in the mark that the copies are whole, start the new version, look at it twice, make it live,
//! remove the copies and the mark. Whoever finds a mark after a crash knows what is left to do.

use std::{collections::BTreeMap, time::Duration};

use podnest_actions::areas::{
    compose::{Project, StackSettings, count_live},
    deploys::open_env,
    services::Found,
    templates::{START, TemplateSettings, UpdateMark, is_busy},
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, services, volumes},
    kinds::{DeployState, ServiceKind, VolumeKind},
    queue::{Job, JobKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use tokio::time::sleep;

use super::Copies;
use crate::{
    Engine, compose,
    deploy::{SERVICE, alert, source},
    host::Host,
    work::{Every, Handler},
};

/// Some programs start, answer once and then fall over, so an update is looked at again.
const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(15);

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: START,
        run: |engine, job, stop| Box::pin(async move {
            tokio::select! {
                result = run(&engine, &job) => return result,
                () = stop.cancelled() => {}
            }
            canceled(&engine, &job).await
        }),
    }
}

inventory::submit! {
    // After a second crash a job is given up, but the service must still come back.
    Every {
        name: "templates.unfinished",
        seconds: 60,
        run: |engine| Box::pin(async move { unfinished(&engine).await }),
    }
}

fn text<'j>(job: &'j Job, name: &str) -> Result<&'j str> {
    job.payload[name].as_str().ok_or_else(|| Error::not_found(START))
}

async fn run(engine: &Engine, job: &Job) -> Result<()> {
    let (service_id, deploy_id) = (text(job, "service_id")?, text(job, "deploy_id")?);
    let _lock = match compose::lock_soon(service_id).await {
        Ok(lock) => lock,
        Err(error) => {
            if let Some(start) = Start::find(engine, service_id, deploy_id).await?
                && start.settings.update.is_none()
            {
                start.fail(&error).await?;
            }
            return Err(error);
        }
    };
    let Some(start) = Start::find(engine, service_id, deploy_id).await? else { return Ok(()) };
    start.run(text(job, "version")?).await
}

/// A person canceled the deploy. What ran before runs again.
async fn canceled(engine: &Engine, job: &Job) -> Result<()> {
    let (service_id, deploy_id) = (text(job, "service_id")?, text(job, "deploy_id")?);
    let _lock = compose::lock(service_id).await;
    let Some(mut start) = Start::find(engine, service_id, deploy_id).await? else { return Ok(()) };
    if start.deploy.state != DeployState::Canceled {
        // Another worker has the job now, and goes on with it.
        return Ok(());
    }
    let Some(live) = start.found.service.live_deploy_id.clone() else {
        compose::stop(engine, service_id).await?;
        start.forget_images().await;
        return Ok(());
    };
    if start.settings.is_updating() {
        return start.go_back(&live).await;
    }
    // The new version never ran, or is taken back already.
    start.end(None).await?;
    start.old_again(&live).await
}

/// One start of one version. The caller holds `compose::lock`.
struct Start<'a> {
    engine: &'a Engine,
    found: Found,
    settings: TemplateSettings,
    deploy: deploys::Model,
}

impl<'a> Start<'a> {
    /// `None` if the service is gone or in the bin.
    async fn find(engine: &'a Engine, service_id: &str, deploy_id: &str) -> Result<Option<Self>> {
        match Found::find_active(engine.cx.db.read(), service_id).await {
            Err(Error::NotFound { .. }) => Ok(None),
            found => Self::new(engine, found?, deploy_id).await.map(Some),
        }
    }

    async fn new(engine: &'a Engine, found: Found, deploy_id: &str) -> Result<Self> {
        let deploy = deploys::Entity::find_by_id(deploy_id).one(engine.cx.db.read()).await?;
        let deploy = deploy.ok_or_else(|| Error::not_found("version"))?;
        let settings = TemplateSettings::of(&found.service)?;
        Ok(Self { engine, found, settings, deploy })
    }

    fn id(&self) -> &str {
        &self.found.service.id
    }

    async fn run(mut self, version: &str) -> Result<()> {
        let live = self.found.service.live_deploy_id.clone();
        if live.as_ref() == Some(&self.deploy.id) {
            // Interrupted right after it went live.
            return self.end(Some(version)).await;
        }
        let Some(live) = live else { return self.first(version).await };
        let mark = self.settings.update.as_ref();
        if mark.is_some_and(|mark| mark.over) {
            // It went back already, and only the copies are left.
            return self.end(None).await;
        }
        let again = mark.is_some();
        if again && matches!(self.deploy.state, DeployState::Failed | DeployState::Canceled) {
            return self.go_back(&live).await;
        }
        if let Err(error) = self.prepare(again, version).await {
            if self.settings.update.is_none() {
                // Nothing of the new version has run. Its reason is enough for the person, and
                // repair starts the old one within a minute if it was stopped already.
                self.fail(&error).await?;
                self.old_again(&live).await?;
                self.forget_images().await;
            } else if !self.is_copied() {
                self.fail(&error).await?;
                self.go_back(&live).await?;
            }
            return Err(error);
        }
        match self.start().await {
            Ok(()) => {
                compose::make_live(self.engine, self.id(), &self.deploy.id).await?;
                self.end(Some(version)).await
            }
            Err(error) => {
                self.fail(&error).await?;
                self.go_back(&live).await
            }
        }
    }

    /// The first start after an installation. There is nothing to go back to.
    async fn first(mut self, version: &str) -> Result<()> {
        if let Err(error) = compose::up(self.engine, self.id(), &self.deploy.id).await {
            self.fail(&error).await?;
            compose::stop(self.engine, self.id()).await?;
            self.forget_images().await;
            return Err(error);
        }
        compose::make_live(self.engine, self.id(), &self.deploy.id).await?;
        self.end(Some(version)).await
    }

    /// Downloads the new version and copies the data. After a crash, the data is put back instead,
    /// because the new version may have changed it already.
    async fn prepare(&mut self, again: bool, version: &str) -> Result<()> {
        let (engine, id) = (self.engine, self.id().to_owned());
        let host = engine.host(&self.found.service.server_id).await?;
        let (deploy_id, version) = (self.deploy.id.clone(), version.to_owned());
        if again && self.is_copied() {
            compose::stop(engine, &id).await?;
            self.put_back().await?;
            // The mark can be from an earlier update that could not go back.
            if let Some(mark) = &mut self.settings.update {
                (mark.deploy_id, mark.version) = (deploy_id, version);
            }
            return self.save(None).await;
        }
        let copies = self.copies(&*host);
        if let Some(mark) = &self.settings.update {
            // What an interrupted copy left behind takes the room that is needed now.
            copies.remove(&mark.volumes).await?;
        }
        let volumes: Vec<_> = self.volumes().await?.into_iter().map(|row| row.id).collect();
        copies.check_room(&volumes).await?;
        // While the old version still runs, so that it is offline for a shorter time.
        self.download(&*host).await?;
        // The images need room too.
        copies.check_room(&volumes).await?;
        let mark = UpdateMark { deploy_id, version, volumes, copied: false, over: false };
        let volumes = mark.volumes.clone();
        self.settings.update = Some(mark);
        self.save(None).await?;
        compose::stop(engine, &id).await?;
        self.copies(&*host).save(&volumes).await?;
        if let Some(mark) = &mut self.settings.update {
            mark.copied = true;
        }
        self.save(None).await
    }

    fn is_copied(&self) -> bool {
        self.settings.update.as_ref().is_some_and(|mark| mark.copied)
    }

    /// Under the name that `compose::up` gives them, so nothing is left if that never comes.
    async fn download(&self, host: &dyn Host) -> Result<()> {
        let (engine, found) = (self.engine, &self.found);
        let mut registries = StackSettings::read(&self.deploy.settings.0)?.registries;
        // One that was taken away since then is not used any more.
        registries.retain(|id| self.settings.registries.contains(id));
        for (name, image) in self.images()? {
            let login = source::login_among(engine, found, &registries, &image).await?;
            source::take_image(engine, found, host, &image, login.as_ref(), &name).await?;
        }
        Ok(())
    }

    /// The images of this version, by the name that only it uses.
    fn images(&self) -> Result<Vec<(String, String)>> {
        let settings = StackSettings::read(&self.deploy.settings.0)?;
        let content = settings.open(&self.engine.cx, self.id())?;
        let env = open_env(&self.engine.cx, &self.deploy)?;
        let get = |name: &str| {
            let value = env.get(name).filter(|_| settings.reads(name));
            value.map(|value| value.value.expose().to_owned())
        };
        let project = Project::read(content.compose.expose(), &get)?;
        let images = project.services.into_iter().filter_map(|(name, service)| {
            Some((compose::own_image(self.id(), &self.deploy.id, &name), service.image?))
        });
        Ok(images.collect())
    }

    /// Removes the images of a version that did not work. It never comes back.
    async fn forget_images(&self) {
        if self.found.service.live_deploy_id.as_ref() == Some(&self.deploy.id) {
            // An update that worked, and was interrupted while it cleaned up.
            return;
        }
        let result = async {
            let host = self.engine.host(&self.found.service.server_id).await?;
            for (name, _) in self.images()? {
                host.remove_image(&name).await?;
            }
            Ok::<_, Error>(())
        };
        if let Err(error) = result.await {
            tracing::warn!("images of {} stay for now: {error}", self.deploy.id);
        }
    }

    async fn start(&self) -> Result<()> {
        let (engine, id) = (self.engine, self.id());
        compose::up(engine, id, &self.deploy.id).await?;
        let before = self.restarts().await?;
        sleep(LOOK_AGAIN_AFTER).await;
        let again = self.restarts().await?.into_iter();
        let mut fell = again.filter(|(name, count)| before.get(name).is_none_or(|b| count > b));
        if let Some((name, _)) = fell.next() {
            return Err(Error::conflict(format!("{name} started, but crashed soon after.")));
        }
        // Changes nothing if all of it still runs, but asks for each page again.
        compose::up(engine, id, &self.deploy.id).await
    }

    /// How often Docker had to start each container again.
    async fn restarts(&self) -> Result<BTreeMap<String, u32>> {
        let host = self.engine.host(&self.found.service.server_id).await?;
        let own = host.list().await?.into_iter().filter_map(|state| {
            let own = state.labels.get(SERVICE).is_some_and(|id| id == self.id());
            let name = state.labels.get(compose::COMPOSE)?.clone();
            own.then_some((name, state.restarts))
        });
        Ok(own.collect())
    }

    /// Brings back the version before the update, with its data.
    async fn go_back(mut self, live: &str) -> Result<()> {
        compose::stop(self.engine, self.id()).await?;
        self.put_back().await?;
        let result = if self.found.service.deleted_at.is_none() && self.found.place.is_active() {
            self.old_again(live).await
        } else {
            Ok(())
        };
        // The data is back in place, also if the old version has a problem of its own. Repair goes
        // on with that one.
        self.end(None).await?;
        result
    }

    /// Starts the version from before, unless a person had stopped it.
    async fn old_again(&self, live: &str) -> Result<()> {
        let tx = self.engine.cx.db.begin_write().await?;
        // The new version does not count in the limits of the team any more.
        count_live(&tx, self.id()).await?;
        let found = Found::find(&*tx, self.id()).await?;
        tx.commit().await?;
        if TemplateSettings::of(&found.service)?.stopped {
            return Ok(());
        }
        compose::up(self.engine, self.id(), live).await
    }

    async fn put_back(&self) -> Result<()> {
        let Some(mark) = &self.settings.update else { return Ok(()) };
        let host = self.engine.host(&self.found.service.server_id).await?;
        if !mark.copied {
            // The new version never ran. The old one needs the room on the disk, but does not have
            // to wait for it: `end` removes the copies again.
            if let Err(error) = self.copies(&*host).remove(&mark.volumes).await {
                tracing::warn!("a copy of {} stays for now: {error}", self.id());
            }
            return Ok(());
        }
        for volume in self.volumes().await? {
            if !mark.volumes.contains(&volume.id) {
                host.remove_volume(&volume.id).await?;
                let tx = self.engine.cx.db.begin_write().await?;
                volumes::Entity::delete_by_id(volume.id).exec(&*tx).await?;
                tx.commit().await?;
            }
        }
        self.copies(&*host).put_back(&mark.volumes).await
    }

    /// Removes the copies. The mark first says that nobody may use them any more, and goes last, so
    /// that no copy can be left behind after a crash.
    async fn end(&mut self, version: Option<&str>) -> Result<()> {
        if let Some(mark) = &mut self.settings.update {
            mark.over = true;
        }
        self.save(version).await?;
        if let Some(mark) = &self.settings.update {
            let host = self.engine.host(&self.found.service.server_id).await?;
            self.copies(&*host).remove(&mark.volumes).await?;
            self.settings.update = None;
            self.save(None).await?;
        }
        if version.is_none() {
            self.forget_images().await;
        }
        Ok(())
    }

    async fn save(&self, version: Option<&str>) -> Result<()> {
        let tx = self.engine.cx.db.begin_write().await?;
        // Read again, because a person may have changed something else in the meantime.
        let mut settings = TemplateSettings::of(&Found::find(&*tx, self.id()).await?.service)?;
        settings.update.clone_from(&self.settings.update);
        let mut row = services::ActiveModel { id: Set(self.id().to_owned()), ..Default::default() };
        row.settings = Set(Json(settings.to_json()));
        if let Some(version) = version {
            row.version = Set(Some(version.to_owned()));
        }
        row.update(&*tx).await?;
        tx.commit().await
    }

    async fn fail(&self, error: &Error) -> Result<()> {
        let tx = self.engine.cx.db.begin_write().await?;
        let now = deploys::Entity::find_by_id(&self.deploy.id).one(&*tx).await?;
        let Some(now) = now.filter(|now| now.state != DeployState::Canceled) else {
            // A person stopped it, and that is what they should read.
            return Ok(());
        };
        alert::failed(self.engine, &tx, &now).await?;
        let mut row = self.deploy.clone().into_active_model();
        row.state = Set(DeployState::Failed);
        row.reason = Set(Some(error.public_message()));
        row.update(&*tx).await?;
        tx.commit().await
    }

    async fn volumes(&self) -> Result<Vec<volumes::Model>> {
        Ok(volumes::Entity::find()
            .filter(volumes::Column::ServiceId.eq(self.id()))
            .filter(volumes::Column::Kind.eq(VolumeKind::Volume))
            .all(self.engine.cx.db.read())
            .await?)
    }

    fn copies<'h>(&'h self, host: &'h dyn Host) -> Copies<'h> {
        let service = &self.found.service;
        Copies { host, environment_id: &service.environment_id, service_id: &service.id }
    }
}

/// Takes back updates that nobody works on any more, also in the bin: the copies must be gone
/// before the bin is emptied, because it only knows the volumes themselves.
async fn unfinished(engine: &Engine) -> Result<()> {
    let all = services::Entity::find()
        .filter(services::Column::Kind.eq(ServiceKind::Template))
        .all(engine.cx.db.read())
        .await?;
    for service in all {
        let Some(mark) = TemplateSettings::of(&service)?.update else { continue };
        if let Err(error) = take_back(engine, &service.id, &mark).await {
            tracing::error!("the update of {} could not be taken back: {error}", service.id);
        }
    }
    Ok(())
}

async fn take_back(engine: &Engine, service_id: &str, mark: &UpdateMark) -> Result<()> {
    if is_busy(engine.cx.db.read(), service_id).await? {
        return Ok(());
    }
    // Such as while its files are copied. It is looked at again in a minute, and the others go on.
    let Some(_lock) = compose::try_lock(service_id) else { return Ok(()) };
    let found = Found::find(engine.cx.db.read(), service_id).await?;
    let mut start = Start::new(engine, found, &mark.deploy_id).await?;
    // The job may have ended while this waited for the lock.
    if start.settings.update.as_ref().is_none_or(|now| now.deploy_id != mark.deploy_id) {
        return Ok(());
    }
    match start.found.service.live_deploy_id.clone() {
        Some(live) if live != mark.deploy_id && !mark.over => {
            if !matches!(start.deploy.state, DeployState::Failed | DeployState::Canceled) {
                start.fail(&Error::conflict("Podnest was interrupted during the update.")).await?;
            }
            start.go_back(&live).await
        }
        // The version was saved together with this.
        _ if mark.over => start.end(None).await,
        _ => start.end(Some(&mark.version)).await,
    }
}
