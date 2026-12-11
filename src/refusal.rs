use laravel::prelude::*;
use serde_json::json;

/// A call the shop answers with an operator error (`{"error_code", "error_message"}`) and
/// leaves its data as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl Refusal {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    pub fn not_found() -> Self {
        Self::new(404, "NOT_FOUND", "Not found")
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(422, "INVALID_REQUEST", message)
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(409, code, message)
    }

    pub fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::CONFLICT);

        (
            status,
            Json(json!({ "error_code": self.code, "error_message": self.message })),
        )
            .into_response()
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} {}: {}", self.status, self.code, self.message)
    }
}

impl std::error::Error for Refusal {}
