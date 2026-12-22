use crate::{ExecutionError, HttpAgent, run_store};
use axum::{
    Extension, Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use irminsul::{
    model::*,
    store::{self, Error, Lookup},
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

pub const PATH: &str = "/api/v1/memory";

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "operation",
    content = "arguments",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum MemoryRequest {
    Search(Search),
    Get(Get),
    GetMany(GetMany),
    Record(Record),
    Correct(Correct),
}

impl From<Lookup> for MemoryRequest {
    fn from(lookup: Lookup) -> Self {
        match lookup {
            Lookup::Search(req) => Self::Search(req),
            Lookup::Get(req) => Self::Get(req),
        }
    }
}

impl MemoryRequest {
    fn execute(self, db: &mut Connection, actor: &str) -> Result<Value, Error> {
        match self {
            Self::Search(req) => store::lookup(db, Lookup::Search(req)),
            Self::Get(req) => store::lookup(db, Lookup::Get(req)),
            Self::GetMany(req) => store::get_many(db, req),
            Self::Record(req) => store::record(db, actor, req),
            Self::Correct(req) => store::correct(db, actor, req),
        }
    }
}

pub fn router(db: Arc<Mutex<Connection>>) -> Router {
    Router::new().route(PATH, post(memory)).with_state(db)
}

async fn memory(
    State(db): State<Arc<Mutex<Connection>>>,
    Extension(agent): Extension<HttpAgent>,
    headers: HeaderMap,
    input: Result<Json<MemoryRequest>, JsonRejection>,
) -> Response {
    let (status, body) = if headers.contains_key(header::ORIGIN) {
        (StatusCode::FORBIDDEN, json!({"error":"origin_not_allowed"}))
    } else {
        match input {
            Ok(Json(input)) => {
                match run_store(db, agent.name, move |db, actor| input.execute(db, actor)).await {
                    Ok(value) => (StatusCode::OK, value),
                    Err(error) => (status(&error), error.body()),
                }
            }
            Err(rejection) => (rejection.status(), json!({"error":"invalid_input"})),
        }
    };
    (status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

fn status(error: &ExecutionError) -> StatusCode {
    match error {
        ExecutionError::Store(
            Error::Invalid
            | Error::WikiRequiresCurrent
            | Error::DepthRequiresEntity
            | Error::DuplicateEntity(_),
        ) => StatusCode::BAD_REQUEST,
        ExecutionError::Store(Error::Missing | Error::UnknownEntity(_)) => StatusCode::NOT_FOUND,
        ExecutionError::Store(
            Error::Conflict
            | Error::AlreadyWithdrawn
            | Error::NotWithdrawn
            | Error::HasSuccessor
            | Error::Reused
            | Error::Duplicate
            | Error::Forgotten,
        ) => StatusCode::CONFLICT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}
