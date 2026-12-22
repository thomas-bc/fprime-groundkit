use crate::{Error, SendError};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

/// The error body of every route: `{"error": {"code": ..., "message": ...}}` (API-7).
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        ApiError { status, code, message: message.into() }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        ApiError::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }
}

/// Refuses a JSON body that is not an object or has a member other than `members`: a member that is ignored
/// reads as one that was applied.
pub fn only_members(body: &serde_json::Value, members: &[&str]) -> Result<(), ApiError> {
    let has = members.iter().map(|member| format!("\"{member}\"")).collect::<Vec<_>>().join(" and ");
    let Some(object) = body.as_object() else {
        return Err(ApiError::bad_request(format!("the body is not an object, which has {has}")));
    };
    match object.keys().find(|key| !members.contains(&key.as_str())) {
        Some(key) => Err(ApiError::bad_request(format!("\"{key}\" is not a member of the body, which has {has}"))),
        None => Ok(()),
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = json!({"error": {"code": self.code, "message": self.message}});
        (self.status, Json(body)).into_response()
    }
}

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        match e {
            Error::Invalid(message) => ApiError::bad_request(message),
            // Storage does not answer: the request is not at fault, and may be made again later.
            Error::Storage(message) => ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "storage_failed", message),
            other => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", other.to_string()),
        }
    }
}

/// The status of each send outcome is in docs/api.md, "Errors".
impl From<SendError> for ApiError {
    fn from(e: SendError) -> Self {
        let (status, code) = match e {
            SendError::UnknownKind(_) => (StatusCode::NOT_FOUND, "unknown_kind"),
            SendError::Invalid(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
            SendError::LinkDown => (StatusCode::SERVICE_UNAVAILABLE, "link_down"),
            SendError::ReadOnly => (StatusCode::SERVICE_UNAVAILABLE, "read_only"),
            SendError::Stopping => (StatusCode::SERVICE_UNAVAILABLE, "stopping"),
            SendError::Failed(_) => (StatusCode::BAD_GATEWAY, "send_failed"),
            SendError::NotInTime(_) => (StatusCode::GATEWAY_TIMEOUT, "not_sent_in_time"),
        };
        ApiError::new(status, code, e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A read that storage refuses, as SQLite does after an I/O error, is not a fault of the server's code:
    /// it is answered 503 `storage_failed` with what storage said (API-7).
    #[test]
    fn a_storage_error_is_answered_503_storage_failed() {
        let answer = ApiError::from(Error::storage("sqlite: disk I/O error"));
        let expected = ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "storage_failed", "sqlite: disk I/O error");
        assert_eq!(answer, expected);
        assert_eq!(ApiError::from(Error::Invalid("no".into())).status, StatusCode::BAD_REQUEST);
    }
}
