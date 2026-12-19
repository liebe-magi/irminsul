use crate::{SetupError, local_actor, sources, workspace};
use irminsul::{
    dreaming,
    model::{Get, Search},
    store::{self, Lookup},
    wiki,
};
use serde_json::Value;
use std::{io, path::Path};

pub const USAGE: &str = "\
irminsul [--stdio | --http] <data-directory>   Start MCP (default: HTTP)
irminsul init <new-directory> <name>           Create a local stdio workspace
irminsul restore <backup> <new-directory> <name>
irminsul [--dir <data-directory>] <command>    Default: working directory

  stats | check | backup
  source-register <key>                         Register a file relative to sources/
  source-index [--verify]                       List latest versions and review status
  source-inspect <id>                           Show version history and linked memories
  source-read <id> <version>                    Read verified Markdown
  source-finish <id> <version>                  Mark a verified version reviewed
  source-relocate <id> <version> <key>          Update location after moving a file
  wiki-index                                    List topics and page freshness
  wiki-publish                                  Read one Wiki page as JSON from stdin
  wiki-unpublish <topic>                        Remove only the published page
  changes --since-last-dream                    Up to 100 changes, no acknowledgement
  finish-dream <after> <through>                Mark the reviewed range complete
  inspect <key> [--history | --at <RFC3339>]
  search <query> [--history | --at <RFC3339>]
  record | correct                              Read one MCP arguments object from stdin";

pub fn is_command(arg: &str) -> bool {
    matches!(
        arg,
        "init"
            | "restore"
            | "--dir"
            | "stats"
            | "check"
            | "backup"
            | "source-register"
            | "source-index"
            | "source-inspect"
            | "source-read"
            | "source-finish"
            | "source-relocate"
            | "wiki-index"
            | "wiki-publish"
            | "wiki-unpublish"
            | "changes"
            | "finish-dream"
            | "inspect"
            | "search"
            | "record"
            | "correct"
    )
}

pub fn run(args: &[&str]) -> Result<Value, SetupError> {
    let (dir, args) = match args {
        ["init", dir, actor] => return workspace::initialize(Path::new(dir), actor, None),
        ["restore", src, dir, actor] => {
            return workspace::initialize(Path::new(dir), actor, Some(Path::new(src)));
        }
        ["--dir", dir, rest @ ..] => (*dir, rest),
        _ => (".", args),
    };
    let dir = workspace::data_dir(Path::new(dir))?;
    let writable = matches!(
        args,
        ["record" | "correct" | "wiki-publish"]
            | ["wiki-unpublish" | "source-register", _]
            | ["finish-dream" | "source-finish", _, _]
            | ["source-relocate", _, _, _]
    );
    let mut db = workspace::open(&dir.join(workspace::DB), writable)?;
    match args {
        ["check"] => return workspace::check(&db),
        ["backup"] => return workspace::backup(&dir, &db),
        _ => (),
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? != store::SCHEMA {
        return Err(
            "expected schema 4. For older versions, use backup and restore into a new directory"
                .into(),
        );
    }
    let value = match args {
        ["stats"] => dreaming::stats(&db)?,
        ["source-register", key] => sources::register(&mut db, &dir, key, &local_actor(&dir)?)?,
        ["source-index"] | ["source-index", "--verify"] => {
            sources::index(&db, &dir, args.len() == 2)?
        }
        ["source-inspect", id] => sources::inspect(&db, id)?,
        ["source-read", id, version] => sources::read(&db, &dir, id, version.parse()?)?,
        ["source-finish", id, version] => {
            sources::finish(&mut db, &dir, id, version.parse()?, &local_actor(&dir)?)?
        }
        ["source-relocate", id, version, key] => {
            local_actor(&dir)?;
            sources::relocate(&mut db, &dir, id, version.parse()?, key)?
        }
        ["wiki-index"] => wiki::index(&db)?,
        ["wiki-unpublish", topic] => {
            local_actor(&dir)?;
            wiki::unpublish(&db, topic)?
        }
        ["wiki-publish"] => wiki::publish(
            &mut db,
            &local_actor(&dir)?,
            serde_json::from_reader(io::stdin().lock())?,
        )?,
        ["changes", "--since-last-dream"] => dreaming::changes(&db)?,
        ["finish-dream", after, through] => dreaming::finish(
            &mut db,
            &local_actor(&dir)?,
            after.parse()?,
            through.parse()?,
        )?,
        ["inspect" | "search", key, flags @ ..] => {
            let (at, history) = match flags {
                [] => (None, false),
                ["--history"] => (None, true),
                ["--at", time] => (Some(time.parse()?), false),
                _ => return Err(USAGE.into()),
            };
            let key = (*key).to_owned();
            let lookup = if args[0] == "inspect" {
                Lookup::Get(Get { key, at, history })
            } else {
                Lookup::Search(Search {
                    query: key,
                    at,
                    history,
                })
            };
            store::lookup(&db, lookup)?
        }
        ["record"] => store::record(
            &mut db,
            &local_actor(&dir)?,
            serde_json::from_reader(io::stdin().lock())?,
        )?,
        ["correct"] => store::correct(
            &mut db,
            &local_actor(&dir)?,
            serde_json::from_reader(io::stdin().lock())?,
        )?,
        _ => return Err(USAGE.into()),
    };
    Ok(value)
}
