//! DigitalOcean Droplets, through API v2: <https://docs.digitalocean.com/reference/api/>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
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
        id: "digitalocean",
        name: "DigitalOcean",
        label: Label::Experimental,
        fields: &[Field::secret(
            "api_token",
            "API token",
            "Create one at cloud.digitalocean.com under API, Tokens, with full access.",
        )],
        open: |settings| {
            Ok(Box::new(DigitalOcean::new(settings, "https://api.digitalocean.com/v2")?))
        },
    }
}

struct DigitalOcean {
    http: Http,
    api: Url,
    token: Secret,
}

#[derive(Deserialize)]
struct Region {
    slug: String,
    name: String,
    available: bool,
}

#[derive(Deserialize)]
struct Size {
    slug: String,
    available: bool,
    regions: Vec<String>,
    vcpus: u32,
    /// In MB.
    memory: u64,
    /// In GB.
    disk: u64,
    /// In US dollars.
    price_monthly: f64,
}

#[derive(Deserialize)]
struct Image {
    slug: Option<String>,
    distribution: String,
    name: String,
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
struct DropletAnswer {
    droplet: Droplet,
}

#[derive(Deserialize)]
struct Droplet {
    id: u64,
    name: String,
    status: String,
    networks: Networks,
}

#[derive(Deserialize)]
struct Networks {
    #[serde(default)]
    v4: Vec<Address>,
    #[serde(default)]
    v6: Vec<Address>,
}

#[derive(Deserialize)]
struct Address {
    ip_address: String,
    #[serde(rename = "type")]
    kind: String,
}

impl DigitalOcean {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        Ok(Self {
            http: Http::new("DigitalOcean", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            token: settings.need("api_token")?,
        })
    }

    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let url = join(&self.api, path.iter().copied())?;
        Ok(self.http.request(method, url).bearer_auth(self.token.expose()))
    }

    /// Reads all pages of the list that is called `name` in the answer.
    async fn list<T: DeserializeOwned>(
        &self,
        path: &[&str],
        name: &str,
        filter: &[(&str, &str)],
    ) -> Result<Vec<T>> {
        let mut all = Vec::new();
        for page in 1.. {
            let request = self
                .request(Method::GET, path)?
                .query(filter)
                .query(&[("page", page), ("per_page", 200)]);
            let mut answer: Value = self.http.json(request).await?;
            let items = serde_json::from_value::<Vec<T>>(answer[name].take())
                .map_err(|_| self.http.error("gave an answer that Podnest does not understand."))?;
            all.extend(items);
            self.http.check_shown(page, all.len())?;
            // The address in it is not followed, so the token only goes where it should.
            if answer["links"]["pages"]["next"].is_null() {
                break;
            }
        }
        Ok(all)
    }

    /// DigitalOcean refuses to save the same key twice, so an existing one is used again.
    async fn ssh_key(&self, public_key: &str) -> Result<u64> {
        // The third part is only a comment.
        let essence = |key: &str| key.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        let wanted = essence(public_key);
        let keys: Vec<SshKey> = self.list(&["account", "keys"], "ssh_keys", &[]).await?;
        if let Some(key) = keys.iter().find(|key| essence(&key.public_key) == wanted) {
            return Ok(key.id);
        }
        let end: String =
            wanted.chars().rev().filter(char::is_ascii_alphanumeric).take(8).collect();
        let body = json!({ "name": format!("podnest-{end}"), "public_key": public_key });
        let request = self.request(Method::POST, &["account", "keys"])?.json(&body);
        Ok(self.http.json::<SshKeyAnswer>(request).await?.ssh_key.id)
    }
}

impl From<Droplet> for CloudServer {
    fn from(droplet: Droplet) -> Self {
        let public = |addresses: Vec<Address>| {
            addresses.into_iter().find(|a| a.kind == "public").map(|a| a.ip_address)
        };
        Self {
            id: droplet.id.to_string(),
            name: droplet.name,
            state: match droplet.status.as_str() {
                "active" => CloudState::Running,
                "off" | "archive" => CloudState::Stopped,
                _ => CloudState::Starting,
            },
            ipv4: public(droplet.networks.v4),
            ipv6: public(droplet.networks.v6),
        }
    }
}

#[async_trait]
impl CloudProvider for DigitalOcean {
    async fn options(&self) -> Result<CloudOptions> {
        let regions: Vec<Region> = self.list(&["regions"], "regions", &[]).await?;
        let sizes: Vec<Size> = self.list(&["sizes"], "sizes", &[]).await?;
        let images: Vec<Image> =
            self.list(&["images"], "images", &[("type", "distribution")]).await?;
        let locations: Vec<Choice> = regions
            .into_iter()
            .filter(|region| region.available)
            .map(|region| Choice { id: region.slug, name: region.name })
            .collect();
        let sizes = sizes.into_iter().filter_map(|size| {
            // GPU Droplets need images of their own.
            if !size.available || size.slug.starts_with("gpu-") {
                return None;
            }
            let price = format!("{:.2} USD", size.price_monthly);
            let offers: Vec<_> = size
                .regions
                .into_iter()
                .filter(|region| locations.iter().any(|location| &location.id == region))
                .map(|location| Offer { location, monthly_price: Some(price.clone()) })
                .collect();
            (!offers.is_empty()).then(|| CloudSize {
                name: size.slug.clone(),
                id: size.slug,
                cpus: size.vcpus,
                memory_mb: size.memory,
                disk_gb: size.disk,
                arm: false,
                offers,
            })
        });
        let sizes = sizes.collect();
        let images = images
            .into_iter()
            .filter_map(|image| {
                let name = format!("{} {}", image.distribution, image.name);
                can_set_up(&name).then_some(Choice { id: image.slug?, name })
            })
            .collect();
        Ok(CloudOptions { locations, sizes, images })
    }

    async fn create(&self, server: &NewServer) -> Result<CloudServer> {
        // With a key, DigitalOcean sends no root password by email.
        let key = self.ssh_key(&server.ssh_public_key).await?;
        let mut body = json!({
            "name": server.name,
            "region": server.location,
            "size": server.size,
            "image": server.image,
            "ssh_keys": [key],
            "ipv6": true,
            "tags": ["podnest"],
        });
        if let Some(script) = &server.start_script {
            body["user_data"] = json!(script);
        }
        let request = self.request(Method::POST, &["droplets"])?.json(&body);
        Ok(self.http.json::<DropletAnswer>(request).await?.droplet.into())
    }

    async fn state(&self, id: &str) -> Result<CloudServer> {
        let request = self.request(Method::GET, &["droplets", id])?;
        match self.http.json::<DropletAnswer>(request).await {
            Err(Error::NotFound { .. }) => Err(Error::not_found("server at DigitalOcean")),
            answer => Ok(answer?.droplet.into()),
        }
    }

    async fn remove(&self, id: &str) -> Result<()> {
        match self.http.send(self.request(Method::DELETE, &["droplets", id])?).await {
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

    fn cloud(server: &MockServer) -> DigitalOcean {
        let settings = Settings::from([("api_token".into(), Secret::from("hunter2"))]);
        DigitalOcean::new(settings, &server.uri()).unwrap()
    }

    async fn on(server: &MockServer, name: &str, at: &str, status: u16, body: Value) {
        Mock::given(method(name))
            .and(path(at))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(server)
            .await;
    }

    async fn sent_to(server: &MockServer, at: &str) -> Vec<Value> {
        let requests = server.received_requests().await.unwrap();
        let posts = requests.iter().filter(|r| r.method.as_str() == "POST" && r.url.path() == at);
        posts.map(|r| serde_json::from_slice(&r.body).unwrap()).collect()
    }

    fn choice(id: &str, name: &str) -> Choice {
        Choice { id: id.into(), name: name.into() }
    }

    fn new_server() -> NewServer {
        NewServer {
            name: "web-1".into(),
            location: "fra1".into(),
            size: "s-1vcpu-1gb".into(),
            image: "ubuntu-24-04-x64".into(),
            ssh_public_key: KEY.into(),
            start_script: None,
        }
    }

    fn droplet(status: &str, v4: Value, v6: Value) -> Value {
        json!({ "droplet": { "id": 42, "name": "web-1", "status": status,
            "networks": { "v4": v4, "v6": v6 } } })
    }

    #[tokio::test]
    async fn digitalocean_works_against_a_stand_in() {
        let server = MockServer::start().await;
        on(&server, "GET", "/account/keys", 200, json!({ "ssh_keys": [], "links": {} })).await;
        on(&server, "POST", "/account/keys", 201, json!({ "ssh_key": { "id": 7 } })).await;
        on(&server, "POST", "/droplets", 202, droplet("new", json!([]), json!([]))).await;
        let script = NewServer { start_script: Some("#!/bin/sh\ntrue".into()), ..new_server() };
        let made = cloud(&server).create(&script).await.unwrap();
        assert_eq!(
            made,
            CloudServer {
                id: "42".into(),
                name: "web-1".into(),
                state: CloudState::Starting,
                ipv4: None,
                ipv6: None,
            }
        );
        assert_eq!(sent_to(&server, "/account/keys").await[0]["public_key"], KEY);
        let expected = json!({
            "name": "web-1", "region": "fra1", "size": "s-1vcpu-1gb", "image": "ubuntu-24-04-x64",
            "ssh_keys": [7], "ipv6": true, "tags": ["podnest"], "user_data": "#!/bin/sh\ntrue",
        });
        assert_eq!(sent_to(&server, "/droplets").await, [expected]);
    }

    #[tokio::test]
    async fn a_key_on_a_later_page_is_used_again() {
        let server = MockServer::start().await;
        let next = json!({ "pages": { "next": "https://elsewhere.test/v2/account/keys?page=2" } });
        for (page, links, key) in
            [(1, next, "ssh-rsa A x"), (2, json!({}), "ssh-ed25519 AAAAC3Nz renamed")]
        {
            let body = json!({ "ssh_keys": [{ "id": page, "public_key": key }], "links": links });
            Mock::given(method("GET"))
                .and(path("/account/keys"))
                .and(query_param("page", page.to_string()))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
        }
        on(&server, "POST", "/droplets", 202, droplet("new", json!([]), json!([]))).await;
        cloud(&server).create(&new_server()).await.unwrap();
        assert_eq!(sent_to(&server, "/droplets").await[0]["ssh_keys"], json!([2]));
        assert!(sent_to(&server, "/account/keys").await.is_empty());
    }

    #[tokio::test]
    async fn only_what_can_be_ordered_is_offered() {
        let server = MockServer::start().await;
        let regions = json!({ "links": {}, "regions": [
            { "slug": "fra1", "name": "Frankfurt 1", "available": true },
            { "slug": "nyc2", "name": "New York 2", "available": false },
        ]});
        on(&server, "GET", "/regions", 200, regions).await;
        let size = |slug: &str, available: bool, regions: Value| {
            json!({ "slug": slug, "available": available, "regions": regions, "vcpus": 1,
                "memory": 1024, "disk": 25, "price_monthly": 6.0 })
        };
        let sizes = json!({ "links": {}, "sizes": [
            size("s-1vcpu-1gb", true, json!(["fra1", "nyc2"])),
            size("s-old", false, json!(["fra1"])),
            size("s-nowhere", true, json!(["nyc2"])),
            size("gpu-h100x1-80gb", true, json!(["fra1"])),
        ]});
        on(&server, "GET", "/sizes", 200, sizes).await;
        let image = |slug: Value, distribution: &str, name: &str| {
            json!({ "slug": slug, "distribution": distribution, "name": name,
                "status": "available" })
        };
        let images = json!({ "links": {}, "images": [
            image(json!("ubuntu-24-04-x64"), "Ubuntu", "24.04 (LTS) x64"),
            image(json!("ubuntu-20-04-x64"), "Ubuntu", "20.04 (LTS) x64"),
            image(json!("debian-13-x64"), "Debian", "13 x64"),
            image(json!("debian-11-x64"), "Debian", "11 x64"),
            image(json!("fedora-43-x64"), "Fedora", "43 x64"),
            image(json!(null), "Debian", "13 x64"),
        ]});
        on(&server, "GET", "/images", 200, images).await;

        let options = cloud(&server).options().await.unwrap();
        assert_eq!(options.locations, [choice("fra1", "Frankfurt 1")]);
        assert_eq!(
            options.images,
            [
                choice("ubuntu-24-04-x64", "Ubuntu 24.04 (LTS) x64"),
                choice("debian-13-x64", "Debian 13 x64"),
            ]
        );
        assert_eq!(
            options.sizes,
            [CloudSize {
                id: "s-1vcpu-1gb".into(),
                name: "s-1vcpu-1gb".into(),
                cpus: 1,
                memory_mb: 1024,
                disk_gb: 25,
                arm: false,
                offers: vec![Offer {
                    location: "fra1".into(),
                    monthly_price: Some("6.00 USD".into()),
                }],
            }]
        );
    }

    #[tokio::test]
    async fn a_server_can_be_followed_and_removed() {
        let server = MockServer::start().await;
        let v4 = json!([
            { "ip_address": "10.0.0.2", "type": "private" },
            { "ip_address": "203.0.113.10", "type": "public" },
        ]);
        let v6 = json!([{ "ip_address": "2001:db8::1", "type": "public" }]);
        on(&server, "GET", "/droplets/42", 200, droplet("active", v4, v6)).await;
        on(&server, "DELETE", "/droplets/42", 204, json!(null)).await;
        let gone = json!({ "id": "not_found", "message": "not found" });
        on(&server, "GET", "/droplets/43", 404, gone.clone()).await;
        on(&server, "DELETE", "/droplets/43", 404, gone).await;
        let cloud = cloud(&server);
        let state = cloud.state("42").await.unwrap();
        assert_eq!(state.state, CloudState::Running);
        assert_eq!(state.ipv4.as_deref(), Some("203.0.113.10"));
        assert_eq!(state.ipv6.as_deref(), Some("2001:db8::1"));
        cloud.remove("42").await.unwrap();
        cloud.remove("43").await.unwrap();
        assert_eq!(cloud.state("43").await.unwrap_err().code(), "not_found");
    }

    #[tokio::test]
    async fn digitalocean_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = cloud(&server).options().await.unwrap_err();
        assert!(error.public_message().contains("DigitalOcean"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
