use crate::{SetupError, local_actor, skill, sources, workspace};
use irminsul::{
    dreaming,
    model::{Get, Search},
    store::{self, Lookup},
    wiki,
};
use serde_json::Value;
use std::{io, path::Path};

pub const USAGE: &str = "\
irminsul [--stdio | --http [--listen <addr:port>]] <data-directory>   Start MCP (default: HTTP 127.0.0.1:8765)
irminsul init <new-directory> <name>           Create a local stdio workspace
irminsul restore <backup> <new-directory> <name>
irminsul version                               Show server version, schema, and Skill hashes
irminsul skill show [irminsul | dreaming]      Show embedded Skill Markdown and SHA-256
irminsul skill check <file> [irminsul | dreaming]
irminsul [--dir <data-directory>] <command>    Default: working directory

  stats | check [--full] | backup [--output <path>]
  source-register <key>                         Register a file relative to sources/
  source-index [--verify]                       List latest versions and review status
  source-inspect <id>                           Show version history and linked memories
  source-read <id> <version>                    Read verified Markdown
  source-finish <id> <version>                  Mark a verified version reviewed
  source-relocate <id> <version> <key>          Update location after moving a file
  wiki-index                                    List topics and page freshness
  wiki-publish                                  Read one Wiki page as JSON from stdin
  wiki-unpublish <topic>                        Remove only the published page
  topic-rename <old> <new>                      Rename topic and keep old slug as alias
  alias-remove <alias> <topic>                  Remove an alias from a topic
  changes --since-last-dream                    Up to 100 changes, no acknowledgement
  finish-dream <after> <through>                Mark the reviewed range complete
  dream-lock                                    Acquire an exclusive Dreaming lock
  dream-unlock <token> | --force                Release the exclusive Dreaming lock
  inspect <key> [--history | --at <RFC3339>]
  search <query> [--history | --at <RFC3339>]
  record | correct                              Read one MCP arguments object from stdin
  forget <id> [--chain] --reason <text>         Physically delete memory and prevent re-import";

pub fn is_command(arg: &str) -> bool {
    matches!(
        arg,
        "init"
            | "restore"
            | "version"
            | "skill"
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
            | "topic-rename"
            | "alias-remove"
            | "changes"
            | "finish-dream"
            | "dream-lock"
            | "dream-unlock"
            | "inspect"
            | "search"
            | "record"
            | "correct"
            | "forget"
    )
}

pub fn run(args: &[&str]) -> Result<Value, SetupError> {
    let (dir, args) = match args {
        ["init", dir, actor] => return workspace::initialize(Path::new(dir), actor, None),
        ["restore", src, dir, actor] => {
            return workspace::initialize(Path::new(dir), actor, Some(Path::new(src)));
        }
        ["version"] => return Ok(skill::version_info()),
        ["skill", "show"] => return skill::show("irminsul"),
        ["skill", "show", kind] => return skill::show(kind),
        ["skill", "check", path] => return skill::check_file(Path::new(path), "irminsul"),
        ["skill", "check", path, kind] => return skill::check_file(Path::new(path), kind),
        ["--dir", dir, rest @ ..] => (*dir, rest),
        _ => (".", args),
    };
    let dir = workspace::data_dir(Path::new(dir))?;
    let writable = matches!(
        args,
        ["record" | "correct" | "wiki-publish"]
            | ["wiki-unpublish" | "source-register", _]
            | [
                "finish-dream" | "source-finish" | "topic-rename" | "alias-remove",
                _,
                _
            ]
            | ["source-relocate" | "forget", _, _, _]
            | ["forget", _, "--chain", "--reason", _]
    );
    let mut db = workspace::open(&dir.join(workspace::DB), writable)?;
    match args {
        ["check"] => return workspace::check(&db, false),
        ["check", "--full"] => return workspace::check(&db, true),
        ["backup"] => return workspace::backup(&dir, &db, None),
        ["backup", "--output", output] => {
            return workspace::backup(&dir, &db, Some(Path::new(output)));
        }
        ["dream-lock"] => return workspace::dream_lock(&dir, &local_actor(&dir)?),
        ["dream-unlock", "--force"] => {
            local_actor(&dir)?;
            return workspace::dream_unlock(&dir, None, true);
        }
        ["dream-unlock", token] => {
            local_actor(&dir)?;
            return workspace::dream_unlock(&dir, Some(token), false);
        }
        _ => (),
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? != store::SCHEMA {
        return Err(format!(
            "expected schema {}. For older versions, use backup and restore into a new directory",
            store::SCHEMA
        )
        .into());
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
        ["topic-rename", old, new] => {
            local_actor(&dir)?;
            store::rename_topic(&mut db, old, new)?
        }
        ["alias-remove", alias, topic] => {
            local_actor(&dir)?;
            store::remove_alias(&mut db, alias, topic)?
        }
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
        ["forget", id, "--reason", reason] => {
            store::forget(&mut db, &local_actor(&dir)?, id.parse()?, false, reason)?
        }
        ["forget", id, "--chain", "--reason", reason] => {
            store::forget(&mut db, &local_actor(&dir)?, id.parse()?, true, reason)?
        }
        _ => return Err(USAGE.into()),
    };
    Ok(value)
}
