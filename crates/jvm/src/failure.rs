//! What a program can tell apart when something goes wrong.
use anyhow::Error;
use mindoodb_core::doc::Gone;
use mindoodb_core::expr::SyntaxError;
use mindoodb_core::fulltext::NOT_ENABLED;
use mindoodb_core::query::QueryError;
use mindoodb_core::{guard, tenant, transfer};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Code {
    NotAuthorized,
    SessionClosed,
    NotFound,
    BadRequest,
    FulltextNotEnabled,
    Internal,
}
impl Code {
    pub fn name(self) -> &'static str {
        match self {
            Self::NotAuthorized => "NotAuthorized",
            Self::SessionClosed => "SessionClosed",
            Self::NotFound => "NotFound",
            Self::BadRequest => "BadRequest",
            Self::FulltextNotEnabled => "FulltextNotEnabled",
            Self::Internal => "Internal",
        }
    }
    pub fn of(e: &Error) -> Self {
        if let Some(r) = e.downcast_ref::<Refused>() {
            return r.code;
        }
        if let Some(q) = e.downcast_ref::<QueryError>() {
            return if q.code == Some(NOT_ENABLED) { Self::FulltextNotEnabled } else { Self::BadRequest };
        }
        if e.is::<Gone>() {
            return Self::NotFound;
        }
        let is_denied = e.is::<guard::AccessDenied>() || e.is::<transfer::AccessDenied>() || e.is::<tenant::DeviceAccessRevoked>();
        if is_denied || e.root_cause().to_string().starts_with("no key ") {
            return Self::NotAuthorized;
        }
        if e.is::<SyntaxError>() || e.is::<serde_json::Error>() {
            return Self::BadRequest;
        }
        Self::Internal
    }
}
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Refused {
    pub code: Code,
    pub message: String,
}
pub fn refused(code: Code, message: impl Into<String>) -> Error {
    Refused { code, message: message.into() }.into()
}
pub fn bad(message: impl Into<String>) -> Error {
    refused(Code::BadRequest, message)
}
