//! A small picture of the state of a status page, for a README or a website.
//!
//! It says nothing that the page does not say, and holds no text that somebody typed.

use axum::{
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};

use super::public::{PageState, answer};
use crate::{ApiError, AppState};

/// The height, the font and the space beside the words are what people know from other badges.
const LABEL: &str = "status";
const LABEL_WIDTH: u32 = 47;

/// The words, how wide they are drawn, and the color behind them.
fn look(state: PageState) -> (&'static str, u32, &'static str) {
    match state {
        PageState::Up => ("up", 14, "#1a7f37"),
        PageState::PartlyDown => ("partly down", 66, "#b3261e"),
        PageState::Down => ("down", 30, "#b3261e"),
        PageState::Problem => ("problem", 46, "#8a5a00"),
        PageState::Work => ("planned work", 75, "#8a5a00"),
        PageState::NotMeasured => ("not measured", 77, "#5f6368"),
    }
}

/// A badge that says how the apps of a status page are
///
/// An SVG picture, for a README or a website. It needs no session, and says the same as the page.
/// Without a page that is on, there is no badge.
#[utoipa::path(get, path = "/status/{id}/badge.svg", operation_id = "read_status_badge",
    params(("id" = String, Path)),
    responses((status = 200, body = String, content_type = "image/svg+xml")))]
pub async fn badge(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let headers = [
        (header::CONTENT_TYPE, "image/svg+xml"),
        // Sites such as GitHub keep a picture for hours, unless they are told not to.
        (header::CACHE_CONTROL, "no-cache"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox"),
    ];
    Ok((headers, draw(answer(&state.cx, &id).await?.state)).into_response())
}

fn draw(state: PageState) -> String {
    let (words, length, color) = look(state);
    let right = length + 12;
    let width = LABEL_WIDTH + right;
    let (first, second) = (LABEL_WIDTH / 2, LABEL_WIDTH + right / 2);
    let label_length = LABEL_WIDTH - 12;
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="20" role="img" aria-label="{LABEL}: {words}">
<title>{LABEL}: {words}</title>
<clipPath id="r"><rect width="{width}" height="20" rx="3"/></clipPath>
<g clip-path="url(#r)"><rect width="{LABEL_WIDTH}" height="20" fill="#3c4043"/><rect x="{LABEL_WIDTH}" width="{right}" height="20" fill="{color}"/></g>
<g fill="#fff" text-anchor="middle" font-family="Verdana,DejaVu Sans,Geneva,sans-serif" font-size="11"><text x="{first}" y="14" textLength="{label_length}">{LABEL}</text><text x="{second}" y="14" textLength="{length}">{words}</text></g>
</svg>
"##
    )
}
