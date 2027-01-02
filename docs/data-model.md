# Data model

Every table for stages 1 to 5, so all areas can start on the same base. The Foundation thread
creates them all in its first migration. After that, only an Integrator changes the structure.

## Rules for every table

- Works the same on SQLite and PostgreSQL: text, 64-bit integer, boolean, and JSON kept as text.
- `id` is text with a short prefix and a ULID, such as `prj_01jgz…`. IDs sort by creation time.
- Times are UTC, as whole milliseconds in an integer column ending in `_at`.
- Columns ending in `_sealed` hold encrypted values. They never appear in logs, audit records or API
  answers.
- `deleted_at` marks an item in the 7-day bin. Tables that have it are marked **bin**.
- Foreign keys are on in both databases.
- There is no column for the creation time, because the ID holds it: `podnest_core::created_at_ms`.
- Read through `Db::read()`, which refuses changes. Change things through `Db::begin_write()`. Only
  one change runs at a time, so what it reads cannot change before it commits. Keep it short, and
  never wait for Docker or the network while holding one.
- Request logs and usage numbers do **not** live here. See the last section.

## How things nest

```mermaid
erDiagram
    teams ||--o{ projects : owns
    teams ||--o{ members : has
    users ||--o{ members : joins
    roles ||--o{ members : grants
    projects ||--o{ environments : has
    environments ||--o{ services : has
    servers ||--o{ services : runs
    services ||--o{ deploys : has
    services ||--o{ domains : answers
    services ||--o{ volumes : keeps
    services ||--o{ backup_plans : protects
    backup_plans ||--o{ backups : makes
    deploys ||--o{ build_logs : writes
```

A service is an app, a database, a Compose stack or a one-click service. `services.kind` says which.
A service's `live_deploy_id` points to the deploy that visitors see.

## People and access

| Table | Main columns |
|---|---|
| `users` | email (unique), name, password_hash, totp_sealed, disabled_at |
| `sessions` | user_id, token_hash, ip, user_agent, last_seen_at, expires_at |
| `passkeys` | user_id, credential_id, public_key, name, last_used_at |
| `linked_accounts` | user_id, provider, subject. Unique per provider and subject |
| `teams` | name, slug (unique), require_sso, logo, colors |
| `roles` | team_id (empty for built-in), name, permissions (JSON list), built_in |
| `members` | team_id, user_id, role_id, project_id (empty means the whole team), environment_id (empty means all) |
| `invites` | team_id, email, role_id, project_id (empty means the whole team), environment_id (empty means all), token_hash, expires_at, used_at |
| `sso_connections` | team_id, kind (`oidc`, `saml`), name, settings_sealed, domains, enabled |
| `scim_tokens` | team_id, token_hash, last_used_at |
| `scim_users` | team_id, user_id (unique per team), user_name (unique per team, always in lower case), email, external_id, display_name, given_name, family_name, created_account. A person that a company sends by SCIM. They are active while they are in the team |
| `scim_groups` | team_id, name (unique per team), external_id, role_id (the role its people get, empty until an Owner picks one) |
| `scim_group_members` | group_id, scim_user_id. Unique per pair |
| `api_keys` | team_id, user_id (empty for a key of the team), name, token_hash, permissions, project_id, expires_at, last_used_at, for_ai (its risky changes wait for a person) |
| `limits` | scope_type, scope_id, cpu_milli, memory_mb, disk_mb, services_max |

## Projects and services

| Table | Main columns |
|---|---|
| `projects` **bin** | team_id, name, slug (unique per team), icon |
| `environments` **bin** | project_id, name, kind (`production`, `standard`, `preview`), locked, network_subnet (unique) |
| `services` **bin** | environment_id, server_id, kind (`app`, `database`, `compose`, `template`), name, slug (unique on the install), settings (JSON), live_deploy_id, auto_deploy_paused_at, version (of the installed one-click service) |
| `service_servers` | service_id, server_id, replicas. For apps on several servers |
| `sources` | service_id, kind (`github`, `git`, `image`, `upload`, `inline`), connection_id, repo, branch, tag_pattern, root_dir, watch_paths |
| `domains` | service_id, host (unique among active ones), path, service (of a Compose project), port, redirect_to, certificate_id, headers, access_rules, status |
| `certificates` | team_id, name, chain, key_sealed, expires_at |
| `env_vars` | scope_type (`team`, `project`, `environment`, `service`), scope_id, name, value_sealed, secret, build_time, connection_id and store_path (then the value is in a secret store, and each deploy reads it there), database_id and database_part (then it is a part of the address of a database, the service of the database and `url`, `host`, `port`, `username`, `password` or `name`). Unique per scope and name |
| `volumes` **bin** | service_id, name, mount_path, kind (`volume`; `folder`: a folder of the server, whose path is the marker_id, with `:ro` if the app may only read it; `file`: a small file whose text is sealed in `settings`; `database`: an app has the folder of a SQLite database, whose service is the marker_id), marker_id |
| `tags`, `service_tags` | team_id, name, color; service_id, tag_id |
| `crons` | service_id or server_id, name, schedule, time_zone, command, run_if_missed, enabled, part (the service inside a Compose project), overlap, limit_minutes, next_at, run_as (the user inside the container), no_shell (the command starts as a program, in a fresh copy of the container), own_copy (it runs in such a copy with a shell) |
| `command_runs` | service_id, job_id, command, limit_minutes, state (`waiting`, `running`, `stopping`, `done`, `failed`, `stopped`), version (the number of the deploy it was made from), created_at, started_at, finished_at, exit_code, message, output (the last 32 KB, without the values of env vars) |
| `cron_runs` | cron_id, job_id, reason (`schedule`, `missed`, `manual`), state (`waiting`, `running`, `stopping`, `done`, `failed`, `skipped`, `stopped`), due_at, started_at, finished_at, exit_code, message, output (the last 32 KB, without the values of env vars), memory_mb and cpu_milli (what its own container may use, empty if it has none) |
| `sandboxes` | team_id, server_id, image, internet, memory_mb, minutes, state (`waiting`, `running`, `ending`, `ended`), isolation (`gvisor`, `container`), network_subnet, created_at, started_at, ends_at, ended_at, message. Deleted a day after the end |
| `sandbox_runs` | sandbox_id, kind (`command`, `write`, `read`), what (the command or path), input (the file to write, until it is done), seconds, state (`waiting`, `running`, `done`, `failed`), started_at, finished_at, exit_code, message, output (the last 32 KB, or the file), is_base64 |

## Deploys

| Table | Main columns |
|---|---|
| `deploys` | service_id, number, state, reason (why it failed, or why visitors' errors ended or did not end it), failed_step (the state it was in when it failed), commit_sha, commit_message, branch, image, url_id (unique), env_sealed, settings (JSON, as they were then), expected_env (JSON: the names in the example file of its code, never values), trigger (`push`, `manual`, `rollback`, `api`, `schedule`), actor_id, tries, schema_before, schema_after, database_backup_id, started_at, ready_at, live_at |
| `build_logs` | deploy_id, sequence, at, stream, line. Unique per deploy and sequence |
| `previews` | service_id, environment_id, pull_request, branch, closed_at |
| `deploy_hooks` | service_id, name, token_hash, last_used_at |

`deploys.state` is one of `queued`, `building`, `starting`, `checking`, `ready`, `failed`,
`canceled`. "Live" is not a state.

## Data and backups

| Table | Main columns |
|---|---|
| `databases` | service_id (unique), engine, version, username, password_sealed, next_password_sealed (while a change runs), database_name, public_port, tls |
| `backup_stores` | team_id, kind (`s3`, `sftp`, `webdav`, `local`), name, settings_sealed |
| `backup_plans` | service_id or `platform`, part (a database inside a Compose project), store_id, schedule, time_zone, keep_count, keep_days, enabled. The days, weeks and months to keep are in `settings`, as `backups.keep:<plan id>`, and when its times were last changed, as `backups.plan_changed:<plan id>` |
| `backups` | plan_id, service_id, part, store_id, state (`queued`, `running`, `done`, `failed`), size_bytes, plain_bytes (how large files were before they were made smaller), checksum, location, reason (`schedule`, `manual`, `before_deploy`, `before_update`, `before_restore`, `upload`), verified_at, verify_result, expires_at, left_out (what else the database server held, as a JSON list) |

## Servers and connections

| Table | Main columns |
|---|---|
| `servers` | team_id (empty means every team can use it), name, kind (`local`, `ssh`), host, port, username, key_sealed, roles (`run`, `build`), builds_at_once, build_memory_mb, build_minutes (both empty for the usual limits), status, last_seen_at, via_id (the server it is reached through) |
| `connections` | team_id, kind (`git`, `dns`, `registry`, `secrets`, `logs`, `cloud`, `ai`), provider, name, settings_sealed, status |
| `notification_targets` | team_id, provider, name, settings_sealed, events |
| `alerts` | team_id, service_id or server_id, rule, state, opened_at, closed_at |
| `templates` | slug (unique), name, version, source, license, definition, checked_at, check_result |

## Shared base

| Table | Main columns |
|---|---|
| `jobs` | kind, payload, server_id, group_key, state, tries, worker, run_at, claimed_at, heartbeat_at, finished_at, error |
| `audit_events` | sequence (unique), team_id, actor_type, actor_id, action, target_type, target_id, before, after, ip, at, previous_fingerprint, fingerprint. Edits are refused by the database, and so are deletes after `audit_start` |
| `audit_start` | sequence, fingerprint. At most one row: up to where old records were deleted, if an Owner chose a limit |
| `undo_steps` | audit_event_id (unique), action, args_sealed, expects_sealed, undone_by_event_id, impossible_reason |
| `plans` | team_id, project_id, project_name, environment_id, environment_name, target_type, target_id, target_name, scope_name, hidden_value, undo_of, actor_type, actor_id, action, args_sealed, preview, state (`waiting`, `approved`, `rejected`, `expired`, `failed`), decided_by, decided_at, expires_at |
| `settings` | key (unique), value, value_sealed. A key such as `ports:<service>` (the ports that an app opens on the server) or `file:<volume>` goes away with that service or volume. `asked_with:<deploy>:<service>` and `storage_of:<deploy>:<service>` say, sealed and without the value of a secret, what a version was made with. `status_page:<address>` holds a public status page with its apps and notes |

## Kept apart: usage and request logs

These are written all the time, so they live in a second SQLite file, or in separate PostgreSQL
tables, and are saved in batches. Losing the last few seconds in a crash is accepted here, and
nowhere else.

| Table | Main columns |
|---|---|
| `usage_samples` | service_id or server_id, at, cpu_milli, memory_bytes, disk_bytes, net_in, net_out, and for a server what it has: cpu_total_milli, memory_total_bytes, disk_total_bytes, swap_bytes, swap_total_bytes |
| `request_logs` | service_id, deploy_id, at, method, path, status, duration_ms, bytes, country |
| `uptime_checks` | service_id, at, ok, duration_ms |
| `visitor_counts` | service_id, day, kind, name, count |
| `visitors_seen` | service_id, day, visitor (a hash). Deleted a day later |
| `visitor_salts` | day, salt. Deleted together with `visitors_seen` |

`request_logs` does not store the visitor's address, not even a part of it. Caddy cuts the address
before it writes it down, and `visitors_seen` holds only a hash that means nothing once the salt of
the day is gone.
