mod api;
mod cli;
mod ley;
mod remote;
mod skill;
mod sources;
#[cfg(test)]
mod tests;
mod viewer;
mod workspace;

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex},
};

use axum::{
    Extension, Router,
    extract::{Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::any,
};
use irminsul::{model::*, store};
use rmcp::{
    ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::CallToolResult,
    tool, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use store::Lookup;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Agent {
    name: String,
    token: String,
}

type McpService = StreamableHttpService<Akasha, LocalSessionManager>;

#[derive(Clone)]
struct HttpAgent {
    name: String,
    mcp: McpService,
}

fn valid_token(token: &str) -> bool {
    token.len() >= 32 && token.bytes().all(|b| b.is_ascii_graphic())
}

// stdio はローカルの起動者を信頼する。HTTP の認証設定とは別に明示的に許可する。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalAgent {
    name: String,
}

#[derive(Clone)]
struct Akasha {
    db: Arc<Mutex<Connection>>,
    actor: String,
    tool_router: ToolRouter<Self>,
}

impl Akasha {
    fn new(db: Arc<Mutex<Connection>>, actor: String) -> Self {
        Self {
            db,
            actor,
            tool_router: Self::tool_router(),
        }
    }

    async fn execute(
        &self,
        operation: impl FnOnce(&mut Connection, &str) -> Result<Value, store::Error> + Send + 'static,
    ) -> CallToolResult {
        match run_store(self.db.clone(), self.actor.clone(), operation).await {
            Ok(data) => CallToolResult::structured(data),
            Err(err) => CallToolResult::structured_error(err.body()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum ExecutionError {
    #[error("storage_error")]
    Unavailable,
    #[error(transparent)]
    Store(#[from] store::Error),
}

impl ExecutionError {
    fn body(&self) -> Value {
        match self {
            Self::Store(store::Error::UnknownEntity(id)) => {
                json!({"error":"unknown_entity_id","entity_id":id})
            }
            Self::Store(store::Error::DuplicateEntity(id)) => {
                json!({"error":"duplicate_entity_id","entity_id":id})
            }
            _ => json!({"error":self.to_string()}),
        }
    }
}

async fn run_store(
    db: Arc<Mutex<Connection>>,
    actor: String,
    operation: impl FnOnce(&mut Connection, &str) -> Result<Value, store::Error> + Send + 'static,
) -> Result<Value, ExecutionError> {
    tokio::task::spawn_blocking(move || {
        let mut db = db.lock().map_err(|_| ExecutionError::Unavailable)?;
        Ok(operation(&mut db, &actor)?)
    })
    .await
    .map_err(|_| ExecutionError::Unavailable)?
}

#[tool_router]
impl Akasha {
    #[tool(
        description = "利用者の新しい事実・状態変化・判断理由・重要な一次観測を出典付きで記録する（明示依頼だけでなく会話中の自律蓄積にも使う。成功後に記録内容を短く報告する）。topicは任意。aliasesはtopicの別名専用。対象の別名はMCPでは追加できず、ローカルCLIのentity-editで設定する。呼称はmentions、確認済み対象UUIDはentity_ids。単発の発生・観測はfact.occurred_at、状態の開始はvalid_fromにRFC3339で指定する。再送時は同じrequest_idで同じ入力を送る。",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_record(&self, Parameters(req): Parameters<Record>) -> CallToolResult {
        self.execute(move |db, actor| store::record(db, actor, req))
            .await
    }

    #[tool(
        description = "記録・対象・別名・Wikiの部分一致検索。未反映記録・確認事項・pending_sourcesも読む。atは指定時点の状態と出来事、historyは撤回を含む申告履歴。",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_search(&self, Parameters(req): Parameters<Search>) -> CallToolResult {
        self.execute(move |db, _| store::lookup(db, Lookup::Search(req)))
            .await
    }

    #[tool(
        description = "記録・対象・Wikiページ・節のUUID、スラッグ、別名から原文と出典を取得する。通常取得のreferenceで参照先を確認し、inactiveはcurrent_idsを再取得、ambiguousは候補を区別。ページ・節のUUIDは通常取得専用。evidenceで引用原文を確認。時点・履歴を指定する照会ではWikiを省く。depthは一意の対象のみ。通常は関連Wikiの有効な節とリンク・被リンク、未反映記録も返す。pending_sourcesは新版未確認。history=trueで訂正経緯を確認する。",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_get(&self, Parameters(req): Parameters<Get>) -> CallToolResult {
        self.execute(move |db, _| store::lookup(db, Lookup::Get(req)))
            .await
    }

    #[tool(
        description = "既知のキー1〜16件を同時点で取得。results の next_key は一意の後続。分割先や同名候補は選ばない。record_ids・evidence_ids・unreflected_ids は records、wiki_ids は wiki を ID で引く。時点・履歴指定は memory_get。",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_get_many(&self, Parameters(req): Parameters<GetMany>) -> CallToolResult {
        self.execute(move |db, _| store::get_many(db, req)).await
    }

    #[tool(
        description = "後続記録の対象は再指定する。切替時刻の訂正は後続のIDと前後の版でretimeする。読んだ版を指定して誤りの訂正、状況変化、撤回、誤撤回の復帰を反映する。version_conflict時は再取得して判断し、already_withdrawn・not_withdrawn・has_successor・forgotten_claim・missing_claim_salt時は再試行せず履歴やDB状態を確認する。",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn memory_correct(&self, Parameters(req): Parameters<Correct>) -> CallToolResult {
        self.execute(move |db, actor| store::correct(db, actor, req))
            .await
    }
}

type SetupError = Box<dyn std::error::Error>;

fn prepare(mut db: Connection) -> Result<Arc<Mutex<Connection>>, SetupError> {
    // 旧スキーマ DB を拒否する前に WAL 化でヘッダを書き換えない。
    store::configure_connection(&db)?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version == 0 {
        let objects: i64 =
            db.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
        if objects != 0 {
            return Err("unexpected non-empty database with schema version 0".into());
        }
        store::migrate(&mut db)?;
    } else if version < store::SCHEMA {
        return Err(format!(
            "expected schema {}. For older versions, use backup and restore into a new directory",
            store::SCHEMA
        )
        .into());
    } else if version > store::SCHEMA {
        return Err(store::Error::Schema.into());
    } else {
        store::ensure_forget_meta(&db)?;
        store::enable_wal(&db)?;
    }
    Ok(Arc::new(Mutex::new(db)))
}

type HttpAgents = Arc<HashMap<sha2::digest::Output<Sha256>, HttpAgent>>;

async fn authenticate(
    State(agents): State<HttpAgents>,
    mut request: Request,
    next: Next,
) -> Response {
    let auth = request.headers_mut().remove(AUTHORIZATION);
    let agent = auth
        .as_ref()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|token| agents.get(&Sha256::digest(token)));
    let Some(agent) = agent else {
        return (StatusCode::UNAUTHORIZED, [("www-authenticate", "Bearer")]).into_response();
    };
    request.extensions_mut().insert(agent.clone());
    next.run(request).await
}

fn app(
    db: Connection,
    agents: Vec<Agent>,
    enable_api: bool,
    allowed_mcp_hosts: &[String],
) -> Result<Router, SetupError> {
    let mut names = HashSet::new();
    let mut services = HashMap::new();
    if agents.is_empty() {
        return Err("no agents configured".into());
    }
    for agent in &agents {
        if agent.name.trim().is_empty() || !names.insert(&agent.name) || !valid_token(&agent.token)
        {
            return Err("invalid agent name or token".into());
        }
    }
    let db = prepare(db)?;
    for agent in agents {
        let server = Akasha::new(db.clone(), agent.name.clone());
        let mut config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .enforce_origin_validation();
        // リバースプロキシは外部の Host を転送する。既定のループバックに指定分だけを足す。
        config.allowed_hosts.extend_from_slice(allowed_mcp_hosts);
        let mcp =
            StreamableHttpService::new(move || Ok(server.clone()), Default::default(), config);
        if services
            .insert(
                Sha256::digest(agent.token),
                HttpAgent {
                    name: agent.name,
                    mcp,
                },
            )
            .is_some()
        {
            return Err("duplicate token".into());
        }
    }
    let router = Router::new().route(
        "/mcp",
        any(
            |Extension(agent): Extension<HttpAgent>, request: Request| async move {
                agent.mcp.handle(request).await.into_response()
            },
        ),
    );
    let router = if enable_api {
        router.merge(api::router(db))
    } else {
        router
    };
    Ok(router.layer(middleware::from_fn_with_state(
        Arc::new(services),
        authenticate,
    )))
}

fn local_actor(dir: &Path) -> Result<String, SetupError> {
    let bytes = workspace::read_private_file(&dir.join("stdio.json"))?;
    let agent: LocalAgent = serde_json::from_slice(&bytes).map_err(
        |_| "invalid stdio.json: expected only {name}. All connections have full memory access.",
    )?;
    if agent.name.trim().is_empty() {
        return Err("empty stdio agent name".into());
    }
    Ok(agent.name)
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn parse_listen(raw: &str) -> Result<std::net::SocketAddr, SetupError> {
    let addr: std::net::SocketAddr = raw
        .parse()
        .map_err(|_| format!("invalid listen address: {raw}"))?;
    if !addr.ip().is_loopback() {
        return Err("HTTP server only binds to loopback addresses".into());
    }
    Ok(addr)
}

fn parse_mcp_host(raw: &str) -> Result<String, SetupError> {
    const ERROR: &str = "--allow-host requires an exact MCP host or host:port";
    let authority: axum::http::uri::Authority = raw.parse().map_err(|_| ERROR)?;
    if authority.host().is_empty()
        || raw.contains(['@', '*'])
        || (raw.len() > authority.host().len() && authority.port_u16().is_none())
    {
        return Err(ERROR.into());
    }
    Ok(authority.to_string())
}

fn run() -> Result<(), SetupError> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [group, operation, path] = args.as_slice()
        && group == "ley"
        && operation == "compare"
    {
        return ley::client::compare(workspace::data_dir(Path::new(path))?);
    }
    if matches!(args.as_slice(), [flag] if flag == "--help" || flag == "-h") {
        println!("{}", cli::USAGE);
        return Ok(());
    }
    if args
        .first()
        .and_then(|s| s.to_str())
        .is_some_and(cli::is_command)
    {
        let args: Vec<_> = args
            .iter()
            .map(|s| s.to_str().ok_or("expected UTF-8 arguments"))
            .collect::<Result<_, _>>()?;
        println!("{}", cli::run(&args)?);
        return Ok(());
    }
    let mut stdio = false;
    let mut http = false;
    let mut enable_api = false;
    let mut allowed_mcp_hosts = Vec::new();
    let mut listen: Option<String> = None;
    let mut path = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--stdio" {
            stdio = true;
        } else if arg == "--http" {
            http = true;
        } else if arg == "--api" {
            enable_api = true;
        } else if arg == "--allow-host" {
            let value = iter
                .next()
                .and_then(|v| v.to_str())
                .ok_or("--allow-host requires an exact MCP host or host:port")?;
            allowed_mcp_hosts.push(parse_mcp_host(value)?);
        } else if arg == "--listen" {
            let value = iter
                .next()
                .and_then(|v| v.to_str())
                .ok_or("--listen requires an address such as 127.0.0.1:8765")?;
            listen = Some(value.to_owned());
        } else if path.is_none() {
            path = Some(arg);
        } else {
            return Err(cli::USAGE.into());
        }
    }
    let Some(path) = path else {
        return Err(cli::USAGE.into());
    };
    if stdio && (http || enable_api || listen.is_some() || !allowed_mcp_hosts.is_empty()) {
        return Err("cannot use --stdio with HTTP server options".into());
    }
    let listen = if stdio {
        None
    } else {
        let raw = listen
            .or_else(|| std::env::var("IRMINSUL_LISTEN").ok())
            .unwrap_or_else(|| "127.0.0.1:8765".to_owned());
        Some(parse_listen(&raw)?)
    };
    let dir = workspace::data_dir(Path::new(path))?;
    serve(&dir, stdio, listen, enable_api, &allowed_mcp_hosts)
}

#[tokio::main]
async fn serve(
    dir: &Path,
    stdio: bool,
    listen: Option<std::net::SocketAddr>,
    enable_api: bool,
    allowed_mcp_hosts: &[String],
) -> Result<(), SetupError> {
    let database = dir.join(workspace::DB);
    if stdio {
        let actor = local_actor(dir)?;
        let db = prepare(Connection::open(database)?)?;
        let server = Akasha::new(db, actor);
        server
            .serve(rmcp::transport::stdio())
            .await?
            .waiting()
            .await?;
        return Ok(());
    }
    let bytes = workspace::read_private_file(&dir.join("agents.json"))?;
    let agents = serde_json::from_slice(&bytes)
        .map_err(|_| "invalid agents.json: expected an array of {name, token}. All connections have full memory access.")?;
    let router = app(
        Connection::open(database)?,
        agents,
        enable_api,
        allowed_mcp_hosts,
    )?;
    let addr = listen.expect("HTTP mode requires a listen address");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    eprintln!("Irminsul http://{bound}/mcp");
    if enable_api {
        eprintln!("Irminsul JSON API http://{bound}{}", api::PATH);
    }
    axum::serve(listener, router).await?;
    Ok(())
}
