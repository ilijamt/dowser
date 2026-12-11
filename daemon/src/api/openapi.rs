//! The OpenAPI document of `/api`, built from the routes themselves (`utoipa`): every
//! feature on, each operation tagged with the features it needs. `make docs` writes it to
//! `docs/openapi.json`, and the test fails while the file differs.

use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use super::{__path_auth_info, auth_info};
use super::{App, FEATURE_ROUTES, Routes, core};

/// Every error answer.
#[derive(ToSchema)]
#[allow(dead_code)]
struct ErrorBody {
    /// A sentence for people; never match on it.
    error: String,
    /// A short stable name to match on: `bad_request`, `not_found`, `conflict`, `busy`,
    /// `not_attached`, `process_changed`, `failed`, `unauthorized`, `locked_out`,
    /// `forbidden`.
    code: String,
}

/// The OpenAPI document of `/api` with every feature on, each operation tagged with the
/// features it needs (`core` when none).
pub fn openapi() -> utoipa::openapi::OpenApi {
    use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
    use utoipa::openapi::{ContentBuilder, InfoBuilder, ResponseBuilder, SecurityRequirement};

    let groups =
        std::iter::once((&[][..], core::routes as Routes)).chain(FEATURE_ROUTES.iter().copied());
    let mut doc = OpenApiRouter::<App>::new()
        .routes(utoipa_axum::routes!(auth_info))
        .into_openapi();
    for (needs, routes) in groups {
        let mut part = routes().into_openapi();
        let tags: Vec<String> = if needs.is_empty() {
            vec!["core".into()]
        } else {
            needs.iter().map(|f| f.name()).collect()
        };
        for item in part.paths.paths.values_mut() {
            for op in operations(item) {
                op.tags = Some(tags.clone());
            }
        }
        doc.merge(part);
    }
    let mut doc = utoipa::openapi::OpenApi::new(
        InfoBuilder::new()
            .title("dowser")
            .version(env!("CARGO_PKG_VERSION"))
            .description(Some(include_str!("openapi.md")))
            .license(Some(
                utoipa::openapi::LicenseBuilder::new()
                    .name("MIT")
                    .identifier(Some("MIT"))
                    .build(),
            ))
            .build(),
        utoipa::openapi::Paths::new(),
    )
    .nest("/api", doc);

    doc.servers = Some(vec![
        utoipa::openapi::server::ServerBuilder::new()
            .url("http://{deck}:{port}")
            .description(Some("The Steam Deck running dowserd"))
            .parameter(
                "deck",
                utoipa::openapi::server::ServerVariableBuilder::new()
                    .default_value("steamdeck.local")
                    .description(Some("The Deck's address on the LAN")),
            )
            .parameter(
                "port",
                utoipa::openapi::server::ServerVariableBuilder::new()
                    .default_value("8787")
                    .description(Some("The port set in the Decky panel")),
            )
            .build(),
    ]);

    let components = doc.components.get_or_insert_with(Default::default);
    components.add_security_scheme(
        "password",
        SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
    );
    let name = <ErrorBody as ToSchema>::name().into_owned();
    components
        .schemas
        .insert(name.clone(), <ErrorBody as utoipa::PartialSchema>::schema());
    let error = ResponseBuilder::new()
        .description("An error: `{error, code}`; match on `code`")
        .content(
            "application/json",
            ContentBuilder::new()
                .schema(Some(utoipa::openapi::Ref::from_schema_name(name)))
                .build(),
        )
        .build();
    for item in doc.paths.paths.values_mut() {
        for op in operations(item) {
            // OpenAPI requires a description on every response.
            for (status, response) in op.responses.responses.iter_mut() {
                if let utoipa::openapi::RefOr::T(r) = response
                    && r.description.is_empty()
                {
                    r.description = match status.as_str() {
                        "201" => "Created",
                        "202" => "Started; status `job` follows it",
                        "204" => "Done",
                        _ => "OK",
                    }
                    .into();
                }
            }
            // Every error is `{error, code}`: 400, 401, 403, 404, 409, 429 and 500.
            for range in ["4XX", "5XX"] {
                op.responses
                    .responses
                    .insert(range.into(), error.clone().into());
            }
        }
    }
    unique_operation_ids(&mut doc);
    drop_unused_schemas(&mut doc);
    doc.security = Some(vec![SecurityRequirement::new::<_, _, &str>("password", [])]);
    doc
}

/// Handlers in different modules may share a name (`install`); such ids get their first
/// tag in front (`catchers_install`), so every operation id is unique.
fn unique_operation_ids(doc: &mut utoipa::openapi::OpenApi) {
    let mut seen = std::collections::HashMap::<String, usize>::new();
    for item in doc.paths.paths.values_mut() {
        for op in operations(item) {
            if let Some(id) = &op.operation_id {
                *seen.entry(id.clone()).or_default() += 1;
            }
        }
    }
    for item in doc.paths.paths.values_mut() {
        for op in operations(item) {
            let tag = op.tags.as_ref().and_then(|t| t.first()).cloned();
            if let (Some(id), Some(tag)) = (&mut op.operation_id, tag)
                && seen.get(id.as_str()).is_some_and(|&n| n > 1)
            {
                *id = format!("{}_{id}", tag.replace('-', "_"));
            }
        }
    }
}

/// A generic page (`Page<Item>`) inlines its items, yet utoipa also registers `Item`
/// itself; schemas nothing refers to are dropped.
fn drop_unused_schemas(doc: &mut utoipa::openapi::OpenApi) {
    loop {
        let text = serde_json::to_string(&*doc).expect("the document serializes");
        let Some(components) = doc.components.as_mut() else {
            return;
        };
        let before = components.schemas.len();
        components
            .schemas
            .retain(|name, _| text.contains(&format!("\"#/components/schemas/{name}\"")));
        if components.schemas.len() == before {
            return;
        }
    }
}

fn operations(
    item: &mut utoipa::openapi::PathItem,
) -> impl Iterator<Item = &mut utoipa::openapi::path::Operation> {
    [
        &mut item.get,
        &mut item.put,
        &mut item.post,
        &mut item.delete,
        &mut item.patch,
    ]
    .into_iter()
    .flatten()
}

#[cfg(all(test, feature = "debugger", feature = "repo"))]
#[test]
fn docs_openapi_is_current() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/openapi.json");
    let mut want = openapi().to_pretty_json().expect("the document serializes");
    want.push('\n');
    if std::fs::read_to_string(path).ok().as_deref() == Some(want.as_str()) {
        return;
    }
    if std::env::var_os("DOWSER_BLESS").is_some() {
        std::fs::write(path, want).expect("write docs/openapi.json");
        return;
    }
    panic!("docs/openapi.json is out of date: run `make docs`");
}

/// Every route is registered through `routes!()`, which documents it: a plain `.route()`
/// in a module would be served but left out of the document.
#[cfg(test)]
#[test]
fn every_route_is_documented() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/api");
    for entry in std::fs::read_dir(dir).expect("src/api") {
        let path = entry.expect("an entry").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        // `mod.rs` adds `/auth` (documented here) and the non-API services; this file
        // names the calls it looks for.
        if !name.ends_with(".rs") || ["mod.rs", "tests.rs", "openapi.rs"].contains(&name) {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("a module");
        for bad in [".route(", ".route_service(", "axum::routing::"] {
            assert!(
                !text.contains(bad),
                "{name} registers a route with `{bad}`: use `routes!()` and `#[utoipa::path]`"
            );
        }
    }
}
