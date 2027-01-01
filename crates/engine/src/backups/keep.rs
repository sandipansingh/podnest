use podnest_actions::areas::backups::{self as area, Kept};
use podnest_core::Result;
use podnest_db::{
    entities::backups,
    kinds::BackupState,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
};

use super::Backups;

impl Backups<'_> {
    /// Ends backups that nobody works on any more, and has those deleted that are no longer wanted.
    pub async fn tidy(&self) -> Result<()> {
        let cx = &self.engine.cx;
        // All in one transaction, so that nobody can start to restore one of them meanwhile.
        let tx = cx.db.begin_write().await?;
        self.explain_given_up(&tx).await?;
        self.forget_alerts(&tx).await?;
        let kept = Kept::load(&*tx).await?;
        for row in kept.old(cx.clock.now_ms()) {
            area::remove_later(cx, &tx, &row.id).await?;
        }
        let mut half = Vec::new();
        for row in kept.half() {
            tracing::warn!("the backup {} was interrupted too often, or canceled", row.id);
            let mut row = row.into_active_model();
            row.state = Set(BackupState::Failed);
            half.push(row.update(&*tx).await?);
        }
        tx.commit().await?;
        // If a store does not answer now, the file goes together with the row later.
        for row in half {
            let failed = Some("It was interrupted too often, or canceled.");
            if let Err(error) = self.tell(&row, failed).await {
                tracing::warn!("nobody was told that the backup {} failed: {error}", row.id);
            }
            if let Err(error) = self.remove_file(&row).await {
                tracing::warn!("what is left of the backup {} stays for now: {error}", row.id);
            }
        }
        Ok(())
    }

    async fn remove_file(&self, row: &backups::Model) -> Result<()> {
        let Some(name) = &row.location else { return Ok(()) };
        self.store(&row.store_id).await?.remove(name).await
    }

    /// Deletes a backup and its file.
    pub(super) async fn remove(&self, id: &str) -> Result<()> {
        let cx = &self.engine.cx;
        let Some(row) = backups::Entity::find_by_id(id).one(cx.db.read()).await? else {
            return Ok(());
        };
        self.remove_file(&row).await?;
        let tx = cx.db.begin_write().await?;
        backups::Entity::delete_by_id(id).exec(&*tx).await?;
        tx.commit().await
    }
}
