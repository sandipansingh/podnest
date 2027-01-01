//! Vultr Cloud Compute, through API v2: <https://www.vultr.com/api/>

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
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
        id: "vultr",
        name: "Vultr",
        label: Label::Experimental,
        fields: &[Field::secret(
            "api_token",
            "API key",
            "Turn the API on at my.vultr.com under Account, API, and copy the key. Allow the \
             address of your Podnest server in the same place.",
        )],
        open: |settings| Ok(Box::new(Vultr::new(settings, "https://api.vultr.com/v2")?)),
    }
}

struct Vultr {
    http: Http,
    api: Url,
    token: Secret,
}

#[derive(Deserialize)]
struct Region {
    id: String,
    city: String,
    country: String,
}

#[derive(Deserialize)]
struct Plan {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    vcpu_count: u32,
    /// In MB.
    ram: u64,
    /// In GB.
    disk: u64,
    /// In US dollars.
    monthly_cost: f64,
    locations: Vec<String>,
}

#[derive(Deserialize)]
struct Os {
    id: u64,
    name: String,
}

#[derive(Deserialize)]
struct SshKey {
    id: String,
    #[serde(default)]
    ssh_key: String,
}

#[derive(Deserialize)]
struct SshKeyAnswer {
    ssh_key: SshKey,
}

#[derive(Deserialize)]
struct InstanceAnswer {
    instance: Instance,
}

#[derive(Deserialize)]
struct Instance {
    id: String,
    #[serde(default)]
    label: String,
    status: String,
    #[serde(default)]
    power_status: String,
    #[serde(default)]
    server_status: String,
    #[serde(default)]
    main_ip: String,
    #[serde(default)]
    v6_main_ip: String,
}

impl Vultr {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        Ok(Self {
            http: Http::new("Vultr", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            token: settings.need("api_token")?,
        })
    }

    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let url = join(&self.api, path.iter().copied())?;
        Ok(self.http.request(method, url).bearer_auth(self.token.expose()))
    }

    /// Reads all pages of the list that is called `name` in the answer.
    async fn list<T: DeserializeOwned>(&self, path: &str, name: &str) -> Result<Vec<T>> {
        let (mut all, mut pages) = (Vec::new(), 0);
        let mut cursor = String::new();
        loop {
            let mut request = self.request(Method::GET, &[path])?.query(&[("per_page", 500)]);
            if !cursor.is_empty() {
                request = request.query(&[("cursor", &cursor)]);
            }
            let mut answer: Value = self.http.json(request).await?;
            let items = serde_json::from_value::<Vec<T>>(answer[name].take())
                .map_err(|_| self.http.error("gave an answer that Podnest does not understand."))?;
            all.extend(items);
            pages += 1;
            self.http.check_shown(pages, all.len())?;
            match answer["meta"]["links"]["next"].as_str() {
                Some(next) if !next.is_empty() => cursor = next.to_owned(),
                _ => return Ok(all),
            }
        }
    }

    /// A key that is already there is used again, so that they do not pile up.
    async fn ssh_key(&self, public_key: &str) -> Result<String> {
        // The third part is only a comment.
        let essence = |key: &str| key.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        let wanted = essence(public_key);
        let keys: Vec<SshKey> = self.list("ssh-keys", "ssh_keys").await?;
        if let Some(key) = keys.into_iter().find(|key| essence(&key.ssh_key) == wanted) {
            return Ok(key.id);
        }
        let end: String =
            wanted.chars().rev().filter(char::is_ascii_alphanumeric).take(8).collect();
        let body = json!({ "name": format!("podnest-{end}"), "ssh_key": public_key });
        let request = self.request(Method::POST, &["ssh-keys"])?.json(&body);
        Ok(self.http.json::<SshKeyAnswer>(request).await?.ssh_key.id)
    }
}

impl From<Instance> for CloudServer {
    fn from(instance: Instance) -> Self {
        let address = |ip: String| (!ip.is_empty() && ip != "0.0.0.0").then_some(ip);
        // A new instance already says that its power is on, so all three are needed.
        let state = match (
            instance.status.as_str(),
            instance.power_status.as_str(),
            instance.server_status.as_str(),
        ) {
            ("suspended", ..) | ("active", "stopped", _) => CloudState::Stopped,
            ("active", "running", "ok") => CloudState::Running,
            _ => CloudState::Starting,
        };
        Self {
            id: instance.id,
            name: instance.label,
            state,
            ipv4: address(instance.main_ip),
            ipv6: address(instance.v6_main_ip),
        }
    }
}

#[async_trait]
impl CloudProvider for Vultr {
    async fn options(&self) -> Result<CloudOptions> {
        let regions: Vec<Region> = self.list("regions", "regions").await?;
        let plans: Vec<Plan> = self.list("plans", "plans").await?;
        let images: Vec<Os> = self.list("os", "os").await?;
        let sizes = plans.into_iter().filter_map(|plan| {
            // GPU plans need images of their own, and plans without a disk need block storage.
            if plan.kind == "vcg" || plan.disk == 0 || plan.locations.is_empty() {
                return None;
            }
            let price = format!("{:.2} USD", plan.monthly_cost);
            Some(CloudSize {
                name: plan.id.clone(),
                id: plan.id,
                cpus: plan.vcpu_count,
                memory_mb: plan.ram,
                disk_gb: plan.disk,
                arm: false,
                offers: plan
                    .locations
                    .into_iter()
                    .map(|location| Offer { location, monthly_price: Some(price.clone()) })
                    .collect(),
            })
        });
        Ok(CloudOptions {
            locations: regions
                .into_iter()
                .map(|r| Choice { id: r.id, name: format!("{}, {}", r.city, r.country) })
                .collect(),
            sizes: sizes.collect(),
            images: images
                .into_iter()
                .filter(|os| can_set_up(&os.name))
                .map(|os| Choice { id: os.id.to_string(), name: os.name })
                .collect(),
        })
    }

    async fn create(&self, server: &NewServer) -> Result<CloudServer> {
        let os: u64 = server
            .image
            .parse()
            .map_err(|_| Error::invalid("image", "Choose an image from the list."))?;
        let key = self.ssh_key(&server.ssh_public_key).await?;
        let mut body = json!({
            "region": server.location,
            "plan": server.size,
            "os_id": os,
            "label": server.name,
            "hostname": server.name,
            "sshkey_id": [key],
            "enable_ipv6": true,
            "tags": ["podnest"],
        });
        if let Some(script) = &server.start_script {
            body["user_data"] = json!(STANDARD.encode(script));
        }
        let request = self.request(Method::POST, &["instances"])?.json(&body);
        Ok(self.http.json::<InstanceAnswer>(request).await?.instance.into())
    }

    async fn state(&self, id: &str) -> Result<CloudServer> {
        let request = self.request(Method::GET, &["instances", id])?;
        match self.http.json::<InstanceAnswer>(request).await {
            Err(Error::NotFound { .. }) => Err(Error::not_found("server at Vultr")),
            answer => Ok(answer?.instance.into()),
        }
    }

    async fn remove(&self, id: &str) -> Result<()> {
        match self.http.send(self.request(Method::DELETE, &["instances", id])?).await {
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

    fn cloud(server: &MockServer) -> Vultr {
        let settings = Settings::from([("api_token".into(), Secret::from("hunter2"))]);
        Vultr::new(settings, &server.uri()).unwrap()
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
            location: "fra".into(),
            size: "vc2-1c-1gb".into(),
            image: "2284".into(),
            ssh_public_key: KEY.into(),
            start_script: None,
        }
    }

    fn instance(status: &str, power: &str, health: &str, v4: &str, v6: &str) -> Value {
        json!({ "instance": { "id": "4f0f", "label": "web-1", "status": status,
            "power_status": power, "server_status": health, "main_ip": v4, "v6_main_ip": v6 } })
    }

    fn pending() -> Value {
        instance("pending", "running", "none", "0.0.0.0", "")
    }

    fn page(name: &str, items: Value, next: &str) -> Value {
        json!({ name: items, "meta": { "total": 1, "links": { "next": next, "prev": "" } } })
    }

    #[tokio::test]
    async fn vultr_works_against_a_stand_in() {
        let server = MockServer::start().await;
        on(&server, "GET", "/ssh-keys", 200, page("ssh_keys", json!([]), "")).await;
        on(&server, "POST", "/ssh-keys", 201, json!({ "ssh_key": { "id": "k7" } })).await;
        on(&server, "POST", "/instances", 202, pending()).await;
        let script = NewServer { start_script: Some("#!/bin/sh\ntrue".into()), ..new_server() };
        let made = cloud(&server).create(&script).await.unwrap();
        assert_eq!(
            made,
            CloudServer {
                id: "4f0f".into(),
                name: "web-1".into(),
                state: CloudState::Starting,
                ipv4: None,
                ipv6: None,
            }
        );
        assert_eq!(sent_to(&server, "/ssh-keys").await[0]["ssh_key"], KEY);
        let expected = json!({
            "region": "fra", "plan": "vc2-1c-1gb", "os_id": 2284, "label": "web-1",
            "hostname": "web-1", "sshkey_id": ["k7"], "enable_ipv6": true, "tags": ["podnest"],
            // "#!/bin/sh\ntrue"
            "user_data": "IyEvYmluL3NoCnRydWU=",
        });
        assert_eq!(sent_to(&server, "/instances").await, [expected]);
    }

    #[tokio::test]
    async fn a_key_on_a_later_page_is_used_again() {
        let server = MockServer::start().await;
        let other = json!([{ "id": "k1", "ssh_key": "ssh-rsa A x" }]);
        let ours = json!([{ "id": "k2", "ssh_key": "ssh-ed25519 AAAAC3Nz renamed" }]);
        Mock::given(path("/ssh-keys"))
            .and(query_param("cursor", "abc"))
            .respond_with(ResponseTemplate::new(200).set_body_json(page("ssh_keys", ours, "")))
            .mount(&server)
            .await;
        Mock::given(path("/ssh-keys"))
            .and(query_param_is_missing("cursor"))
            .respond_with(ResponseTemplate::new(200).set_body_json(page("ssh_keys", other, "abc")))
            .mount(&server)
            .await;
        on(&server, "POST", "/instances", 202, pending()).await;
        cloud(&server).create(&new_server()).await.unwrap();
        assert_eq!(sent_to(&server, "/instances").await[0]["sshkey_id"], json!(["k2"]));
    }

    #[tokio::test]
    async fn an_image_that_is_not_a_number_orders_nothing() {
        let server = MockServer::start().await;
        let wrong = NewServer { image: "ubuntu".into(), ..new_server() };
        let error = cloud(&server).create(&wrong).await.unwrap_err();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "image"), "{error}");
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn only_what_can_be_ordered_is_offered() {
        let server = MockServer::start().await;
        let regions = json!([{ "id": "fra", "city": "Frankfurt", "country": "DE" }]);
        on(&server, "GET", "/regions", 200, page("regions", regions, "")).await;
        let plan = |id: &str, kind: &str, disk: u32, locations: Value| {
            json!({ "id": id, "type": kind, "vcpu_count": 1, "ram": 1024, "disk": disk,
                "monthly_cost": 5, "locations": locations })
        };
        let plans = json!([
            plan("vc2-1c-1gb", "vc2", 25, json!(["fra"])),
            plan("vc2-sold-out", "vc2", 25, json!([])),
            plan("vcg-a16", "vcg", 80, json!(["fra"])),
            plan("vx1-no-disk", "vx1", 0, json!(["fra"])),
        ]);
        on(&server, "GET", "/plans", 200, page("plans", plans, "")).await;
        let os = json!([
            { "id": 2284, "name": "Ubuntu 24.04 LTS x64", "family": "ubuntu" },
            { "id": 1743, "name": "Ubuntu 20.04 LTS x64", "family": "ubuntu" },
            { "id": 2625, "name": "Debian 13 x64 (trixie)", "family": "debian" },
            { "id": 477, "name": "Debian 11 x64 (bullseye)", "family": "debian" },
            { "id": 2076, "name": "Alpine Linux x64", "family": "alpinelinux" },
        ]);
        on(&server, "GET", "/os", 200, page("os", os, "")).await;

        let options = cloud(&server).options().await.unwrap();
        assert_eq!(options.locations, [choice("fra", "Frankfurt, DE")]);
        assert_eq!(
            options.images,
            [choice("2284", "Ubuntu 24.04 LTS x64"), choice("2625", "Debian 13 x64 (trixie)")]
        );
        assert_eq!(
            options.sizes,
            [CloudSize {
                id: "vc2-1c-1gb".into(),
                name: "vc2-1c-1gb".into(),
                cpus: 1,
                memory_mb: 1024,
                disk_gb: 25,
                arm: false,
                offers: vec![Offer {
                    location: "fra".into(),
                    monthly_price: Some("5.00 USD".into()),
                }],
            }]
        );
    }

    #[tokio::test]
    async fn a_server_can_be_followed_and_removed() {
        let server = MockServer::start().await;
        let ready = instance("active", "running", "ok", "203.0.113.10", "2001:db8::1");
        on(&server, "GET", "/instances/a", 200, ready).await;
        let booting = instance("active", "running", "installingbooting", "203.0.113.10", "");
        on(&server, "GET", "/instances/b", 200, booting).await;
        let off = instance("active", "stopped", "ok", "203.0.113.10", "");
        on(&server, "GET", "/instances/c", 200, off).await;
        on(&server, "DELETE", "/instances/a", 204, json!(null)).await;
        let gone = json!({ "error": "instance not found", "status": 404 });
        on(&server, "GET", "/instances/z", 404, gone.clone()).await;
        on(&server, "DELETE", "/instances/z", 404, gone).await;
        let cloud = cloud(&server);
        let state = cloud.state("a").await.unwrap();
        assert_eq!(state.state, CloudState::Running);
        assert_eq!(state.ipv6.as_deref(), Some("2001:db8::1"));
        assert_eq!(cloud.state("b").await.unwrap().state, CloudState::Starting);
        assert_eq!(cloud.state("c").await.unwrap().state, CloudState::Stopped);
        cloud.remove("a").await.unwrap();
        cloud.remove("z").await.unwrap();
        assert_eq!(cloud.state("z").await.unwrap_err().code(), "not_found");
    }

    #[tokio::test]
    async fn vultr_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = cloud(&server).options().await.unwrap_err();
        assert!(error.public_message().contains("Vultr"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
