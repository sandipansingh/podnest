//! Podnest's HTTP API. The dashboard, the CLI, the MCP server and scripts all use it.
//!
//! Every area has a folder in `src/routes/` with a function `routes()`, which `build.rs` finds by
//! itself. Routes can only be added through [`Routes`], so that a test can check that every change
//! goes through `podnest_actions`. `src/routes/projects` is the example to follow.

pub mod answer;
pub mod engine_client;
pub mod guard;
pub mod later;
pub mod list;
pub mod places;
/// The routes of every area.
pub mod routes {
    include!(concat!(env!("OUT_DIR"), "/areas.rs"));
}
pub mod state;

use axum::{Router, middleware, routing::get};
use podnest_actions::{Action, Cx};
use podnest_core::Config;
use utoipa::openapi::{InfoBuilder, OpenApi, OpenApiBuilder, Server, path::Operation};
use utoipa_axum::router::{OpenApiRouter, UtoipaMethodRouter};

pub use answer::{Answer, ApiError, Body, ChangeAnswer, Changed, Query};
pub use engine_client::EngineClient;
pub use guard::{Caller, PlanOnly};
pub use list::Page;
pub use places::Places;
pub use state::AppState;

/// Where the API starts. The API description leaves it out and names it as the server instead.
pub const BASE: &str = "/api/v1";

/// The whole API, and its description.
pub fn app(cx: Cx, engine: EngineClient, config: &Config) -> (Router, OpenApi) {
    let (router, mut description) = api();
    routes::system::features::describe(&mut description, &cx.features);
    let text = as_text(&description);
    let state = AppState::new(cx, engine, config);
    let outside = routes::ai_address::outside(state.clone());
    let router = router
        .route(
            "/openapi.json",
            get(move || {
                let text = text.clone();
                async move { ([("content-type", "application/json")], text) }
            }),
        )
        .fallback(answer::unknown_address)
        .method_not_allowed_fallback(answer::wrong_method)
        .layer(middleware::from_fn(guard::same_site))
        .with_state(state);
    (Router::new().nest(BASE, router).merge(outside), description)
}

/// Only the description, for tests.
pub fn description() -> OpenApi {
    api().1
}

/// The description as `make api` saves it. It is the same text every time.
pub fn description_text() -> String {
    as_text(&api().1)
}

fn as_text(description: &OpenApi) -> String {
    // Going through a `Value` sorts the fields. Without it, some change places each time.
    let sorted = serde_json::to_value(description).expect("the API description is valid JSON");
    format!("{sorted:#}\n")
}

fn api() -> (Router<AppState>, OpenApi) {
    let info = InfoBuilder::new()
        .title("Podnest")
        .version("1")
        .description(Some("The dashboard, the CLI and your own scripts all use this API."));
    let empty = OpenApiBuilder::new().info(info).servers(Some([Server::new(BASE)])).build();
    let mut router = OpenApiRouter::with_openapi(empty);
    for area in routes::all() {
        for route in area.0 {
            router = router.routes(route);
        }
    }
    router.split_for_parts()
}

/// The routes of one area. This is the only way to add a route.
#[derive(Default)]
pub struct Routes(Vec<UtoipaMethodRouter<AppState>>);

impl Routes {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a route that changes nothing.
    pub fn read(self, route: UtoipaMethodRouter<AppState>) -> Self {
        self.add(route, |_| {})
    }

    /// Adds a route that makes the change `A`. The handler passes it to [`Caller::change`].
    ///
    /// The description gets the action's name, its permission, `?plan=true` and the answer for a
    /// change that waits for approval.
    pub fn change<A: Action>(self, route: UtoipaMethodRouter<AppState>) -> Self {
        self.add(route, |operation| {
            answer::describe_change(operation);
            extend(operation, "x-podnest-action", A::NAME);
            extend(operation, "x-podnest-permission", A::PERMISSION);
        })
    }

    /// Adds routes that are not built yet. They answer 501. Make them with [`later`].
    pub fn planned(
        mut self,
        routes: impl IntoIterator<Item = UtoipaMethodRouter<AppState>>,
    ) -> Self {
        for route in routes {
            self = self.add(route, |operation| extend(operation, "x-podnest-planned", true));
        }
        self
    }

    fn add(
        mut self,
        mut route: UtoipaMethodRouter<AppState>,
        edit: impl Fn(&mut Operation),
    ) -> Self {
        for item in route.1.paths.values_mut() {
            for operation in guard::operations_mut(item) {
                edit(operation);
            }
        }
        self.0.push(route);
        self
    }
}

fn extend(operation: &mut Operation, name: &str, value: impl Into<serde_json::Value>) {
    operation.extensions.get_or_insert_default().insert(name.to_owned(), value.into());
}
