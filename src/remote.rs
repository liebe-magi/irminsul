use crate::{
    SetupError,
    api::{self, MemoryRequest},
    cli, valid_token, workspace,
};
use reqwest::{Client, Url, redirect::Policy};
use serde_json::Value;
use std::{env, io, net::IpAddr, path::Path, time::Duration};

pub(crate) fn endpoint(raw: &str) -> Result<Url, SetupError> {
    let mut url = Url::parse(raw).map_err(|_| "invalid IRMINSUL_REMOTE_URL")?;
    let loopback = url.host_str().is_some_and(|host| {
        host.trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    });
    if url.host().is_none()
        || !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "IRMINSUL_REMOTE_URL must be an HTTPS origin (HTTP is allowed only for loopback IPs)"
                .into(),
        );
    }
    url.set_path(api::PATH);
    Ok(url)
}

#[tokio::main(flavor = "current_thread")]
pub async fn run(args: &[&str]) -> Result<Value, SetupError> {
    let input = match args {
        [command @ ("search" | "inspect"), key, flags @ ..] => {
            MemoryRequest::from(cli::lookup_args(command, key, flags)?)
        }
        ["inspect-many", keys @ ..] => MemoryRequest::GetMany(cli::many_args(keys)?),
        ["record"] => MemoryRequest::Record(serde_json::from_reader(io::stdin().lock())?),
        ["correct"] => MemoryRequest::Correct(serde_json::from_reader(io::stdin().lock())?),
        _ => return Err(cli::USAGE.into()),
    };
    let url = endpoint(&env::var("IRMINSUL_REMOTE_URL").map_err(|_| "set IRMINSUL_REMOTE_URL")?)?;
    let token_path = env::var_os("IRMINSUL_REMOTE_TOKEN_FILE")
        .filter(|path| !path.is_empty())
        .ok_or("set IRMINSUL_REMOTE_TOKEN_FILE")?;
    let token_bytes = workspace::read_private_file(Path::new(&token_path))?;
    let token = std::str::from_utf8(&token_bytes)
        .map_err(|_| "invalid remote token")?
        .trim_end_matches(['\r', '\n']);
    if !valid_token(token) {
        return Err("invalid remote token".into());
    }

    // A redirect must never forward credentials or a memory write to a different endpoint.
    let mut client = Client::builder()
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(30));
    if url.scheme() == "http" {
        client = client.no_proxy();
    }
    if let Some(ca_path) = env::var_os("IRMINSUL_REMOTE_CA_FILE") {
        let roots = reqwest::Certificate::from_pem_bundle(&std::fs::read(ca_path)?)?;
        if roots.is_empty() {
            return Err("IRMINSUL_REMOTE_CA_FILE contains no certificates".into());
        }
        client = client.tls_certs_only(roots);
    }
    let response = client
        .build()?
        .post(url)
        .bearer_auth(token)
        .json(&input)
        .send()
        .await
        .map_err(|e| format!("remote connection failed: {}", e.without_url()))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.json::<Value>().await.unwrap_or_default();
        let code = body["error"].as_str().filter(|code| {
            code.len() <= 64 && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        });
        let mut message = format!("remote HTTP {status}");
        if let Some(code) = code {
            message.push_str(": ");
            message.push_str(code);
            if matches!(code, "unknown_entity_id" | "duplicate_entity_id")
                && let Some(id) = body["entity_id"]
                    .as_str()
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
            {
                message.push_str(": ");
                message.push_str(&id.to_string());
            }
        }
        return Err(message.into());
    }
    let data: Value = response
        .json()
        .await
        .map_err(|_| "invalid remote response")?;
    let expected = match input {
        MemoryRequest::Search(_) | MemoryRequest::Get(_) => data["records"].is_array(),
        MemoryRequest::GetMany(_) => {
            data["results"].is_array() && data["records"].is_object() && data["wiki"].is_object()
        }
        MemoryRequest::Record(_) => data["id"].is_string(),
        MemoryRequest::Correct(_) => data["old"]["id"].is_string(),
    };
    if !expected {
        return Err("invalid remote response".into());
    }
    Ok(data)
}
