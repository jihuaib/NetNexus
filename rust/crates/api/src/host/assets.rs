use axum::{
    http::{header, StatusCode, Uri},
    response::{IntoResponse, Response},
};

#[cfg(has_web_assets)]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../../dist-rust/"]
struct Ui;

pub(super) async fn asset(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    #[cfg(has_web_assets)]
    if let Some(file) = Ui::get(path) {
        let ty = mime_guess::from_path(path)
            .first_or_octet_stream()
            .to_string();
        return (
            [(header::CONTENT_TYPE, ty)],
            axum::body::Body::from(file.data.into_owned()),
        )
            .into_response();
    }
    #[cfg(not(has_web_assets))]
    let _ = path;
    StatusCode::NOT_FOUND.into_response()
}
