//! 1Password, through a Connect server that the person runs:
//! <https://www.1password.dev/connect/api-reference>
//!
//! A path is what 1Password calls a secret reference, with or without `op://` in front:
//! `vault/item/field` or `vault/item/section/field`. Each part is a name or an id. A name with a `/`
//! in it does not work, its id does.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use serde::{Deserialize, de::DeserializeOwned};
use url::Url;

use super::SecretStore;
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn SecretStore> {
        id: "onepassword",
        name: "1Password",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Address of your Connect server",
                "Podnest reads 1Password through Connect, a small server that you run yourself. \
                 Fill in where it runs, such as https://connect.example.com.",
            ),
            Field::secret(
                "token",
                "Connect token",
                "Create one at 1password.com with the Connect server, and let it read only the \
                 vaults that Podnest needs. Paths then look like vault/item/field, or like the \
                 secret reference that 1Password copies.",
            ),
        ],
        open: |settings| Ok(Box::new(OnePassword::new(settings)?)),
    }
}

struct OnePassword {
    http: Http,
    url: Url,
    token: Secret,
}

/// A vault or an item in a list. Only one of its two names is there.
#[derive(Deserialize)]
struct Listed {
    id: String,
    #[serde(alias = "title", default)]
    name: String,
    /// Set for an item that is archived or deleted.
    state: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Item {
    #[serde(default)]
    sections: Vec<Section>,
    #[serde(default)]
    fields: Vec<ItemField>,
}

#[derive(Debug, Deserialize)]
struct Section {
    id: String,
    #[serde(default)]
    label: String,
}

#[derive(Debug, Deserialize)]
struct ItemField {
    id: String,
    #[serde(default)]
    label: String,
    section: Option<InSection>,
    value: Option<Secret>,
}

#[derive(Debug, Deserialize)]
struct InSection {
    id: String,
}

impl OnePassword {
    fn new(settings: Settings) -> Result<Self> {
        Ok(Self {
            http: Http::new("1Password Connect", &settings)?,
            url: settings.url("url")?,
            token: settings.need("token")?,
        })
    }

    async fn get<T: DeserializeOwned>(&self, path: &[&str], filter: Option<String>) -> Result<T> {
        let url = join(&self.url, ["v1"].iter().chain(path).copied())?;
        let request = self.http.get(url).bearer_auth(self.token.expose());
        let request = match filter {
            Some(filter) => request.query(&[("filter", filter)]),
            None => request,
        };
        self.http.json(request).await
    }

    /// The id of the vault or item with this name. `what` is for a person, `key` is what Connect
    /// calls the name.
    async fn id_of(&self, path: &[&str], what: &str, key: &str, name: &str) -> Result<String> {
        if is_id(name) {
            return Ok(name.to_owned());
        }
        let quoted = name.replace('\\', "\\\\").replace('"', "\\\"");
        let filter = format!("{key} eq \"{quoted}\"");
        let mut found: Vec<Listed> =
            self.get(path, Some(filter)).await.map_err(|error| match error {
                // Connect always has a list of vaults, so something else answers there.
                Error::NotFound { .. } if what == "vault" => self.http.error(
                    "found nothing at this address. Check the address of your Connect server.",
                ),
                error => missing(error, "vault"),
            })?;
        // Connect was asked for just these. A wrong secret would be worse than none.
        found.retain(|one| one.state.is_none() && one.name.eq_ignore_ascii_case(name));
        if found.iter().any(|one| one.name == name) {
            found.retain(|one| one.name == name);
        }
        match (found.pop(), found.is_empty()) {
            (Some(one), true) => Ok(one.id),
            (Some(_), false) => Err(Error::invalid(
                "path",
                format!(
                    "There are several {what}s with this name in 1Password. Use the id of the \
                     {what} instead of its name."
                ),
            )),
            (None, _) => Err(Error::not_found(format!("{what} in 1Password"))),
        }
    }
}

/// Connect's ids have 26 small letters and digits.
fn is_id(name: &str) -> bool {
    name.len() == 26 && name.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9'))
}

/// Says what was not found, instead of only that something was not.
fn missing(error: Error, what: &str) -> Error {
    match error {
        Error::NotFound { .. } => Error::not_found(format!("{what} in 1Password")),
        error => error,
    }
}

impl Item {
    fn field(self, section: Option<&str>, name: &str) -> Result<Secret> {
        let Self { sections, mut fields } = self;
        // A section without a name is only a place on the screen.
        let label = |id: &str| {
            sections.iter().find(|one| one.id == id).map_or("", |section| section.label.as_str())
        };
        let is_outside = |field: &ItemField| {
            field.section.as_ref().is_none_or(|section| label(&section.id).is_empty())
        };
        if let Some(name) = section {
            fields.retain(|field| {
                field.section.as_ref().is_some_and(|section| {
                    section.id == name || label(&section.id).eq_ignore_ascii_case(name)
                })
            });
        }
        // The best kind of match that there is.
        let kinds: [fn(&ItemField, &str) -> bool; 3] = [
            |field, name| field.label == name,
            |field, name| field.label.eq_ignore_ascii_case(name),
            |field, name| field.id == name,
        ];
        let missing = || Error::not_found("field in 1Password");
        let is_match = kinds
            .into_iter()
            .find(|is_match| fields.iter().any(|field| is_match(field, name)))
            .ok_or_else(missing)?;
        fields.retain(|field| is_match(field, name));
        // 1Password names the section of a field in its path, unless the field is outside of all.
        if section.is_none() && fields.iter().any(is_outside) {
            fields.retain(is_outside);
        }
        if fields.len() > 1 {
            let message = "This item has several fields with this name. Add the section: \
                           vault/item/section/field. If that is not enough, give the fields \
                           different names in 1Password.";
            return Err(Error::invalid("path", message));
        }
        let value = fields.pop().and_then(|field| field.value);
        value.filter(|value| !value.expose().is_empty()).ok_or_else(missing)
    }
}

#[async_trait]
impl SecretStore for OnePassword {
    async fn read(&self, path: &str) -> Result<Secret> {
        let (path, is_reference) = match path.trim().strip_prefix("op://") {
            Some(path) => (path, true),
            None => (path, false),
        };
        let parts: Vec<_> = path.split('/').collect();
        let (vault, item, section, field) = match parts[..] {
            // A reference can ask for something else with `?`, such as a one-time password.
            _ if parts.contains(&"") || is_reference && path.contains('?') => return Err(unclear()),
            [vault, item, field] => (vault, item, None, field),
            [vault, item, section, field] => (vault, item, Some(section), field),
            _ => return Err(unclear()),
        };
        let vault = self.id_of(&["vaults"], "vault", "name", vault).await?;
        let items = ["vaults", &vault, "items"];
        let item = self.id_of(&items, "item", "title", item).await?;
        let found: Item = self
            .get(&["vaults", &vault, "items", &item], None)
            .await
            .map_err(|error| missing(error, "item"))?;
        found.field(section, field)
    }
}

fn unclear() -> Error {
    let message = "A path looks like vault/item/field or vault/item/section/field. If a name has a \
                   / in it, use its id.";
    Error::invalid("path", message)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::open;

    const VAULT: &str = "vvvvvvvvvvvvvvvvvvvvvvvvv1";
    const ITEM: &str = "iiiiiiiiiiiiiiiiiiiiiiiii1";

    fn onepassword(server: &MockServer) -> Box<dyn SecretStore> {
        let settings = Settings::from([
            ("url".into(), Secret::from(server.uri())),
            ("token".into(), Secret::from("hunter2")),
        ]);
        open("onepassword", settings).unwrap()
    }

    async fn on(server: &MockServer, at: &str, filter: Option<&str>, answer: Value) {
        let mock =
            Mock::given(method("GET")).and(path(at)).and(header("authorization", "Bearer hunter2"));
        let mock = match filter {
            Some(filter) => mock.and(query_param("filter", filter)),
            None => mock.and(query_param_is_missing("filter")),
        };
        mock.respond_with(ResponseTemplate::new(200).set_body_json(answer)).mount(server).await;
    }

    /// A Connect server with the item "Shop DB" in the vault "Prod".
    async fn holding(fields: Value) -> MockServer {
        let server = MockServer::start().await;
        let vaults = json!([{ "id": VAULT, "name": "Prod" }]);
        on(&server, "/v1/vaults", Some("name eq \"Prod\""), vaults).await;
        let items = json!([{ "id": ITEM, "title": "Shop DB", "vault": { "id": VAULT } }]);
        let at = format!("/v1/vaults/{VAULT}/items");
        on(&server, &at, Some("title eq \"Shop DB\""), items).await;
        let item = json!({
            "id": ITEM, "title": "Shop DB", "vault": { "id": VAULT }, "category": "DATABASE",
            "sections": [
                { "id": "add more" }, { "id": "s1", "label": "Main" },
                { "id": "s2", "label": "Replica" },
            ],
            "fields": fields,
        });
        on(&server, &format!("{at}/{ITEM}"), None, item).await;
        // What the filters do not know.
        let empty = ResponseTemplate::new(200).set_body_json(json!([]));
        Mock::given(query_param_contains("filter", "eq"))
            .respond_with(empty)
            .with_priority(9)
            .mount(&server)
            .await;
        server
    }

    fn field(id: &str, label: &str, section: Option<&str>, value: &str) -> Value {
        let mut field = json!({ "id": id, "label": label, "type": "CONCEALED", "value": value });
        if let Some(section) = section {
            field["section"] = json!({ "id": section });
        }
        field
    }

    #[tokio::test]
    async fn onepassword_works_against_a_stand_in() {
        let server = holding(json!([
            field("password", "password", None, "s3cret"),
            field("x1", "URL", Some("add more"), "postgres://db"),
        ]))
        .await;
        let store = onepassword(&server);
        for (path, expected) in [
            ("Prod/Shop DB/password", "s3cret"),
            ("op://Prod/Shop DB/password", "s3cret"),
            ("Prod/Shop DB/URL", "postgres://db"),
            ("Prod/Shop DB/x1", "postgres://db"),
        ] {
            assert_eq!(store.read(path).await.unwrap().expose(), expected, "{path}");
        }
    }

    #[tokio::test]
    async fn an_id_is_used_without_looking_for_a_name() {
        let server = holding(json!([field("password", "password", None, "s3cret")])).await;
        let value = onepassword(&server).read(&format!("{VAULT}/{ITEM}/password")).await.unwrap();
        assert_eq!(value.expose(), "s3cret");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_section_picks_one_of_two_fields() {
        let server = holding(json!([
            field("f1", "host", Some("s1"), "one"),
            field("f2", "host", Some("s2"), "two"),
            field("f3", "port", Some("s1"), "5432"),
            field("f4", "user", None, "top"),
            field("f5", "user", Some("s1"), "inside"),
        ]))
        .await;
        let store = onepassword(&server);
        for (path, expected) in [
            ("Prod/Shop DB/Main/host", "one"),
            ("Prod/Shop DB/s2/host", "two"),
            // Only one has this name, so it needs no section.
            ("Prod/Shop DB/port", "5432"),
            // This is how 1Password writes the one outside of every section.
            ("Prod/Shop DB/user", "top"),
            ("Prod/Shop DB/Main/user", "inside"),
        ] {
            assert_eq!(store.read(path).await.unwrap().expose(), expected, "{path}");
        }
    }

    #[tokio::test]
    async fn two_fields_with_one_name_are_explained_without_values() {
        let server = holding(json!([
            field("f1", "host", Some("s1"), "one"),
            field("f2", "host", Some("s2"), "two"),
            field("f3", "key", None, "three"),
            field("f4", "key", None, "four"),
        ]))
        .await;
        for path in ["Prod/Shop DB/host", "Prod/Shop DB/key"] {
            let error = onepassword(&server).read(path).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{path}");
            assert!(error.public_message().contains("several fields"), "{error}");
            for value in ["one", "two", "three", "four"] {
                assert!(!format!("{error:?}").contains(value), "{error:?}");
            }
        }
    }

    #[tokio::test]
    async fn two_vaults_or_items_with_one_name_are_explained() {
        let server = MockServer::start().await;
        let vaults = json!([{ "id": VAULT, "name": "Prod" }, { "id": ITEM, "name": "Prod" }]);
        on(&server, "/v1/vaults", Some("name eq \"Prod\""), vaults).await;
        let error = onepassword(&server).read("Prod/Shop DB/x").await.unwrap_err();
        assert!(error.public_message().contains("several vaults"), "{error}");

        let items =
            json!([{ "id": VAULT, "title": "Shop DB" }, { "id": ITEM, "title": "Shop DB" }]);
        let at = format!("/v1/vaults/{VAULT}/items");
        on(&server, &at, Some("title eq \"Shop DB\""), items).await;
        let path = format!("{VAULT}/Shop DB/x");
        let error = onepassword(&server).read(&path).await.unwrap_err();
        assert!(error.public_message().contains("several items"), "{error}");
    }

    #[tokio::test]
    async fn an_archived_item_does_not_count() {
        let server = MockServer::start().await;
        let at = format!("/v1/vaults/{VAULT}/items");
        let items = json!([{ "id": ITEM, "title": "Shop DB", "state": "ARCHIVED" }]);
        on(&server, &at, Some("title eq \"Shop DB\""), items).await;
        let error = onepassword(&server).read(&format!("{VAULT}/Shop DB/x")).await.unwrap_err();
        assert_eq!(error.code(), "not_found");
    }

    #[tokio::test]
    async fn what_is_missing_or_empty_is_not_found() {
        let server = holding(json!([
            field("f1", "empty", None, ""),
            { "id": "f2", "label": "nothing", "type": "STRING" },
        ]))
        .await;
        let store = onepassword(&server);
        for (path, what) in [
            ("Other/Shop DB/password", "vault"),
            ("Prod/Other/password", "item"),
            ("Prod/Shop DB/password", "field"),
            ("Prod/Shop DB/Main/empty", "field"),
            ("Prod/Shop DB/empty", "field"),
            ("Prod/Shop DB/nothing", "field"),
            ("Prod/iiiiiiiiiiiiiiiiiiiiiiiii2/password", "item"),
        ] {
            let error = store.read(path).await.unwrap_err();
            assert_eq!(error.code(), "not_found", "{path}");
            assert!(error.public_message().contains(what), "{path}: {error}");
        }
    }

    #[tokio::test]
    async fn a_name_cannot_change_the_question() {
        let server = holding(json!([])).await;
        let error = onepassword(&server).read("a\" or \\/Shop DB/x").await.unwrap_err();
        assert_eq!(error.code(), "not_found");
        let requests = server.received_requests().await.unwrap();
        let (_, filter) = requests[0].url.query_pairs().next().unwrap();
        assert_eq!(filter, r#"name eq "a\" or \\""#);
    }

    #[tokio::test]
    async fn a_path_with_another_form_is_explained() {
        let server = MockServer::start().await;
        let store = onepassword(&server);
        for path in
            ["", "Prod", "Prod/Shop DB", "a/b/c/d/e", "a//b", "a/b/", "op://a/b/c?attribute=otp"]
        {
            let error = store.read(path).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{path}");
            assert!(error.public_message().contains("vault/item/field"), "{error}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn onepassword_explains_a_refusal() {
        for (status, expected) in [(401, "refused"), (403, "refused"), (500, "no luck")] {
            let server = MockServer::start().await;
            let body = json!({ "status": status, "message": "no luck with hunter2" });
            let answer = ResponseTemplate::new(status).set_body_json(body);
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = onepassword(&server).read("Prod/Shop DB/x").await.unwrap_err();
            assert!(error.public_message().contains("1Password"), "{error}");
            assert!(error.public_message().contains(expected), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }

    #[tokio::test]
    async fn an_address_without_connect_is_explained() {
        let server = MockServer::start().await;
        let error = onepassword(&server).read("Prod/Shop DB/x").await.unwrap_err();
        assert!(error.public_message().contains("nothing at this address"), "{error}");
    }

    #[tokio::test]
    async fn a_server_that_is_away_is_explained() {
        let settings = Settings::from([
            ("url".into(), Secret::from("http://127.0.0.1:1")),
            ("token".into(), Secret::from("hunter2")),
        ]);
        let store: Box<dyn SecretStore> = open("onepassword", settings).unwrap();
        let error = store.read("Prod/Shop DB/x").await.unwrap_err();
        assert!(error.public_message().contains("could not be reached"), "{error}");
    }

    #[tokio::test]
    async fn a_connect_server_in_a_private_network_is_only_for_the_first_team() {
        let settings = Settings::from([
            ("url".into(), Secret::from("http://10.0.0.5:8080")),
            ("token".into(), Secret::from("hunter2")),
        ]);
        let store = OnePassword::new(settings.real(false)).unwrap();
        let error = store.read("Prod/Shop DB/x").await.unwrap_err();
        assert!(error.public_message().contains("private network"), "{error}");
    }

    #[test]
    fn a_field_never_shows_its_value() {
        let one: Item = serde_json::from_value(json!({
            "fields": [field("f1", "host", None, "s3cret")],
        }))
        .unwrap();
        assert!(!format!("{one:?}").contains("s3cret"));
    }
}
