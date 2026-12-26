//! Errors and input shared by all handlers.

use axum::extract::{FromRequest, FromRequestParts, Query, Request};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

const MAX_PAGE_SIZE: u32 = 1000;

#[derive(Debug)]
pub enum ApiError {
    BadRequest(&'static str),
    Unauthorized(&'static str),
    Forbidden(&'static str),
    NotFound,
    /// Not found, with the reason.
    Unknown(&'static str),
    Conflict(&'static str),
    /// Another part of the server refused, with its reason.
    Refused(String),
    TooManyRequests,
    /// Another server that this needs does not work.
    Unavailable(&'static str),
    Internal(anyhow::Error),
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        Self::Internal(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, message),
            Self::Unauthorized(message) => (StatusCode::UNAUTHORIZED, message),
            Self::Forbidden(message) => (StatusCode::FORBIDDEN, message),
            Self::NotFound => (StatusCode::NOT_FOUND, "Not found"),
            Self::Unknown(message) => (StatusCode::NOT_FOUND, message),
            Self::Conflict(message) => (StatusCode::CONFLICT, message),
            Self::Refused(message) => return (StatusCode::CONFLICT, axum::Json(json!({ "error": message }))).into_response(),
            Self::TooManyRequests => (StatusCode::TOO_MANY_REQUESTS, "Too many attempts. Try again later."),
            Self::Unavailable(message) => (StatusCode::SERVICE_UNAVAILABLE, message),
            Self::Internal(error) => {
                tracing::error!("request failed: {error:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        };
        (status, axum::Json(json!({ "error": message }))).into_response()
    }
}

/// A JSON request body. Unreadable input is answered with 400 and never echoed.
pub struct Input<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Input<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        match axum::Json::from_request(request, state).await {
            Ok(axum::Json(value)) => Ok(Self(value)),
            Err(_) => Err(ApiError::BadRequest("The request body is not valid")),
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct PageQuery {
    page: u32,
    page_size: u32,
}

impl Default for PageQuery {
    fn default() -> Self {
        Self { page: 1, page_size: 100 }
    }
}

/// A checked `?page=&page_size=` pair.
pub struct Page {
    pub limit: i64,
    pub offset: i64,
}

impl Page {
    pub fn new(page: u32, page_size: u32) -> Option<Self> {
        (page > 0 && (1..=MAX_PAGE_SIZE).contains(&page_size)).then(|| Self {
            limit: page_size.into(),
            offset: i64::from(page - 1) * i64::from(page_size),
        })
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Page {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        const INVALID: ApiError = ApiError::BadRequest("page must be at least 1 and page_size between 1 and 1000");
        let Ok(Query(PageQuery { page, page_size })) = Query::from_request_parts(parts, state).await else {
            return Err(INVALID);
        };
        Self::new(page, page_size).ok_or(INVALID)
    }
}
