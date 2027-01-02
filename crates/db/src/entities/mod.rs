//! One file per table of `docs/data-model.md`.
//!
//! `Json` holds JSON kept as text, and `Sealed` an encrypted value or a hash that must not print.
//! None of these types can be serialized, so a row cannot end up in an API answer by accident.

pub mod alerts;
pub mod api_keys;
pub mod audit_events;
pub mod audit_start;
pub mod backup_plans;
pub mod backup_stores;
pub mod backups;
pub mod build_logs;
pub mod certificates;
pub mod command_runs;
pub mod connections;
pub mod cron_runs;
pub mod crons;
pub mod databases;
pub mod deploy_hooks;
pub mod deploys;
pub mod domains;
pub mod env_vars;
pub mod environments;
pub mod invites;
pub mod jobs;
pub mod limits;
pub mod linked_accounts;
pub mod members;
pub mod notification_targets;
pub mod passkeys;
pub mod plans;
pub mod previews;
pub mod projects;
pub mod request_logs;
pub mod roles;
pub mod sandbox_runs;
pub mod sandboxes;
pub mod scim_group_members;
pub mod scim_groups;
pub mod scim_tokens;
pub mod scim_users;
pub mod servers;
pub mod service_servers;
pub mod service_tags;
pub mod services;
pub mod sessions;
pub mod settings;
pub mod sources;
pub mod sso_connections;
pub mod tags;
pub mod teams;
pub mod templates;
pub mod undo_steps;
pub mod uptime_checks;
pub mod usage_samples;
pub mod users;
pub mod visitor_counts;
pub mod visitor_salts;
pub mod visitors_seen;
pub mod volumes;

/// Calls a macro with every table of the main database, and then of the usage store.
/// The tests use it to compare each entity with the real table.
#[macro_export]
macro_rules! each_table {
    ($call:ident) => {
        $call!(main: alerts, api_keys, audit_events, audit_start, backup_plans, backup_stores, backups, build_logs, certificates, command_runs, connections, cron_runs, crons, databases, deploy_hooks, deploys, domains, env_vars, environments, invites, jobs, limits, linked_accounts, members, notification_targets, passkeys, plans, previews, projects, roles, sandbox_runs, sandboxes, scim_group_members, scim_groups, scim_tokens, scim_users, servers, service_servers, service_tags, services, sessions, settings, sources, sso_connections, tags, teams, templates, undo_steps, users, volumes);
        $call!(usage: request_logs, uptime_checks, usage_samples, visitor_counts, visitor_salts, visitors_seen);
    };
}
