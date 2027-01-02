//! A team's own templates: a Compose file with what it asks for, saved to be installed again.
//!
//! One is installed and updated by the same actions as a template from Podnest's list. It is not
//! in the table `templates`, because `engine` empties that when the list changes.

mod secrets;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{deploys, env_vars, services, settings, teams},
    kinds::{ScopeType, ServiceKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
        QuerySelect,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::{
    Definition, File, Make, Origin, Values, Variable, WebPort,
    install::OPENS_PORTS,
    stack::{Filled, Own, fill},
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        compose::{PROFILES, Project, Web, fill as fill_text},
        deploys::{Hidden, open_env, scopes},
        env_vars::{CreateEnvVar, open},
        services::Found,
    },
    register_action,
};

pub use secrets::is_secret_name;

/// Everyone in the team can install a template and update what was made from it, so it takes someone
/// who may change all services of the team.
const PERMISSION: &str = "services.update";
/// What the start of an ID says, so that it is never taken for one from Podnest's list.
const PREFIX: &str = "otpl";
/// `Origin::collection` of these.
pub(super) const TEAM: &str = "team";

/// Each has a row in `settings` with this, the ID of its team and its own, for the list, and one
/// with `CONTENT` and its own ID for the rest. Neither is sealed: no template holds a secret, and
/// everyone who may see the team's services can read it.
const KEY: &str = "team_template:";
const CONTENT: &str = "team_template_content:";

const MOST_IN_TEAM: usize = 100;
const MOST_VARIABLES: usize = 100;
const MOST_BYTES: usize = 512 * 1024;
const LONGEST_DESCRIPTION: usize = 300;

/// What a person writes. It has no `Debug`, because it may hold a password until it is checked.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TeamTemplateContent {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The Compose file. It starts ready-made images, and uses `${NAME}` for what differs
    pub compose: String,
    /// Files next to the Compose file, by path. `${NAME}` in them is filled in
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// What each `${NAME}` gets with an install
    #[serde(default)]
    pub variables: Vec<TeamTemplateVariable>,
    /// The pages visitors can open. Empty means the only one there is
    #[serde(default)]
    pub web: Vec<Web>,
    /// Opens the ports in the file on the server. Websites do not need it
    #[serde(default)]
    pub open_ports: bool,
    /// For each container without a limit of its own
    #[serde(default)]
    pub memory_mb: Option<u64>,
    /// How long a new version may take until it works
    #[serde(default)]
    pub timeout_seconds: Option<u32>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TeamTemplateVariable {
    pub name: String,
    pub from: ValueFrom,
    /// For `person` what the field holds at first, and for `fixed` the value. It may use other
    /// variables, as in `https://${HOST}`. Never a secret
    #[serde(default)]
    pub value: Option<String>,
    /// For `person`: an install needs it
    #[serde(default)]
    pub required: bool,
    /// For `address`: the service with that page. Empty means the first page
    #[serde(default)]
    pub service: Option<String>,
}

/// Where the value of a variable comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ValueFrom {
    /// Whoever installs it fills it in
    Person,
    /// Podnest makes a new password for each install
    Password,
    /// The web address that the install gets, without `https://`
    Address,
    /// The same for each install
    Fixed,
}

/// What the list shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub name: String,
    pub description: String,
    /// Goes up with every change, also when a change is taken back.
    pub version: u64,
    pub changed_at: i64,
}

/// One in the database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamTemplate {
    pub id: String,
    pub team_id: String,
    pub summary: Summary,
}

pub struct OpenTeamTemplate {
    pub about: TeamTemplate,
    pub content: TeamTemplateContent,
}

impl OpenTeamTemplate {
    pub fn definition(&self) -> Definition {
        self.content.definition(&self.about.id, self.about.summary.version)
    }
}

/// Whether this can be the ID of a team's own template.
pub fn is_own(id: &str) -> bool {
    let rest = id.strip_prefix(PREFIX).and_then(|rest| rest.strip_prefix('_'));
    rest.is_some_and(|rest| {
        !rest.is_empty() && rest.len() <= 40 && rest.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// Where a template belongs, to check who may see or change it.
pub fn target(team_id: &str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "template",
        id: Some(id.to_owned()),
    }
}

fn key(team_id: &str, id: &str) -> String {
    format!("{KEY}{team_id}:{id}")
}

fn content_key(id: &str) -> String {
    format!("{CONTENT}{id}")
}

fn about((key, value): (String, Option<Json>)) -> Option<TeamTemplate> {
    // `_` stands for any letter in the question to the database, so it is looked at again.
    let (team_id, id) = key.strip_prefix(KEY)?.split_once(':')?;
    let summary = serde_json::from_value(value?.0).ok()?;
    Some(TeamTemplate { id: id.to_owned(), team_id: team_id.to_owned(), summary })
}

/// All of these teams, by name.
pub async fn list(db: &impl ConnectionTrait, team_ids: &[String]) -> Result<Vec<TeamTemplate>> {
    let mut all = Vec::new();
    for team_id in team_ids {
        let rows = settings::Entity::find()
            .select_only()
            .columns([settings::Column::Key, settings::Column::Value])
            .filter(settings::Column::Key.starts_with(format!("{KEY}{team_id}:")))
            .into_tuple::<(String, Option<Json>)>()
            .all(db)
            .await?;
        all.extend(rows.into_iter().filter_map(about).filter(|one| one.team_id == *team_id));
    }
    all.sort_by_key(|one| (one.summary.name.to_lowercase(), one.id.clone()));
    Ok(all)
}

/// One by its ID, whatever team it is in. Check who asks with `target`.
pub async fn find(db: &impl ConnectionTrait, id: &str) -> Result<TeamTemplate> {
    if is_own(id) {
        let rows = settings::Entity::find()
            .select_only()
            .columns([settings::Column::Key, settings::Column::Value])
            .filter(settings::Column::Key.starts_with(KEY))
            .filter(settings::Column::Key.ends_with(format!(":{id}")))
            .into_tuple::<(String, Option<Json>)>()
            .all(db)
            .await?;
        if let Some(found) = rows.into_iter().filter_map(about).find(|one| one.id == id) {
            return Ok(found);
        }
    }
    Err(Error::not_found("template"))
}

/// With its file and all it asks for.
pub async fn read(db: &impl ConnectionTrait, about: TeamTemplate) -> Result<OpenTeamTemplate> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(content_key(&about.id)));
    let value = row.one(db).await?.and_then(|row| row.value);
    let value = value.ok_or_else(|| Error::not_found("template"))?;
    Ok(OpenTeamTemplate { content: serde_json::from_value(value.0).internal()?, about })
}

/// Writes both rows, in place of the ones before.
async fn save(tx: &WriteTx, about: &TeamTemplate, content: &TeamTemplateContent) -> Result<()> {
    remove(tx, about).await?;
    let rows = [
        (key(&about.team_id, &about.id), json!(about.summary)),
        (content_key(&about.id), json!(content)),
    ];
    let rows = rows.map(|(key, value)| settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key),
        value: Set(Some(Json(value))),
        ..Default::default()
    });
    settings::Entity::insert_many(rows).exec_without_returning(&**tx).await?;
    Ok(())
}

async fn remove(tx: &WriteTx, about: &TeamTemplate) -> Result<()> {
    let keys = [key(&about.team_id, &about.id), content_key(&about.id)];
    let rows = settings::Entity::delete_many().filter(settings::Column::Key.is_in(keys));
    rows.exec(&**tx).await?;
    Ok(())
}

/// The one with this ID, but only for its own team.
pub(super) async fn of_team(tx: &WriteTx, team_id: &str, id: &str) -> Result<Definition> {
    let found = find(&**tx, id).await?;
    if found.team_id != team_id {
        return Err(Error::not_found("template"));
    }
    Ok(read(&**tx, found).await?.definition())
}

fn wrong(field: &str, message: impl Into<String>) -> Error {
    Error::invalid(field, message.into())
}

impl TeamTemplateContent {
    /// As the template that the other actions know.
    fn definition(&self, id: &str, version: u64) -> Definition {
        let first = self.web.first().map(|web| web.service.as_str());
        let page_of = |variable: &TeamTemplateVariable| {
            let service = variable.service.as_deref().or(first);
            self.web.iter().find(|web| Some(web.service.as_str()) == service)
        };
        let port = |web: &Web, domain: &str| WebPort {
            service: web.service.clone(),
            port: web.port,
            domain: domain.to_owned(),
            path: web.path.clone(),
            strip: false,
        };
        // The pages in their order first, because the first one gets the short address.
        let mut web: Vec<_> = self.web.iter().map(|web| port(web, "")).collect();
        for variable in self.variables.iter().filter(|one| one.from == ValueFrom::Address) {
            web.extend(page_of(variable).map(|page| port(page, &variable.name)));
        }
        let variables = self.variables.iter().map(|one| Variable {
            name: one.name.clone(),
            make: match one.from {
                ValueFrom::Person => Some(Make::Input),
                ValueFrom::Password => Some(Make::Password),
                ValueFrom::Address => Some(Make::Domain),
                ValueFrom::Fixed => None,
            },
            value: one.value.clone(),
            required: one.required,
            ..Default::default()
        });
        let files = self.files.iter();
        Definition {
            slug: id.to_owned(),
            name: self.name.clone(),
            description: self.description.clone(),
            category: String::new(),
            tags: Vec::new(),
            docs: None,
            version: version.to_string(),
            source: Origin {
                collection: TEAM.to_owned(),
                path: String::new(),
                commit: String::new(),
                license: String::new(),
            },
            needs: self.open_ports.then(|| "ports".to_owned()).into_iter().collect(),
            variables: variables.collect(),
            web,
            files: files
                .map(|(path, content)| File { path: path.clone(), content: content.clone() })
                .collect(),
            compose: self.compose.clone(),
            uses_mb: None,
            memory_mb: self.memory_mb,
            timeout_seconds: self.timeout_seconds,
        }
    }

    /// Checks everything and puts it in order. Fails if a secret is found in it.
    fn checked(&self, id: &str) -> Result<(Self, Shown)> {
        let mut new = self.clone();
        new.name = clean_name(&self.name)?;
        new.description = self.description.trim().to_owned();
        if new.description.chars().count() > LONGEST_DESCRIPTION {
            let message = format!("Write at most {LONGEST_DESCRIPTION} letters.");
            return Err(wrong("description", message));
        }
        let size = new.compose.len() + new.files.values().map(String::len).sum::<usize>();
        if size > MOST_BYTES {
            return Err(wrong("compose", "There is room for 512 KB with all files."));
        }
        // First of all, because other messages may repeat a part of the text.
        new.check_secrets()?;
        new.check_variables()?;
        let project = Project::read(&new.compose, &|_| Some("1".to_owned()))?;
        if !project.server_folders().is_empty() {
            return Err(wrong(
                "compose",
                "A template cannot use folders of the server. Use a volume, or add the folder to \
                 a Compose project by hand.",
            ));
        }
        if project.services.values().any(|service| service.build.is_some()) {
            return Err(wrong(
                "compose",
                "A template starts ready-made images, so it cannot have \"build\". Use \"image\".",
            ));
        }
        if new.web.iter().any(|web| web.host.is_some()) {
            return Err(wrong(
                "web",
                "An install gets its domains later, so leave the domain out.",
            ));
        }
        if new.web.is_empty() {
            new.web.extend(project.guess_web());
        }
        let mut warnings = Vec::new();
        if new.web.is_empty() {
            warnings
                .push("It gets no web address. Add a page if visitors should open it.".to_owned());
        }
        if new.open_ports {
            warnings.push(OPENS_PORTS.to_owned());
        }
        for variable in &new.variables {
            let service = variable.service.as_deref().filter(|name| !name.is_empty());
            if service.is_some_and(|name| !new.web.iter().any(|web| web.service == name)) {
                let message = format!("{} is the address of no page.", variable.name);
                return Err(wrong("variables", message));
            }
            if variable.from == ValueFrom::Address && new.web.is_empty() {
                let message = format!("{} needs a page for visitors. Add one.", variable.name);
                return Err(wrong("variables", message));
            }
        }
        let names: BTreeSet<_> = new.variables.iter().map(|one| one.name.as_str()).collect();
        let missing: Vec<_> =
            used_in(&new.compose)?.into_iter().filter(|n| !names.contains(&**n)).collect();
        if !missing.is_empty() {
            warnings.push(format!(
                "The file uses these, and nothing says what they get: {}.",
                missing.join(", ")
            ));
        }

        let definition = new.definition(id, 1);
        let given: Values = definition
            .variables
            .iter()
            .filter(|one| one.is_input() && one.required && one.value.is_none())
            .map(|one| (one.name.clone(), "1".into()))
            .collect();
        let own = Own {
            slug: "service",
            apps_domain: Some("example.com"),
            seed: &Secret::from("seed"),
            now_ms: 0,
            given: &given,
            kept: &Values::new(),
        };
        let Filled { stack, .. } = fill(&definition, &own)?;
        let images = stack.check()?.images;
        Ok((new, Shown { images, warnings }))
    }

    fn check_variables(&self) -> Result<()> {
        if self.variables.len() > MOST_VARIABLES {
            let message = format!("There is room for {MOST_VARIABLES} variables.");
            return Err(wrong("variables", message));
        }
        let mut names = BTreeSet::new();
        for variable in &self.variables {
            let value = variable.value.clone().unwrap_or_default();
            CreateEnvVar::new(ScopeType::Service, "", &variable.name, value.as_str().into())
                .check()
                .map_err(|error| wrong("variables", error.public_message()))?;
            if !names.insert(&variable.name) {
                let message = format!("The variable {} is there twice.", variable.name);
                return Err(wrong("variables", message));
            }
            let made = matches!(variable.from, ValueFrom::Password | ValueFrom::Address);
            if made && !value.is_empty() {
                let message = format!("Podnest makes the value of {}.", variable.name);
                return Err(wrong("variables", message));
            }
        }
        Ok(())
    }

    /// No template holds a password. Each install gets its own, or a person fills it in.
    fn check_secrets(&self) -> Result<()> {
        let how = "A template must not hold passwords, keys or tokens. Write ${NAME} there, and \
                   let each install get its own value.";
        let refuse = |field, found: String| Err(wrong(field, format!("{found}. {how}")));
        for (field, text) in [("name", &self.name), ("description", &self.description)] {
            if let Some(found) = secrets::find_in(text) {
                return refuse(field, found);
            }
        }
        if let Some(found) = secrets::find_in(&self.compose) {
            return refuse("compose", found);
        }
        // Whether it can be read at all is checked later, with a better message.
        let options = serde_saphyr::options! { with_snippet: false };
        let file = serde_saphyr::from_str_with_options::<Value>(&self.compose, options);
        if let Some(found) = file.ok().as_ref().and_then(secrets::find_in_values) {
            return refuse("compose", found);
        }
        for (path, text) in &self.files {
            if secrets::find_in(path).is_some() {
                return refuse("files", "The path of a file looks like a key or a token".into());
            }
            if let Some(found) = secrets::find_in(text) {
                return refuse("files", format!("In {path}: {found}"));
            }
        }
        for TeamTemplateVariable { name, value, service, .. } in &self.variables {
            let line = format!("{name}={}", value.as_deref().unwrap_or_default());
            let texts = [Some(&line), value.as_ref(), service.as_ref()];
            if texts.into_iter().flatten().any(|text| secrets::find_in(text).is_some()) {
                return Err(wrong(
                    "variables",
                    format!(
                        "The value of {name} looks like a password, a key or a token, and a \
                         template must not hold one. Leave it empty, so that the person who \
                         installs it fills it in, or let Podnest make a new password each time.",
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Fails if one of these values stands in any text of it.
    fn check_values(&self, known: &[(String, Secret)]) -> Result<()> {
        let text = serde_json::to_value(self).internal()?;
        let mut texts = Vec::new();
        all_texts(&text, &mut texts);
        for (name, value) in known {
            let hidden = Hidden::new([value.clone()]);
            if texts.iter().any(|text| hidden.hide(text) != **text) {
                let message = format!(
                    "The project's value of {name} stands in the template. Write ${{{name}}} there."
                );
                return Err(wrong("compose", message));
            }
        }
        Ok(())
    }
}

/// The images of a template by service, as its next version would use them. What the template does
/// not know goes by its name, such as `ghost:${VERSION}`.
pub(super) fn images(template: &Definition, own: &BTreeSet<String>) -> BTreeMap<String, String> {
    let options = serde_saphyr::options! { with_snippet: false };
    let file = serde_saphyr::from_str_with_options::<Value>(&template.compose, options);
    let file = file.unwrap_or_default();
    let env = |name: &str| {
        let variable = template.variables.iter().find(|one| one.name == name);
        let known = variable.filter(|one| one.make.is_none() && !own.contains(name));
        match known.and_then(|one| one.value.clone()) {
            Some(value) => Some(value),
            None if variable.is_some() || own.contains(name) => Some(format!("${{{name}}}")),
            None => None,
        }
    };
    let services = file["services"].as_object().into_iter().flatten();
    services
        .filter_map(|(name, service)| Some((name.clone(), service["image"].as_str()?)))
        .map(|(name, image)| (name, fill_text(image, &env).unwrap_or_else(|_| image.to_owned())))
        .collect()
}

struct Shown {
    images: BTreeMap<String, String>,
    warnings: Vec<String>,
}

fn all_texts<'v>(value: &'v Value, texts: &mut Vec<&'v str>) {
    match value {
        Value::String(text) => texts.push(text),
        Value::Array(all) => all.iter().for_each(|value| all_texts(value, texts)),
        Value::Object(all) => {
            for (name, value) in all {
                texts.push(name);
                all_texts(value, texts);
            }
        }
        _ => {}
    }
}

/// The names of all `${NAME}` that a Compose file cannot do without.
fn used_in(compose: &str) -> Result<BTreeSet<String>> {
    let used = std::cell::RefCell::new(BTreeSet::new());
    // Only those that the file really asks for. One with a fallback is asked for too.
    Project::read(compose, &|name| {
        used.borrow_mut().insert(name.to_owned());
        Some("1".to_owned())
    })?;
    let mut used = used.into_inner();
    // Without it, only what has no profile starts.
    used.remove(PROFILES);
    used.retain(|name| {
        !compose.contains(&format!("${{{name}:-")) && !compose.contains(&format!("${{{name}-"))
    });
    Ok(used)
}

/// The secret values that a project has or runs with now, with their names.
async fn values_of(cx: &Cx, tx: &WriteTx, found: &Found) -> Result<Vec<(String, Secret)>> {
    let mut values = Vec::new();
    for (scope_type, scope_id) in scopes(found) {
        let vars = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeType.eq(scope_type))
            .filter(env_vars::Column::ScopeId.eq(scope_id))
            .filter(env_vars::Column::Secret.eq(true));
        for var in vars.all(&**tx).await? {
            values.extend(open(cx, &var)?.map(|value| (var.name.clone(), value)));
        }
    }
    // What came from a secret store is only here.
    let last = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&found.service.id))
        .order_by_desc(deploys::Column::Number)
        .limit(1)
        .all(&**tx)
        .await?;
    let live = match &found.service.live_deploy_id {
        Some(id) => deploys::Entity::find_by_id(id).one(&**tx).await?,
        None => None,
    };
    for deploy in last.iter().chain(&live) {
        let env = open_env(cx, deploy)?.into_iter().filter(|(_, value)| value.secret);
        values.extend(env.map(|(name, value)| (name, value.value)));
    }
    Ok(values)
}

fn show(content: &TeamTemplateContent, version: u64, shown: &Shown) -> Value {
    let variables = content.variables.iter();
    let variables = variables
        .map(|one| json!({ "name": one.name, "from": one.from, "required": one.required }));
    json!({
        "name": content.name,
        "description": content.description,
        "version": version.to_string(),
        "images": shown.images,
        "files": content.files.keys().collect::<Vec<_>>(),
        "variables": variables.collect::<Vec<_>>(),
        "web": content.web,
        "open_ports": content.open_ports,
    })
}

/// What tells one state of a template from another. Every change makes a new version.
fn describe(about: &TeamTemplate) -> Value {
    let Summary { name, version, .. } = &about.summary;
    json!({ "name": name, "version": version.to_string() })
}

fn hidden(content: &TeamTemplateContent) -> Vec<(&'static str, Secret)> {
    let mut hidden = vec![("compose", Secret::from(content.compose.clone()))];
    if !content.files.is_empty() {
        let files = content.files.iter().map(|(path, text)| format!("# {path}\n{text}"));
        hidden.push(("files", files.collect::<Vec<_>>().join("\n").into()));
    }
    let values = content.variables.iter();
    let values: Vec<_> =
        values.filter_map(|one| Some(format!("{}={}", one.name, one.value.as_ref()?))).collect();
    if !values.is_empty() {
        hidden.push(("variables", values.join("\n").into()));
    }
    hidden
}

/// Capitals do not make a name different, because people would mix them up.
async fn check_name(tx: &WriteTx, team_id: &str, name: &str, own_id: &str) -> Result<()> {
    let mut others = list(&**tx, &[team_id.to_owned()]).await?;
    others.retain(|other| other.id != own_id);
    if others.len() >= MOST_IN_TEAM {
        let message = format!("A team has room for {MOST_IN_TEAM} templates of its own.");
        return Err(Error::conflict(message));
    }
    if others.iter().any(|other| other.summary.name.to_lowercase() == name.to_lowercase()) {
        return Err(Error::conflict(format!("There is already a template \"{name}\".")));
    }
    Ok(())
}

/// Saves a Compose file as a template of the team. Nothing runs before it is installed.
#[derive(Serialize, Deserialize)]
pub struct CreateTeamTemplate {
    id: String,
    pub team_id: String,
    pub content: TeamTemplateContent,
    /// The Compose project it was made from. Then none of its secret values may stand in it.
    pub from_service_id: Option<String>,
    /// Only used by undo, so that what was installed still knows which version it has.
    version: u64,
}

impl CreateTeamTemplate {
    pub fn new(team_id: impl Into<String>, content: TeamTemplateContent) -> Self {
        Self {
            id: new_id(PREFIX),
            team_id: team_id.into(),
            content,
            from_service_id: None,
            version: 1,
        }
    }

    async fn origin(&self, tx: &WriteTx) -> Result<Option<Found>> {
        let Some(id) = &self.from_service_id else { return Ok(None) };
        let found = Found::find_active(&**tx, id).await?;
        // The same words as for one that does not exist.
        if found.service.kind != ServiceKind::Compose || found.place.project.team_id != self.team_id
        {
            return Err(Error::not_found("service"));
        }
        Ok(Some(found))
    }
}

register_action!(CreateTeamTemplate);

#[async_trait]
impl Action for CreateTeamTemplate {
    const NAME: &'static str = "team_templates.create";
    const PERMISSION: &'static str = PERMISSION;
    // It decides what programs others will start.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, _: &WriteTx) -> Result<Target> {
        Ok(target(&self.team_id, &self.id))
    }

    /// Whoever saves a project as a template hears whether a value stands in it, so they need to be
    /// allowed what shows it: to change the project and its env vars.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let Some(found) = self.origin(tx).await? else { return Ok(Vec::new()) };
        let needs = ["services.update", "env_vars.update"];
        Ok(needs.map(|permission| (permission.to_owned(), found.target())).into())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if teams::Entity::find_by_id(&self.team_id).one(&**tx).await?.is_none() {
            return Err(Error::not_found("team"));
        }
        let (content, shown) = self.content.checked(&self.id)?;
        check_name(tx, &self.team_id, &content.name, &self.id).await?;
        let mut after = show(&content, self.version, &shown);
        if let Some(id) = &self.from_service_id {
            after["from_service_id"] = json!(id);
        }
        Ok(Change { after, warnings: shown.warnings, ..Default::default() })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        hidden(&self.content)
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (content, _) = self.content.checked(&self.id)?;
        if let Some(found) = self.origin(tx).await? {
            content.check_values(&values_of(cx, tx, &found).await?)?;
        }
        let summary = Summary {
            name: content.name.clone(),
            description: content.description.clone(),
            version: self.version,
            changed_at: cx.clock.now_ms(),
        };
        let about = TeamTemplate { id: self.id.clone(), team_id: self.team_id.clone(), summary };
        save(tx, &about, &content).await?;
        let undo = Undo::Run {
            action: DeleteTeamTemplate::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&about),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Replaces what a template holds. What was installed from it stays as it is, until a person
/// updates it.
#[derive(Serialize, Deserialize)]
pub struct ChangeTeamTemplate {
    pub id: String,
    pub content: TeamTemplateContent,
}

register_action!(ChangeTeamTemplate);

#[async_trait]
impl Action for ChangeTeamTemplate {
    const NAME: &'static str = "team_templates.change";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let found = find(&**tx, &self.id).await?;
        Ok(target(&found.team_id, &found.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = find(&**tx, &self.id).await?;
        let (content, shown) = self.content.checked(&self.id)?;
        check_name(tx, &found.team_id, &content.name, &self.id).await?;
        let after = show(&content, found.summary.version + 1, &shown);
        let mut warnings = shown.warnings;
        if let Some(count) = installed(tx, &self.id).await? {
            warnings.push(format!("Installed services that can then be updated: {count}."));
        }
        Ok(Change { before: describe(&found), after, warnings })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        hidden(&self.content)
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = find(&**tx, &self.id).await?;
        let old = read(&**tx, found.clone()).await?.content;
        let (content, _) = self.content.checked(&self.id)?;
        let summary = Summary {
            name: content.name.clone(),
            description: content.description.clone(),
            version: found.summary.version + 1,
            changed_at: cx.clock.now_ms(),
        };
        let about = TeamTemplate { summary, ..found };
        save(tx, &about, &content).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "id": self.id, "content": old }),
            expects: describe(&about),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Deletes a template. What was installed from it keeps running, but gets no updates.
#[derive(Serialize, Deserialize)]
pub struct DeleteTeamTemplate {
    pub id: String,
}

register_action!(DeleteTeamTemplate);

#[async_trait]
impl Action for DeleteTeamTemplate {
    const NAME: &'static str = "team_templates.delete";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let found = find(&**tx, &self.id).await?;
        Ok(target(&found.team_id, &found.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = describe(&find(&**tx, &self.id).await?);
        let warnings = installed(tx, &self.id).await?.map(|count| {
            format!("Installed services that keep running, but get no more updates: {count}.")
        });
        Ok(Change { before, after: Value::Null, warnings: warnings.into_iter().collect() })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = find(&**tx, &self.id).await?;
        let content = read(&**tx, found.clone()).await?.content;
        let args = json!({
            "id": self.id,
            "team_id": found.team_id,
            "content": content,
            "version": found.summary.version,
        });
        remove(tx, &found).await?;
        let undo = Undo::Run { action: CreateTeamTemplate::NAME, args, expects: Value::Null };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// How many services were installed from it, if there are any.
async fn installed(tx: &WriteTx, id: &str) -> Result<Option<usize>> {
    let all = services::Entity::find()
        .filter(services::Column::Kind.eq(ServiceKind::Template))
        .filter(services::Column::DeletedAt.is_null())
        .all(&**tx)
        .await?;
    let count = all.iter().filter(|service| service.settings.0["template"] == id).count();
    Ok((count > 0).then_some(count))
}
