//! Hostinger VPS, through its API: <https://developers.hostinger.com>
//!
//! Hostinger differs from the other clouds in two ways. A server is bought for a month, not rented
//! by the hour. And the API cannot delete one: `remove` can only turn its renewal off.

use std::time::Duration;

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde::{Deserialize, Deserializer, de::Error as _};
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
        id: "hostinger",
        name: "Hostinger",
        label: Label::Experimental,
        fields: &[Field::secret(
            "api_token",
            "API token",
            "Create one in hPanel under Account, API. Your account also needs a saved payment \
             method. Each server is bought for a month and renews until you stop it.",
        )],
        open: |settings| {
            Ok(Box::new(Hostinger::new(settings, "https://developers.hostinger.com")?))
        },
    }
}

/// A hostname needs a dot. No public address ends like this.
const DOMAIN: &str = ".podnest.internal";

/// Ends every error that may have left an order behind.
const LOOK_FIRST: &str = "Look in hPanel before you order again.";

struct Hostinger {
    http: Http,
    api: Url,
    token: Secret,
    /// Paying and setting up can take longer than other requests.
    order_timeout: Duration,
}

#[derive(Deserialize)]
struct DataCenter {
    id: u64,
    city: String,
    /// A two letter country code.
    location: String,
}

#[derive(Deserialize)]
struct Item {
    id: String,
    name: String,
    metadata: Option<Value>,
    prices: Vec<Price>,
}

#[derive(Deserialize)]
struct Price {
    id: String,
    currency: String,
    /// In cents, what each renewal costs. The first period is often cheaper.
    price: u64,
    period: u32,
    period_unit: String,
}

#[derive(Deserialize)]
struct Template {
    id: u64,
    name: String,
}

#[derive(Deserialize)]
struct Script {
    id: u64,
    #[serde(default)]
    content: String,
}

#[derive(Deserialize)]
struct Scripts {
    data: Vec<Script>,
    meta: Page,
}

#[derive(Deserialize)]
struct Page {
    per_page: u64,
    total: u64,
}

#[derive(Deserialize)]
struct Bought {
    virtual_machine: Machine,
}

#[derive(Deserialize)]
struct Machine {
    id: u64,
    #[serde(default, deserialize_with = "nullable")]
    hostname: String,
    state: String,
    subscription_id: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    ipv4: Vec<Address>,
    #[serde(default, deserialize_with = "nullable")]
    ipv6: Vec<Address>,
}

#[derive(Deserialize)]
struct Address {
    address: String,
}

/// Reads `null` like a missing value.
fn nullable<'de, D, T>(from: D) -> std::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(from).map_err(D::Error::custom)?.unwrap_or_default())
}

/// The catalog writes numbers both as `2` and as `"2"`.
fn number(metadata: &Value, name: &str) -> Option<u64> {
    let value = &metadata[name];
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

impl Hostinger {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        Ok(Self {
            http: Http::new("Hostinger", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            token: settings.need("api_token")?,
            order_timeout: Duration::from_secs(120),
        })
    }

    /// `path` starts after `/api`, such as `vps/v1/templates`.
    fn request(&self, method: Method, path: &str) -> Result<RequestBuilder> {
        let url = join(&self.api, std::iter::once("api").chain(path.split('/')))?;
        Ok(self.http.request(method, url).bearer_auth(self.token.expose()))
    }

    /// The post-install script with this content. It is saved first if it is not there yet.
    async fn script(&self, content: &str) -> Result<u64> {
        const PATH: &str = "vps/v1/post-install-scripts";
        for page in 1.. {
            let request = self.request(Method::GET, PATH)?.query(&[("page", page)]);
            let answer: Scripts = self.http.json(request).await?;
            if let Some(script) = answer.data.iter().find(|script| script.content == content) {
                return Ok(script.id);
            }
            if answer.data.is_empty() || page * answer.meta.per_page >= answer.meta.total {
                break;
            }
        }
        let body = json!({ "name": "podnest", "content": content });
        let request = self.request(Method::POST, PATH)?.json(&body);
        Ok(self.http.json::<Script>(request).await?.id)
    }

    /// Sends the order, once. It costs money, so unless Hostinger clearly refused it, every error
    /// tells the person to look whether it worked before they try again.
    async fn order(&self, body: &Value) -> Result<CloudServer> {
        let unclear = |text: &str| self.http.error(&format!("{text} {LOOK_FIRST}"));
        let request = self
            .request(Method::POST, "vps/v1/virtual-machines")?
            .timeout(self.order_timeout)
            .json(body);
        // Not `Http::send`, because its errors do not keep the status apart.
        let answer = request.send().await.map_err(|error| {
            if error.is_timeout() {
                unclear("did not answer the order in time.")
            } else {
                unclear("could not be asked, or its answer was cut off.")
            }
        })?;
        let status = answer.status();
        if status == StatusCode::ACCEPTED {
            return Err(unclear("is still processing the payment, so the server is not set up."));
        }
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            let message = "Hostinger refused the sign-in details. Check that they are right and \
                           allow this.";
            return Err(Error::invalid("connection", message));
        }
        if matches!(status, StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY) {
            let answer: Value = answer.json().await.unwrap_or_default();
            let words = answer["message"].as_str().unwrap_or_default();
            let words = words.replace(self.token.expose(), "***");
            let words: String = words.chars().take(300).collect();
            return Err(self.http.answered(status, &words));
        }
        if !status.is_success() {
            return Err(unclear(&format!("answered with the error {}.", status.as_u16())));
        }
        let bought: Bought = answer.json().await.map_err(|_| unclear("gave an unclear answer."))?;
        Ok(bought.virtual_machine.into())
    }

    async fn machine(&self, id: &str) -> Result<Machine> {
        // `request` splits at `/`, so an id must not have one.
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::not_found("server at Hostinger"));
        }
        let path = format!("vps/v1/virtual-machines/{id}");
        let request = self.request(Method::GET, &path)?;
        match self.http.json::<Machine>(request).await {
            Ok(machine) if machine.state != "destroyed" => Ok(machine),
            Ok(_) | Err(Error::NotFound { .. }) => Err(Error::not_found("server at Hostinger")),
            Err(error) => Err(error),
        }
    }
}

impl From<Machine> for CloudServer {
    fn from(machine: Machine) -> Self {
        let first = |addresses: Vec<Address>| addresses.into_iter().next().map(|a| a.address);
        let name = machine.hostname.strip_suffix(DOMAIN).unwrap_or(&machine.hostname).to_owned();
        Self {
            id: machine.id.to_string(),
            name,
            state: match machine.state.as_str() {
                "running" => CloudState::Running,
                // `initial` means that it waits to be set up, which Podnest does not do later.
                "initial" | "error" | "stopped" | "stopping" | "suspended" | "suspending"
                | "destroying" => CloudState::Stopped,
                _ => CloudState::Starting,
            },
            ipv4: first(machine.ipv4),
            ipv6: first(machine.ipv6),
        }
    }
}

#[async_trait]
impl CloudProvider for Hostinger {
    async fn options(&self) -> Result<CloudOptions> {
        let request = self.request(Method::GET, "vps/v1/data-centers")?;
        let centers: Vec<DataCenter> = self.http.json(request).await?;
        let request = self.request(Method::GET, "billing/v1/catalog")?;
        let items: Vec<Item> = self.http.json(request.query(&[("category", "VPS")])).await?;
        let request = self.request(Method::GET, "vps/v1/templates")?;
        let templates: Vec<Template> = self.http.json(request).await?;

        let locations: Vec<Choice> = centers
            .into_iter()
            .map(|c| Choice {
                id: c.id.to_string(),
                name: format!("{}, {}", c.city, c.location.to_uppercase()),
            })
            .collect();
        let sizes = items.into_iter().filter_map(|item| {
            // The catalog also has plans for game servers.
            if !item.id.starts_with("hostingercom-vps-kvm") {
                return None;
            }
            // Only by the month: a longer term is paid all at once.
            let price =
                item.prices.into_iter().find(|p| p.period == 1 && p.period_unit == "month")?;
            let metadata = item.metadata?;
            let monthly =
                format!("{}.{:02} {}", price.price / 100, price.price % 100, price.currency);
            Some(CloudSize {
                id: price.id,
                name: item.name,
                cpus: number(&metadata, "cpus")?.try_into().ok()?,
                memory_mb: number(&metadata, "memory")?,
                disk_gb: number(&metadata, "disk_space")? / 1024,
                arm: false,
                offers: locations
                    .iter()
                    .map(|l| Offer { location: l.id.clone(), monthly_price: Some(monthly.clone()) })
                    .collect(),
            })
        });
        let sizes = sizes.collect();
        let images = templates
            .into_iter()
            .filter(|template| {
                let name = &template.name;
                // Not the ones that bring a control panel or an app along.
                can_set_up(name) && !name.contains(" with ")
            })
            .map(|template| Choice { id: template.id.to_string(), name: template.name })
            .collect();
        Ok(CloudOptions { locations, sizes, images })
    }

    /// Buys the server with the account's default payment method.
    async fn create(&self, server: &NewServer) -> Result<CloudServer> {
        let pick = |field: &str, value: &str| {
            value.parse::<u64>().map_err(|_| Error::invalid(field, "Choose one from the list."))
        };
        let mut setup = json!({
            "data_center_id": pick("location", &server.location)?,
            "template_id": pick("image", &server.image)?,
            "hostname": format!("{}{DOMAIN}", server.name),
            "ssh_keys": [server.ssh_public_key],
        });
        if let Some(script) = &server.start_script {
            // It is run as a program, so cloud-init settings would do nothing.
            if !script.starts_with("#!") {
                let message = "Hostinger only runs scripts that start with #!, not cloud-init.";
                return Err(Error::invalid("start_script", message));
            }
            setup["post_install_script_id"] = json!(self.script(script).await?);
        }
        self.order(&json!({ "item_id": server.size, "setup": setup })).await
    }

    async fn state(&self, id: &str) -> Result<CloudServer> {
        Ok(self.machine(id).await?.into())
    }

    /// Hostinger cannot delete a server. This turns its renewal off and returns an error that says
    /// so, until the paid time is over and the server is gone.
    async fn remove(&self, id: &str) -> Result<()> {
        let machine = match self.machine(id).await {
            Err(Error::NotFound { .. }) => return Ok(()),
            answer => answer?,
        };
        let Some(subscription) = machine.subscription_id.filter(|id| !id.contains('/')) else {
            return Err(self.http.error("cannot delete a server. Cancel it in hPanel."));
        };
        let path = format!("billing/v1/subscriptions/{subscription}/auto-renewal/disable");
        self.http.send(self.request(Method::DELETE, &path)?).await?;
        Err(self.http.error(
            "cannot delete a server. Its automatic renewal is now off, so you are not charged \
             again. It keeps running until the paid time is over.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    const KEY: &str = "ssh-ed25519 AAAAC3Nz podnest";

    fn cloud(server: &MockServer) -> Hostinger {
        let settings = Settings::from([("api_token".into(), Secret::from("hunter2"))]);
        Hostinger::new(settings, &server.uri()).unwrap()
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

    const VMS: &str = "/api/vps/v1/virtual-machines";
    const SCRIPTS: &str = "/api/vps/v1/post-install-scripts";

    fn new_server() -> NewServer {
        NewServer {
            name: "web-1".into(),
            location: "19".into(),
            size: "hostingercom-vps-kvm2-usd-1m".into(),
            image: "1130".into(),
            ssh_public_key: KEY.into(),
            start_script: None,
        }
    }

    fn machine(state: &str) -> Value {
        json!({ "id": 42, "hostname": "web-1.podnest.internal", "state": state,
            "subscription_id": "sub1",
            "ipv4": [{ "id": 1, "address": "203.0.113.10" }], "ipv6": null })
    }

    fn scripts(data: Value) -> Value {
        json!({ "data": data, "meta": { "current_page": 1, "per_page": 15, "total": 1 } })
    }

    #[tokio::test]
    async fn hostinger_works_against_a_stand_in() {
        let server = MockServer::start().await;
        on(&server, "GET", SCRIPTS, 200, scripts(json!([]))).await;
        on(&server, "POST", SCRIPTS, 200, json!({ "id": 5 })).await;
        let bought = json!({ "order": { "id": 1 }, "virtual_machine": machine("creating") });
        on(&server, "POST", VMS, 200, bought).await;
        let script = NewServer { start_script: Some("#!/bin/sh\ntrue".into()), ..new_server() };
        let made = cloud(&server).create(&script).await.unwrap();
        assert_eq!(
            made,
            CloudServer {
                id: "42".into(),
                name: "web-1".into(),
                state: CloudState::Starting,
                ipv4: Some("203.0.113.10".into()),
                ipv6: None,
            }
        );
        assert_eq!(sent_to(&server, SCRIPTS).await[0]["content"], "#!/bin/sh\ntrue");
        let expected = json!({
            "item_id": "hostingercom-vps-kvm2-usd-1m",
            "setup": {
                "data_center_id": 19, "template_id": 1130, "hostname": "web-1.podnest.internal",
                "ssh_keys": [KEY], "post_install_script_id": 5,
            },
        });
        assert_eq!(sent_to(&server, VMS).await, [expected]);
    }

    #[tokio::test]
    async fn a_script_that_is_already_there_is_used_again() {
        let server = MockServer::start().await;
        let there = json!([{ "id": 9, "name": "x", "content": "#!/bin/sh\ntrue" }]);
        on(&server, "GET", SCRIPTS, 200, scripts(there)).await;
        on(&server, "POST", VMS, 200, json!({ "virtual_machine": machine("creating") })).await;
        let script = NewServer { start_script: Some("#!/bin/sh\ntrue".into()), ..new_server() };
        cloud(&server).create(&script).await.unwrap();
        assert_eq!(sent_to(&server, VMS).await[0]["setup"]["post_install_script_id"], 9);
        assert!(sent_to(&server, SCRIPTS).await.is_empty());
    }

    #[tokio::test]
    async fn what_cannot_work_is_refused_before_anything_is_bought() {
        let server = MockServer::start().await;
        for (field, wrong) in [
            ("location", NewServer { location: "x".into(), ..new_server() }),
            ("image", NewServer { image: "x".into(), ..new_server() }),
            (
                "start_script",
                NewServer { start_script: Some("#cloud-config\n".into()), ..new_server() },
            ),
        ] {
            let error = cloud(&server).create(&wrong).await.unwrap_err();
            assert!(matches!(&error, Error::Invalid { field: f, .. } if f == field), "{error}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_payment_that_is_not_through_yet_is_explained() {
        let server = MockServer::start().await;
        on(&server, "POST", VMS, 202, json!({ "order": { "id": 1 } })).await;
        let error = cloud(&server).create(&new_server()).await.unwrap_err();
        assert!(error.public_message().contains(LOOK_FIRST), "{error}");
    }

    #[tokio::test]
    async fn a_slow_answer_to_an_order_warns_and_does_not_order_twice() {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(200).set_delay(Duration::from_secs(5));
        Mock::given(path(VMS)).respond_with(answer).mount(&server).await;
        let mut cloud = cloud(&server);
        cloud.order_timeout = Duration::from_millis(200);
        let error = cloud.create(&new_server()).await.unwrap_err();
        assert!(error.public_message().contains(LOOK_FIRST), "{error}");
        assert_eq!(sent_to(&server, VMS).await.len(), 1);
    }

    #[tokio::test]
    async fn only_a_clear_refusal_of_an_order_goes_without_the_warning() {
        for (status, clear) in [
            (400, true),
            (401, true),
            (403, true),
            (422, true),
            (202, false),
            (404, false),
            (409, false),
            (429, false),
            (500, false),
            (502, false),
            (302, false),
            (200, false),
        ] {
            let server = MockServer::start().await;
            on(&server, "POST", VMS, status, json!({ "message": "bad hunter2" })).await;
            let error = cloud(&server).create(&new_server()).await.unwrap_err();
            let message = error.public_message();
            assert!(message.contains("Hostinger"), "{status}: {message}");
            assert_eq!(message.contains(LOOK_FIRST), !clear, "{status}: {message}");
            assert!(!format!("{error:?}").contains("hunter2"), "{status}: {error:?}");
        }
    }

    #[tokio::test]
    async fn only_what_can_be_ordered_is_offered() {
        let server = MockServer::start().await;
        let centers = json!([{ "id": 19, "name": "fra", "city": "Frankfurt", "location": "de" }]);
        on(&server, "GET", "/api/vps/v1/data-centers", 200, centers).await;
        let price = |id: &str, period: u32, unit: &str| {
            json!({ "id": id, "currency": "USD", "price": 1799, "first_period_price": 899,
                "period": period, "period_unit": unit })
        };
        let catalog = json!([
            { "id": "hostingercom-vps-kvm2", "name": "KVM 2",
              "metadata": { "cpus": "2", "memory": "8192", "disk_space": 102400 },
              "prices": [price("kvm2-1y", 1, "year"), price("kvm2-1m", 1, "month")] },
            { "id": "hostingercom-vps-game-panel-1", "name": "Game Panel 1",
              "metadata": { "cpus": "1", "memory": "4096", "disk_space": "51200" },
              "prices": [price("game-1m", 1, "month")] },
        ]);
        Mock::given(path("/api/billing/v1/catalog"))
            .and(query_param("category", "VPS"))
            .respond_with(ResponseTemplate::new(200).set_body_json(catalog))
            .mount(&server)
            .await;
        let templates = json!([
            { "id": 1130, "name": "Ubuntu 24.04 LTS" },
            { "id": 1131, "name": "Ubuntu 24.04 with Docker" },
            { "id": 1132, "name": "Debian 13" },
            { "id": 1133, "name": "Debian 11" },
            { "id": 1134, "name": "Ubuntu 20.04 LTS" },
            { "id": 1000, "name": "AlmaLinux 9" },
        ]);
        on(&server, "GET", "/api/vps/v1/templates", 200, templates).await;

        let options = cloud(&server).options().await.unwrap();
        assert_eq!(options.locations, [choice("19", "Frankfurt, DE")]);
        assert_eq!(
            options.images,
            [choice("1130", "Ubuntu 24.04 LTS"), choice("1132", "Debian 13")]
        );
        assert_eq!(
            options.sizes,
            [CloudSize {
                id: "kvm2-1m".into(),
                name: "KVM 2".into(),
                cpus: 2,
                memory_mb: 8192,
                disk_gb: 100,
                arm: false,
                offers: vec![Offer {
                    location: "19".into(),
                    monthly_price: Some("17.99 USD".into()),
                }],
            }]
        );
    }

    #[tokio::test]
    async fn a_server_can_be_followed() {
        let server = MockServer::start().await;
        for (id, state) in [(1, "running"), (2, "stopped"), (3, "destroyed")] {
            on(&server, "GET", &format!("{VMS}/{id}"), 200, machine(state)).await;
        }
        let cloud = cloud(&server);
        assert_eq!(cloud.state("1").await.unwrap().state, CloudState::Running);
        assert_eq!(cloud.state("2").await.unwrap().state, CloudState::Stopped);
        assert_eq!(cloud.state("3").await.unwrap_err().code(), "not_found");
    }

    #[tokio::test]
    async fn removing_stops_the_renewal_and_says_the_server_still_runs() {
        let server = MockServer::start().await;
        on(&server, "GET", &format!("{VMS}/42"), 200, machine("running")).await;
        let off = "/api/billing/v1/subscriptions/sub1/auto-renewal/disable";
        on(&server, "DELETE", off, 200, json!({ "id": "sub1" })).await;
        let error = cloud(&server).remove("42").await.unwrap_err();
        assert!(error.public_message().contains("keeps running"), "{error}");
        let requests = server.received_requests().await.unwrap();
        assert!(requests.iter().any(|r| r.url.path() == off));
    }

    #[tokio::test]
    async fn removing_a_server_that_is_gone_is_fine() {
        let server = MockServer::start().await;
        on(&server, "GET", &format!("{VMS}/1"), 404, json!({ "message": "no" })).await;
        on(&server, "GET", &format!("{VMS}/2"), 200, machine("destroyed")).await;
        cloud(&server).remove("1").await.unwrap();
        cloud(&server).remove("2").await.unwrap();
    }

    #[tokio::test]
    async fn hostinger_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = cloud(&server).options().await.unwrap_err();
        assert!(error.public_message().contains("Hostinger"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
