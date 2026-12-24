//! The HTTP contract between Akasha and a line. Neither MCP negotiation nor
//! the personal SQLite schema determines which edition of this API to use.
use super::*;
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};

pub(crate) const VERSION: u32 = 1;

pub(super) fn decode(body: Value) -> Result<Read, Response> {
    // Inspect the envelope before decoding any version-specific fields.
    if body["protocol_version"].as_u64() != Some(VERSION.into()) {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error":"unsupported_protocol_version","supported_versions":[VERSION]
            })),
        )
            .into_response());
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Envelope {
        #[serde(rename = "protocol_version")]
        _version: u32,
        request: Read,
    }
    serde_json::from_value::<Envelope>(body)
        .map(|v| v.request)
        .map_err(|_| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"invalid_request"})),
            )
                .into_response()
        })
}

pub(super) fn encode(result: Value) -> Value {
    json!({"protocol_version":VERSION,"result":result})
}

pub(super) async fn exchange(
    req: reqwest::RequestBuilder,
    read: &Read,
) -> Result<Value, &'static str> {
    let response = req
        .json(&json!({"protocol_version":VERSION,"request":read}))
        .send()
        .await
        .map_err(|_| "unavailable")?;
    match response.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
            return Err("inaccessible");
        }
        StatusCode::CONFLICT => return Err("incompatible"),
        StatusCode::OK => (),
        _ => return Err("unavailable"),
    }
    let mut body = response.json::<Value>().await.map_err(|_| "unavailable")?;
    if body["protocol_version"].as_u64() != Some(VERSION.into()) {
        return Err("incompatible");
    }
    if !body["result"].is_object() {
        return Err("unavailable");
    }
    Ok(body["result"].take())
}

pub(super) fn valid_matches(value: &Value, q: &Query) -> bool {
    let Some(rows) = value["matches"].as_array() else {
        return false;
    };
    let expected = json!(q.line);
    rows.len() <= q.limit.unwrap_or(5)
        && rows.iter().all(|row| {
            row["line"] == expected
                && row["document"]
                    .as_str()
                    .is_some_and(|s| Uuid::parse_str(s).is_ok())
                && row["section"].as_i64().is_some_and(|n| n > 0)
                && row["version"].as_i64().is_some_and(|n| n > 0)
                && row["title"].is_string()
                && row["heading"].is_string()
                && row["excerpt"].is_string()
        })
        && (value["cursor"].is_null()
            || serde_json::from_value::<Cursor>(value["cursor"].clone()).is_ok())
}
