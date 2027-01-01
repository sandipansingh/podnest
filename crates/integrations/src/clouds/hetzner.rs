//! Hetzner Cloud, through its API v1: <https://docs.hetzner.cloud/reference/cloud>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use url::Url;

use super::{
    Choice, CloudOptions, CloudProvider, CloudServer, CloudSize, CloudState, NewServer, Offer,
    can_set_up,
};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn CloudProvider> {
        id: "hetzner",
        name: "Hetzner Cloud",
        label: Label::Experimental,
        fields: &[Field::secret(
            "api_token",
            "API token",
            "Create one at console.hetzner.com in your project, under Security, API tokens, with \
             read and write access.",
        )],
        open: |settings| Ok(Box::new(Hetzner::new(settings, "https://api.hetzner.cloud/v1")?)),
    }
}

struct Hetzner {
    http: Http,
    api: Url,
    token: Secret,
}

#[derive(Deserialize)]
struct Location {
    name: String,
    city: String,
    country: String,
}

#[derive(Deserialize)]
struct ServerType {
    name: String,
    cores: u32,
    /// In GB.
    memory: f64,
    disk: u64,
    architecture: String,
    prices: Vec<Price>,
    locations: Vec<Place>,
}

#[derive(Deserialize)]
struct Price {
    location: String,
    price_monthly: Amount,
}

#[derive(Deserialize)]
struct Amount {
    net: String,
}

#[derive(Deserialize)]
struct Place {
    name: String,
    /// Set once it is announced that the size goes away there.
    deprecation: Option<Value>,
    #[serde(default = "yes")]
    available: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct Image {
    name: Option<String>,
    description: String,
}

#[derive(Deserialize)]
struct PricingAnswer {
    pricing: Pricing,
}

#[derive(Deserialize)]
struct Pricing {
    currency: String,
}

#[derive(Deserialize)]
struct SshKey {
    id: u64,
    #[serde(default)]
    public_key: String,
}

#[derive(Deserialize)]
struct SshKeyAnswer {
    ssh_key: SshKey,
}

#[derive(Deserialize)]
struct ServerAnswer {
    server: Server,
}

#[derive(Deserialize)]
struct Server {
    id: u64,
    name: String,
    status: String,
    public_net: PublicNet,
}

#[derive(Deserialize)]
struct PublicNet {
    ipv4: Option<Ip>,
    ipv6: Option<Ip>,
}

#[derive(Deserialize)]
struct Ip {
    ip: String,
}

impl Hetzner {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        Ok(Self {
            http: Http::new("Hetzner Cloud", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            token: settings.need("api_token")?,
        })
    }

    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let url = join(&self.api, path.iter().copied())?;
        Ok(self.http.request(method, url).bearer_auth(self.token.expose()))
    }

    /// Reads all pages of a list. Its name in the answer is the same as in the address.
    async fn list<T: DeserializeOwned>(
        &self,
        name: &str,
        filter: &[(&str, &str)],
    ) -> Result<Vec<T>> {
        let (mut all, mut pages) = (Vec::new(), 0);
        let mut page = Some(1);
        while let Some(number) = page {
            let request = self
                .request(Method::GET, &[name])?
                .query(filter)
                .query(&[("page", number), ("per_page", 50)]);
            let mut answer: Value = self.http.json(request).await?;
            let items = serde_json::from_value::<Vec<T>>(answer[name].take())
                .map_err(|_| self.http.error("gave an answer that Podnest does not understand."))?;
            all.extend(items);
            pages += 1;
            self.http.check_shown(pages, all.len())?;
            page = answer["meta"]["pagination"]["next_page"].as_u64();
        }
        Ok(all)
    }

    /// Hetzner refuses to save the same key twice, so an existing one is used again.
    async fn ssh_key(&self, public_key: &str) -> Result<u64> {
        // The third part is only a comment.
        let essence = |key: &str| key.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        let wanted = essence(public_key);
        let keys: Vec<SshKey> = self.list("ssh_keys", &[]).await?;
        if let Some(key) = keys.iter().find(|key| essence(&key.public_key) == wanted) {
            return Ok(key.id);
        }
        // The name must be unique too, and the end of a key is.
        let end: String =
            wanted.chars().rev().filter(char::is_ascii_alphanumeric).take(8).collect();
        let body = json!({ "name": format!("podnest-{end}"), "public_key": public_key });
        let request = self.request(Method::POST, &["ssh_keys"])?.json(&body);
        Ok(self.http.json::<SshKeyAnswer>(request).await?.ssh_key.id)
    }
}

impl From<Server> for CloudServer {
    fn from(server: Server) -> Self {
        Self {
            id: server.id.to_string(),
            name: server.name,
            state: match server.status.as_str() {
                "running" => CloudState::Running,
                "off" | "stopping" | "deleting" => CloudState::Stopped,
                _ => CloudState::Starting,
            },
            ipv4: server.public_net.ipv4.map(|v4| v4.ip),
            // Hetzner gives each server a /64 network and sets it up with the first address.
            ipv6: server.public_net.ipv6.map(|v6| match v6.ip.strip_suffix("::/64") {
                Some(network) => format!("{network}::1"),
                None => v6.ip,
            }),
        }
    }
}

/// Turns `3.7900000000` into `3.79`.
fn two_decimals(amount: &str) -> Option<String> {
    amount.parse::<f64>().ok().map(|amount| format!("{amount:.2}"))
}

#[async_trait]
impl CloudProvider for Hetzner {
    async fn options(&self) -> Result<CloudOptions> {
        let locations: Vec<Location> = self.list("locations", &[]).await?;
        let types: Vec<ServerType> = self.list("server_types", &[]).await?;
        let images: Vec<Image> =
            self.list("images", &[("type", "system"), ("status", "available")]).await?;
        let pricing = self.request(Method::GET, &["pricing"])?;
        let currency = self.http.json::<PricingAnswer>(pricing).await?.pricing.currency;

        let sizes = types.into_iter().filter_map(|size| {
            let price = |location: &str| {
                let price = size.prices.iter().find(|price| price.location == location)?;
                Some(format!("{} {currency}", two_decimals(&price.price_monthly.net)?))
            };
            let offers: Vec<_> = size
                .locations
                .iter()
                .filter(|place| place.available && place.deprecation.is_none())
                .map(|place| Offer {
                    location: place.name.clone(),
                    monthly_price: price(&place.name),
                })
                .collect();
            (!offers.is_empty()).then(|| CloudSize {
                name: size.name.to_uppercase(),
                id: size.name,
                cpus: size.cores,
                memory_mb: (size.memory * 1024.0) as u64,
                disk_gb: size.disk,
                arm: size.architecture == "arm",
                offers,
            })
        });
        let mut choices: Vec<Choice> = Vec::new();
        for image in images {
            let Some(id) = image.name else { continue };
            // Each image is there twice, for x86 and ARM. Hetzner picks the one that fits.
            let new = choices.iter().all(|choice| choice.id != id);
            if new && can_set_up(&image.description) {
                choices.push(Choice { id, name: image.description });
            }
        }
        Ok(CloudOptions {
            locations: locations
                .into_iter()
                .map(|l| Choice { id: l.name, name: format!("{}, {}", l.city, l.country) })
                .collect(),
            sizes: sizes.collect(),
            images: choices,
        })
    }

    async fn create(&self, server: &NewServer) -> Result<CloudServer> {
        // With a key, Hetzner sends no root password by email.
        let key = self.ssh_key(&server.ssh_public_key).await?;
        let mut body = Map::from_iter([
            ("name".into(), json!(server.name)),
            ("location".into(), json!(server.location)),
            ("server_type".into(), json!(server.size)),
            ("image".into(), json!(server.image)),
            ("ssh_keys".into(), json!([key])),
            ("labels".into(), json!({ "managed-by": "podnest" })),
        ]);
        if let Some(script) = &server.start_script {
            body.insert("user_data".into(), json!(script));
        }
        let request = self.request(Method::POST, &["servers"])?.json(&body);
        Ok(self.http.json::<ServerAnswer>(request).await?.server.into())
    }

    async fn state(&self, id: &str) -> Result<CloudServer> {
        let request = self.request(Method::GET, &["servers", id])?;
        match self.http.json::<ServerAnswer>(request).await {
            Err(Error::NotFound { .. }) => Err(Error::not_found("server at Hetzner Cloud")),
            answer => Ok(answer?.server.into()),
        }
    }

    async fn remove(&self, id: &str) -> Result<()> {
        match self.http.send(self.request(Method::DELETE, &["servers", id])?).await {
            Err(Error::NotFound { .. }) => Ok(()),
            answer => answer.map(drop),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    const KEY: &str = "ssh-ed25519 AAAAC3Nz podnest";

    fn hetzner(server: &MockServer) -> Hetzner {
        let settings = Settings::from([("api_token".into(), Secret::from("hunter2"))]);
        Hetzner::new(settings, &server.uri()).unwrap()
    }

    async fn on(server: &MockServer, name: &str, at: &str, status: u16, body: Value) {
        Mock::given(method(name))
            .and(path(at))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(server)
            .await;
    }

    fn new_server() -> NewServer {
        NewServer {
            name: "web-1".into(),
            location: "fsn1".into(),
            size: "cx23".into(),
            image: "ubuntu-24.04".into(),
            ssh_public_key: KEY.into(),
            start_script: None,
        }
    }

    fn created() -> Value {
        json!({ "id": 42, "name": "web-1", "status": "initializing", "public_net": {
            "ipv4": { "ip": "203.0.113.10" }, "ipv6": { "ip": "2001:db8:1::/64" },
        }})
    }

    async fn body_of(server: &MockServer, at: &str) -> Vec<Value> {
        let requests = server.received_requests().await.unwrap();
        let posts = requests.iter().filter(|r| r.method.as_str() == "POST" && r.url.path() == at);
        posts.map(|r| serde_json::from_slice(&r.body).unwrap()).collect()
    }

    #[tokio::test]
    async fn a_list_of_short_items_has_an_end() {
        let server = MockServer::start().await;
        let keys = vec![json!({ "id": 1 }); 20_000];
        let body = json!({ "ssh_keys": keys, "meta": { "pagination": { "next_page": 2 } } });
        on(&server, "GET", "/ssh_keys", 200, body).await;
        let error = hetzner(&server).create(&new_server()).await.unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn hetzner_works_against_a_stand_in() {
        let server = MockServer::start().await;
        on(&server, "GET", "/ssh_keys", 200, json!({ "ssh_keys": [] })).await;
        on(&server, "POST", "/ssh_keys", 201, json!({ "ssh_key": { "id": 7 } })).await;
        on(&server, "POST", "/servers", 201, json!({ "server": created() })).await;
        let made = hetzner(&server).create(&new_server()).await.unwrap();
        assert_eq!(
            made,
            CloudServer {
                id: "42".into(),
                name: "web-1".into(),
                state: CloudState::Starting,
                ipv4: Some("203.0.113.10".into()),
                ipv6: Some("2001:db8:1::1".into()),
            }
        );
        assert_eq!(body_of(&server, "/ssh_keys").await[0]["public_key"], KEY);
        let expected = json!({
            "name": "web-1", "location": "fsn1", "server_type": "cx23", "image": "ubuntu-24.04",
            "ssh_keys": [7], "labels": { "managed-by": "podnest" },
        });
        assert_eq!(body_of(&server, "/servers").await, [expected]);
    }

    #[tokio::test]
    async fn a_key_that_is_already_there_is_used_again() {
        let server = MockServer::start().await;
        let keys = json!({ "ssh_keys": [
            { "id": 1, "public_key": "ssh-ed25519 OTHER x" },
            { "id": 2, "public_key": "ssh-ed25519 AAAAC3Nz renamed" },
        ]});
        on(&server, "GET", "/ssh_keys", 200, keys).await;
        on(&server, "POST", "/servers", 201, json!({ "server": created() })).await;
        let script = NewServer { start_script: Some("#!/bin/sh\ntrue".into()), ..new_server() };
        hetzner(&server).create(&script).await.unwrap();
        let body = &body_of(&server, "/servers").await[0];
        assert_eq!(body["ssh_keys"], json!([2]));
        assert_eq!(body["user_data"], "#!/bin/sh\ntrue");
    }

    #[tokio::test]
    async fn only_what_can_be_ordered_is_offered() {
        let server = MockServer::start().await;
        let locations = json!({ "locations": [
            { "id": 1, "name": "fsn1", "city": "Falkenstein", "country": "DE" },
        ]});
        on(&server, "GET", "/locations", 200, locations).await;
        let price = |location: &str| json!({ "location": location, "price_monthly": { "net": "3.7900000000", "gross": "4.5101" } });
        let size = |name: &str, places: Value| {
            json!({
                "id": 1, "name": name, "cores": 2, "memory": 4.0, "disk": 40,
                "architecture": "x86", "prices": [price("fsn1"), price("nbg1")],
                "locations": places,
            })
        };
        let place = |name: &str, old: Value, available: bool| json!({ "name": name, "deprecation": old, "available": available });
        let old = json!({ "announced": "2026-01-01T00:00:00Z" });
        let sizes = json!({ "server_types": [
            size("cx23", json!([place("fsn1", json!(null), true), place("nbg1", json!(null), false)])),
            size("cx11", json!([place("fsn1", old, true)])),
        ]});
        on(&server, "GET", "/server_types", 200, sizes).await;
        let images = json!({ "images": [
            { "name": "ubuntu-24.04", "description": "Ubuntu 24.04", "os_flavor": "ubuntu" },
            { "name": "ubuntu-24.04", "description": "Ubuntu 24.04", "os_flavor": "ubuntu" },
            { "name": "ubuntu-26.04", "description": "Ubuntu 26.04", "os_flavor": "ubuntu" },
            { "name": "ubuntu-20.04", "description": "Ubuntu 20.04", "os_flavor": "ubuntu" },
            { "name": "ubuntu-25.10", "description": "Ubuntu 25.10", "os_flavor": "ubuntu" },
            { "name": "debian-13", "description": "Debian 13", "os_flavor": "debian" },
            { "name": "debian-11", "description": "Debian 11", "os_flavor": "debian" },
            { "name": "fedora-43", "description": "Fedora 43", "os_flavor": "fedora" },
        ]});
        on(&server, "GET", "/images", 200, images).await;
        on(&server, "GET", "/pricing", 200, json!({ "pricing": { "currency": "EUR" } })).await;

        let options = hetzner(&server).options().await.unwrap();
        let choice = |id: &str, name: &str| Choice { id: id.into(), name: name.into() };
        assert_eq!(options.locations, [choice("fsn1", "Falkenstein, DE")]);
        assert_eq!(
            options.images,
            [
                choice("ubuntu-24.04", "Ubuntu 24.04"),
                choice("ubuntu-26.04", "Ubuntu 26.04"),
                choice("debian-13", "Debian 13"),
            ]
        );
        assert_eq!(
            options.sizes,
            [CloudSize {
                id: "cx23".into(),
                name: "CX23".into(),
                cpus: 2,
                memory_mb: 4096,
                disk_gb: 40,
                arm: false,
                offers: vec![Offer {
                    location: "fsn1".into(),
                    monthly_price: Some("3.79 EUR".into()),
                }],
            }]
        );
    }

    #[tokio::test]
    async fn all_pages_are_read() {
        let server = MockServer::start().await;
        for (page, next, key) in [(1, json!(2), "ssh-rsa A"), (2, json!(null), KEY)] {
            let body = json!({
                "ssh_keys": [{ "id": page, "public_key": key }],
                "meta": { "pagination": { "page": page, "next_page": next } },
            });
            Mock::given(path("/ssh_keys"))
                .and(query_param("page", page.to_string()))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
        }
        on(&server, "POST", "/servers", 201, json!({ "server": created() })).await;
        hetzner(&server).create(&new_server()).await.unwrap();
        assert_eq!(body_of(&server, "/servers").await[0]["ssh_keys"], json!([2]));
    }

    #[tokio::test]
    async fn a_server_can_be_followed_and_removed() {
        let server = MockServer::start().await;
        let mut running = created();
        running["status"] = json!("running");
        running["public_net"]["ipv4"] = json!(null);
        on(&server, "GET", "/servers/42", 200, json!({ "server": running })).await;
        on(&server, "DELETE", "/servers/42", 200, json!({ "action": {} })).await;
        let gone = json!({ "error": { "code": "not_found", "message": "server not found" } });
        on(&server, "GET", "/servers/43", 404, gone.clone()).await;
        on(&server, "DELETE", "/servers/43", 404, gone).await;
        let hetzner = hetzner(&server);
        let state = hetzner.state("42").await.unwrap();
        assert_eq!((state.state, state.ipv4), (CloudState::Running, None));
        hetzner.remove("42").await.unwrap();
        hetzner.remove("43").await.unwrap();
        assert_eq!(hetzner.state("43").await.unwrap_err().code(), "not_found");
    }

    #[tokio::test]
    async fn hetzner_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = hetzner(&server).options().await.unwrap_err();
        assert!(error.public_message().contains("Hetzner"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
