//! Routes that are planned but not built. Each is one line with its real types, so that the
//! dashboard, the CLI and the SDK can already be built against them. They answer 501.
//!
//! To build one, delete its line and add a handler with `#[utoipa::path]`, as in `routes/projects`.

use axum::{
    http::Method,
    routing::{MethodFilter, MethodRouter, on},
};
use podnest_core::Error;
use utoipa::{
    PartialSchema, ToSchema,
    openapi::{
        ContentBuilder, Ref, RefOr, ResponseBuilder, Schema,
        path::{HttpMethod, OperationBuilder, ParameterBuilder, ParameterIn, Paths},
        request_body::RequestBodyBuilder,
        schema::{AllOfBuilder, ArrayBuilder, ObjectBuilder, SchemaType, Type},
    },
};
use utoipa_axum::router::UtoipaMethodRouter;

use crate::{ApiError, AppState, answer::describe_change};

pub type Planned = UtoipaMethodRouter<AppState>;

type Schemas = Vec<(String, RefOr<Schema>)>;

/// `GET` with a list of `T`.
pub fn list<T: ToSchema>(path: &str, summary: &str) -> Planned {
    let mut schemas = Schemas::new();
    let items = ArrayBuilder::new().items(refer::<T>(&mut schemas));
    let page = ObjectBuilder::new()
        .property("items", items)
        .required("items")
        .property("next", Option::<String>::schema());
    let query = |name: &str, kind: Type| {
        let schema = ObjectBuilder::new().schema_type(kind);
        ParameterBuilder::new().name(name).parameter_in(ParameterIn::Query).schema(Some(schema))
    };
    let operation = operation(path, summary)
        .parameter(query("limit", Type::Integer))
        .parameter(query("after", Type::String));
    route(Method::GET, path, operation, "application/json", page.into(), schemas)
}

/// `GET` with one `T`.
pub fn read<T: ToSchema>(path: &str, summary: &str) -> Planned {
    let mut schemas = Schemas::new();
    let answer = refer::<T>(&mut schemas);
    route(Method::GET, path, operation(path, summary), "application/json", answer, schemas)
}

/// `GET` with server-sent events. Each one holds a `T` as JSON.
pub fn live<T: ToSchema>(path: &str, summary: &str) -> Planned {
    let mut schemas = Schemas::new();
    let answer = refer::<T>(&mut schemas);
    route(Method::GET, path, operation(path, summary), "text/event-stream", answer, schemas)
}

/// A change that takes a `B` and gives back a `T` with its `audit_event_id`.
pub fn change<B: ToSchema, T: ToSchema>(method: Method, path: &str, summary: &str) -> Planned {
    let mut schemas = Schemas::new();
    let body = refer::<B>(&mut schemas);
    let body = ContentBuilder::new().schema(Some(body)).build();
    let body = RequestBodyBuilder::new()
        .content("application/json", body)
        .required(Some(utoipa::openapi::Required::True))
        .build();
    changed::<T>(method, path, operation(path, summary).request_body(Some(body)), schemas)
}

/// Like [`change`], for a request without a body.
pub fn act<T: ToSchema>(method: Method, path: &str, summary: &str) -> Planned {
    changed::<T>(method, path, operation(path, summary), Schemas::new())
}

/// List, create, read, change and delete, below one address. `thing` is used in the summaries.
pub fn crud<T: ToSchema, New: ToSchema, Edit: ToSchema>(path: &str, thing: &str) -> Vec<Planned> {
    let one = format!("{path}/{{{}}}", if path.contains("{id}") { "item" } else { "id" });
    vec![
        list::<T>(path, &format!("List: {thing}")),
        change::<New, Id>(Method::POST, path, &format!("Create: {thing}")),
        read::<T>(&one, &format!("Read: {thing}")),
        change::<Edit, Id>(Method::PATCH, &one, &format!("Change: {thing}")),
        act::<Id>(Method::DELETE, &one, &format!("Delete: {thing}")),
    ]
}

/// The ID of what was created or changed.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct Id {
    pub id: String,
}

fn changed<T: ToSchema>(
    method: Method,
    path: &str,
    operation: OperationBuilder,
    mut schemas: Schemas,
) -> Planned {
    let event = ObjectBuilder::new()
        .property("audit_event_id", String::schema())
        .required("audit_event_id");
    let answer = AllOfBuilder::new().item(refer::<T>(&mut schemas)).item(event);
    let answer = RefOr::T(Schema::AllOf(answer.build()));
    let mut route = route(method, path, operation, "application/json", answer, schemas);
    for item in route.1.paths.values_mut() {
        crate::guard::operations_mut(item).for_each(describe_change);
    }
    route
}

/// A link to the description of `T`, which is added together with everything inside it.
fn refer<T: ToSchema>(schemas: &mut Schemas) -> RefOr<Schema> {
    // Lists, texts and other simple types have no name of their own.
    if !matches!(T::schema(), RefOr::T(ref schema) if is_named(schema)) {
        T::schemas(schemas);
        return T::schema();
    }
    T::schemas(schemas);
    schemas.push((T::name().into_owned(), T::schema()));
    Ref::from_schema_name(T::name()).into()
}

fn is_named(schema: &Schema) -> bool {
    match schema {
        Schema::Object(object) => {
            matches!(object.schema_type, SchemaType::Type(Type::Object))
                && !object.properties.is_empty()
                || object.enum_values.is_some()
        }
        Schema::OneOf(_) | Schema::AllOf(_) | Schema::AnyOf(_) => true,
        _ => false,
    }
}

fn operation(path: &str, summary: &str) -> OperationBuilder {
    let mut operation = OperationBuilder::new().summary(Some(summary));
    for name in path.split('{').skip(1).filter_map(|part| part.split('}').next()) {
        let parameter = ParameterBuilder::new()
            .name(name)
            .parameter_in(ParameterIn::Path)
            .required(utoipa::openapi::Required::True)
            .schema(Some(String::schema()));
        operation = operation.parameter(parameter);
    }
    operation
}

fn route(
    method: Method,
    path: &str,
    operation: OperationBuilder,
    content_type: &str,
    answer: RefOr<Schema>,
    schemas: Schemas,
) -> Planned {
    let content = ContentBuilder::new().schema(Some(answer)).build();
    let response = ResponseBuilder::new().description("OK").content(content_type, content);
    let name = path.replace(['/', '-'], "_").replace(['{', '}'], "");
    let operation = operation
        .operation_id(Some(format!("{}{name}", method.as_str().to_lowercase())))
        .response("200", response)
        .build();
    let kind = match method {
        Method::GET => HttpMethod::Get,
        Method::POST => HttpMethod::Post,
        Method::PATCH => HttpMethod::Patch,
        Method::PUT => HttpMethod::Put,
        Method::DELETE => HttpMethod::Delete,
        _ => unreachable!("no route uses {method}"),
    };
    let mut paths = Paths::new();
    paths.add_path_operation(path, vec![kind], operation);
    let filter = MethodFilter::try_from(method).expect("a usual method");
    let handler: MethodRouter<AppState> = on(filter, || async { ApiError(Error::NotBuiltYet) });
    (schemas, paths, handler)
}
