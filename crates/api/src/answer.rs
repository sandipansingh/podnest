//! What goes in and out: one shape for errors, for changes and for wrong input.

use std::time::Duration;

use axum::{
    Json,
    extract::{FromRequest, FromRequestParts, Request, rejection::JsonRejection},
    http::{StatusCode, request::Parts},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::{Stream, StreamExt, stream};
use podnest_actions::{Change, Outcome};
use podnest_core::Error;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use utoipa::{
    PartialSchema, ToSchema,
    openapi::{
        ContentBuilder, ResponseBuilder,
        path::{Operation, ParameterBuilder, ParameterIn},
        schema::{ObjectBuilder, Type},
    },
};

/// An error on its way out. `?` makes one from a `podnest_core::Error`.
#[derive(Debug)]
pub struct ApiError(pub Error);

pub type Answer<T> = Result<Json<T>, ApiError>;

impl<E: Into<Error>> From<E> for ApiError {
    fn from(error: E) -> Self {
        Self(error.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if matches!(self.0, Error::Internal(_)) {
            tracing::error!("{}", self.0);
        }
        let field = match &self.0 {
            Error::Invalid { field, .. } if !field.is_empty() => Some(field.as_str()),
            _ => None,
        };
        error(self.0.status(), self.0.code(), &self.0.public_message(), field)
    }
}

pub(crate) fn error(status: u16, code: &str, message: &str, field: Option<&str>) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let body = json!({ "error": { "code": code, "message": message, "field": field } });
    (status, Json(body)).into_response()
}

/// Events as they come. A comment goes first, because Firefox tells a page that it is connected only
/// when the first byte is there, and a quiet log would stay at "Connecting" until the next sign of
/// life.
pub(crate) fn live<E: Into<axum::BoxError> + Send + 'static>(
    events: impl Stream<Item = Result<Event, E>> + Send + 'static,
) -> Sse<impl Stream<Item = Result<Event, E>> + Send> {
    let hello = stream::once(async { Ok(Event::default().comment("")) });
    let alive = KeepAlive::new().interval(Duration::from_secs(15));
    Sse::new(hello.chain(events)).keep_alive(alive)
}

pub(crate) async fn unknown_address() -> ApiError {
    ApiError(Error::not_found("address"))
}

pub(crate) async fn wrong_method() -> Response {
    error(405, "invalid", "This address does not take this kind of request.", None)
}

/// The JSON of a request. Wrong input gets the same error shape as everything else.
pub struct Body<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(body)) => Ok(Self(body)),
            Err(rejection) => {
                // Says which field is wrong, but never repeats the value, which may be a secret.
                let message = match rejection {
                    JsonRejection::JsonDataError(error) => {
                        return Err(wrong_field(&error.body_text()));
                    }
                    JsonRejection::JsonSyntaxError(_) => "The request is not valid JSON.",
                    JsonRejection::MissingJsonContentType(_) => {
                        "The request needs the header Content-Type: application/json."
                    }
                    _ => "The request could not be read. It may be too large.",
                };
                Err(ApiError(Error::invalid("", message)))
            }
        }
    }
}

/// serde's text looks like `…: settings.port: invalid type: string "x", expected u16 at line 1`.
fn wrong_field(text: &str) -> ApiError {
    let text = text.split_once("target type: ").map_or(text, |(_, rest)| rest);
    if let Some((_, rest)) = text.split_once("missing field `") {
        let field = rest.split('`').next().unwrap_or_default();
        return ApiError(Error::invalid(field, format!("The field {field} is missing.")));
    }
    let field = text.split(": ").next().filter(|field| !field.contains(' ')).unwrap_or_default();
    let expected = text
        .rsplit_once("expected ")
        .and_then(|(_, rest)| rest.split(" at line").next())
        .map(|expected| format!(" It must be {expected}."))
        .unwrap_or_default();
    let subject =
        if field.is_empty() { "A field".to_owned() } else { format!("The field {field}") };
    ApiError(Error::invalid(field, format!("{subject} has a wrong value.{expected}")))
}

/// The part of the address after `?`.
pub struct Query<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for Query<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let query = axum::extract::Query::<T>::from_request_parts(parts, state).await;
        query.map(|query| Self(query.0)).map_err(|_| {
            ApiError(Error::invalid("", "A value after the ? in the address is wrong."))
        })
    }
}

/// The answer to a change: what the action gives back, and what `undo` needs.
#[derive(Debug, Serialize, ToSchema)]
pub struct Changed<T> {
    #[serde(flatten)]
    pub value: T,
    /// Pass it to `POST /audit-events/{id}/undo` to take the change back.
    pub audit_event_id: String,
}

/// A change that was not made: `?plan=true` was given, or a person has to approve it first.
#[derive(Debug, Serialize, ToSchema)]
pub struct NotDone {
    /// The plan that waits for approval. Empty with `?plan=true`.
    pub plan_id: Option<String>,
    pub change: ChangeView,
}

/// What a change does. Secret values are never in it.
#[derive(Debug, Serialize, ToSchema)]
pub struct ChangeView {
    pub before: Value,
    pub after: Value,
    pub warnings: Vec<String>,
}

impl From<Change> for ChangeView {
    fn from(change: Change) -> Self {
        Self { before: change.before, after: change.after, warnings: change.warnings }
    }
}

/// What [`Caller::change`](crate::Caller::change) returns.
pub enum ChangeAnswer<T> {
    Done(Changed<T>),
    /// `?plan=true`: nothing was done.
    Preview(Change),
    Waiting {
        plan_id: String,
        change: Change,
    },
}

impl<T> From<Outcome<T>> for ChangeAnswer<T> {
    fn from(outcome: Outcome<T>) -> Self {
        match outcome {
            Outcome::Done { value, audit_event_id } => {
                Self::Done(Changed { value, audit_event_id })
            }
            Outcome::Waiting { plan_id, change } => Self::Waiting { plan_id, change },
        }
    }
}

impl<T: Serialize> IntoResponse for ChangeAnswer<T> {
    fn into_response(self) -> Response {
        match self {
            Self::Done(changed) => Json(changed).into_response(),
            Self::Preview(change) => {
                Json(NotDone { plan_id: None, change: change.into() }).into_response()
            }
            Self::Waiting { plan_id, change } => {
                let body = NotDone { plan_id: Some(plan_id), change: change.into() };
                (StatusCode::ACCEPTED, Json(body)).into_response()
            }
        }
    }
}

/// Adds what every change has in common to its description.
pub(crate) fn describe_change(operation: &mut Operation) {
    let plan = ParameterBuilder::new()
        .name("plan")
        .parameter_in(ParameterIn::Query)
        .description(Some("Only show what would happen. The answer is then the one of 202."))
        .schema(Some(ObjectBuilder::new().schema_type(Type::Boolean)))
        .build();
    operation.parameters.get_or_insert_default().push(plan.into());
    let waiting = ResponseBuilder::new()
        .description("Nothing was done yet. A person has to approve it first.")
        .content("application/json", ContentBuilder::new().schema(Some(not_done())).build())
        .build();
    operation.responses.responses.insert("202".to_owned(), waiting.into());
}

/// Written out in place, so that no area has to register it.
fn not_done() -> utoipa::openapi::RefOr<utoipa::openapi::Schema> {
    ObjectBuilder::new()
        .property("plan_id", Option::<String>::schema())
        .property("change", ChangeView::schema())
        .required("change")
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrong(text: &str) -> (String, String) {
        match wrong_field(text).0 {
            Error::Invalid { field, message } => (field, message),
            other => panic!("{other}"),
        }
    }

    #[test]
    fn a_wrong_field_is_named_without_its_value() {
        let start = "Failed to deserialize the JSON body into the target type: ";
        let (field, message) = wrong(&format!(
            "{start}password: invalid type: integer `1234`, expected a string at line 1 column 9"
        ));
        assert_eq!(field, "password");
        assert_eq!(message, "The field password has a wrong value. It must be a string.");
        let (field, message) = wrong(&format!("{start}missing field `name` at line 1 column 2"));
        assert_eq!((&*field, &*message), ("name", "The field name is missing."));
    }
}
