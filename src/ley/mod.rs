//! Each line has a private archive and an independently readable publication.
mod catalog;
pub(crate) mod client;
pub(crate) mod protocol;
pub(crate) mod reviews;
mod service;
#[cfg(test)]
mod tests;

use crate::{SetupError, workspace};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

type Result<T, E = SetupError> = std::result::Result<T, E>;
const HELP: &str = "ley init <new-admin-dir> <new-public-dir>
ley stage <admin> <document-uuid> <title> <file.md>
ley preview <admin> <document-uuid> <version>
ley publish <admin> <document-uuid> <version>
ley stop <admin> <document-uuid> <version>
ley dream <admin>                  Read published evidence and grounded nodes
ley kinds <admin> <keyword>        Find up to 20 line-local relation definitions
ley kind-edit <admin>              Edit a line-local definition from stdin
ley compile <admin>                Approve a JSON batch of grounded nodes from stdin
ley retract <admin> <node-uuid>    Withdraw a node and its dependents
ley serve <public> <addr:port> [allowed-mcp-host]
ley compare <personal-dir>         Read-only stdio MCP
ley compare-serve <personal-dir> <addr:port> [allowed-mcp-host]
                                  Read-only remote comparison MCP
ley search <personal-dir>          Read JSON from stdin
ley track <personal-dir>           Register a decision and its evidence from stdin
ley decisions <personal-dir>       Inspect private review references and their state
ley review <personal-dir>          Recheck tracked decisions
ley watch <personal-dir> <seconds> Periodically recheck decisions until stopped
ley retire <personal-dir> <id> <version>";
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Citation {
    /// 地脈 UUID
    pub(crate) line: Uuid,
    /// 資料 UUID
    pub(crate) document: Uuid,
    /// 引用した版
    pub(crate) version: i64,
    /// 版内の節番号 (1 から)
    pub(crate) section: i64,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Query {
    line: Uuid,
    keyword: String,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    cursor: Option<Cursor>,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Cursor {
    generation: Uuid,
    offset: i64,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Read {
    Search(Query),
    Get(Citation),
    Map { line: Uuid },
}
fn input<T: serde::de::DeserializeOwned>() -> Result<T> {
    Ok(serde_json::from_reader(io::stdin().lock())?)
}
pub fn run(args: &[&str]) -> Result<Value> {
    match args {
        ["help"] | [] => Ok(json!({"usage":HELP})),
        ["init", admin, public] => catalog::init(Path::new(admin), Path::new(public)),
        [mode @ ("serve" | "compare-serve"), dir, addr, hosts @ ..] if hosts.len() <= 1 => {
            let dir = workspace::data_dir(Path::new(dir))?;
            let addr = crate::parse_listen(addr)?;
            let host = hosts
                .first()
                .map(|h| crate::parse_mcp_host(h))
                .transpose()?;
            if *mode == "compare-serve" {
                service::compare_serve(dir, addr, host)
            } else {
                service::serve(dir, addr, host)
            }
        }
        [op, dir, rest @ ..] => {
            let path = workspace::data_dir(Path::new(dir))?;
            match (*op, rest) {
                ("search", []) => client::search_cli(path, input()?),
                ("track", []) => reviews::track(&path, input()?),
                ("decisions", []) => reviews::list(&path),
                ("review", []) => reviews::review(&path),
                ("watch", [seconds]) => reviews::watch(&path, seconds.parse()?),
                ("retire", [id, v]) => reviews::retire(&path, id.parse()?, v.parse()?),
                _ => catalog::manage(&path, op, rest),
            }
        }
        _ => Err(HELP.into()),
    }
}
