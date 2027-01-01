//! The fixed choices of `docs/data-model.md`, kept as snake_case text in the database and in the API.

use sea_orm::{DeriveActiveEnum, EnumIter};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Writes an enum whose value in the database is its name in snake_case.
macro_rules! kind {
    ($(#[$doc:meta])* $name:ident: $($choice:ident)*) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, EnumIter, DeriveActiveEnum, Serialize, Deserialize, ToSchema)]
        #[serde(rename_all = "snake_case")]
        #[sea_orm(rs_type = "String", db_type = "Text", rename_all = "snake_case")]
        pub enum $name {
            $($choice,)*
        }
    };
}

kind!(EnvironmentKind: Production Standard Preview);
kind!(SsoKind: Oidc Saml);
kind!(
    /// What an env var or a limit belongs to.
    ScopeType: Team Project Environment Service
);
kind!(ServerKind: Local Ssh);
kind!(ConnectionKind: Git Dns Registry Secrets Logs Cloud Ai);
kind!(ServiceKind: App Database Compose Template);
kind!(SourceKind: Github Git Image Upload Inline);
kind!(
    /// `Database` is the folder of a database that is a file, such as SQLite, in an app. The volume
    /// belongs to the database.
    VolumeKind: Volume Folder File Database
);
kind!(StoreKind: S3 Sftp Webdav AzureBlob GoogleDrive Local);
kind!(BackupState: Queued Running Done Failed);
kind!(
    /// `Upload` is a file from elsewhere that somebody sent. Its data may never have been in the service.
    BackupReason: Schedule Manual BeforeDeploy BeforeUpdate BeforeRestore Upload
);
kind!(
    /// "Live" is not a state. It is the deploy that `services.live_deploy_id` points to.
    DeployState: Queued Building Starting Checking Ready Failed Canceled
);
kind!(DeployTrigger: Push Manual Rollback Api Schedule);
kind!(
    /// Why a scheduled job ran. `Missed` is a run that is made up for later.
    CronReason: Schedule Missed Manual
);
kind!(
    /// `Stopping` from the moment somebody asks until its command is gone.
    CronState: Waiting Running Stopping Done Failed Skipped Stopped
);
kind!(
    /// A command in a fresh copy of an app. `Stopping` until its container is gone.
    CommandState: Waiting Running Stopping Done Failed Stopped
);
kind!(AlertState: Open Closed);
kind!(
    /// `Ending` until its container is gone for certain.
    SandboxState: Waiting Running Ending Ended
);
kind!(SandboxRunKind: Command Write Read);
kind!(SandboxRunState: Waiting Running Done Failed);
kind!(JobKind: Deploy Switch Backup Restore Verify Cron Update Check Purge Sandbox Command Wake Upgrade);
kind!(JobState: Waiting Running Done Failed Canceled);
kind!(PlanState: Waiting Approved Rejected Expired Failed);
