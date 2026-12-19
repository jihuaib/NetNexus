use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

pub(crate) struct Error(pub StatusCode, pub String);

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(json!({"status":"error","msg":self.1,"data":null})),
        )
            .into_response()
    }
}

pub(crate) fn unauthorized() -> Error {
    Error(StatusCode::UNAUTHORIZED, "会话或服务访问码无效".into())
}

pub(crate) fn forbidden() -> Error {
    Error(StatusCode::FORBIDDEN, "请求来源或权限不符".into())
}

pub(crate) fn bad(msg: String) -> Error {
    Error(StatusCode::BAD_REQUEST, msg)
}

pub(crate) fn failure<E: std::fmt::Display>(error: E) -> Error {
    eprintln!("本地服务操作失败: {error}");
    Error(StatusCode::INTERNAL_SERVER_ERROR, "本地服务操作失败".into())
}

impl From<netnexus_core::Error> for Error {
    fn from(error: netnexus_core::Error) -> Self {
        use netnexus_core::Error as CoreError;
        let status = match error {
            CoreError::Invalid(_) => StatusCode::BAD_REQUEST,
            CoreError::StaleRevision | CoreError::ReceiverActive | CoreError::TransferActive => {
                StatusCode::CONFLICT
            }
            CoreError::Stopping => StatusCode::SERVICE_UNAVAILABLE,
            CoreError::Internal(cause) => return failure(cause),
        };
        Self(status, error.to_string())
    }
}
