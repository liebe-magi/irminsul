use crate::{SetupError, local_actor, remote, skill, sources, workspace};
use irminsul::{
    dreaming, entities,
    model::{Get, GetMany, Search},
    relations,
    store::{self, Lookup},
    vocabulary, wiki,
};
use serde_json::Value;
use std::{io, path::Path};

pub const USAGE: &str = "\
irminsul [--stdio | --http [--api] [--listen <addr:port>] [--allow-host <host[:port]>]] <data-directory>
                                               Start MCP (default: HTTP 127.0.0.1:8765)
                                               --api also enables the JSON API on the HTTP listener
                                               --allow-host adds a Host forwarded by a reverse proxy
irminsul init <new-directory> <name>           Create a local stdio workspace
irminsul ley <command>                         Isolated Ley Lines (ley help)
irminsul restore <backup> <new-directory> <name>
irminsul version                               Show server version, schema, and Skill hashes
irminsul skill show [irminsul | remote | dreaming]
irminsul skill check <file> [irminsul | remote | dreaming]
irminsul remote search <query> [--history | --at <RFC3339>]
irminsul remote inspect-many <key>...          Resolve 1-16 current references
irminsul remote inspect <key> [--history | [--at <RFC3339>] [--depth 1..3]]
irminsul remote record | correct               Read arguments from stdin; uses IRMINSUL_REMOTE_URL
                                               and IRMINSUL_REMOTE_TOKEN_FILE for all remote commands
irminsul [--dir <data-directory>] <command>    Default: working directory

  stats | check [--full] | backup [--output <path>]
  source-register <key>                         Register a file relative to sources/
  source-index [--verify]                       List latest versions and review status
  source-inspect <id>                           Show version history and linked memories
  source-read <id> <version>                    Read verified Markdown
  source-finish <id> <version>                  Mark a verified version reviewed
  source-relocate <id> <version> <key>          Update location after moving a file
  wiki-edit                                     Publish a batch of pages and sections from stdin
  wiki-review <page-id>                         Read current editorial decisions and tokens
  wiki-review                                   Apply decisions for one page from stdin
  wiki-history <page-id>                        Read local editorial history, including old text
  wiki-index                                    List topics and page freshness
  dream-round <discover|decisions|pages> [--start <lock>]   Preview or reserve a rotation batch
  finish-round <discover|decisions|pages> <lock>            Confirm a batch with JSON on stdin
  wiki-serve --login <tailscale-login> [--listen <addr:port>] [--home <page-uuid>]
                                                Serve the read-only Wiki behind Tailscale Serve
  wiki-publish                                  Read one Wiki page as JSON from stdin
  wiki-unpublish <topic>                        Remove only the published page
  relation-index [--history] [--id <id>] [--entity <id> [--other <id>]] [--state <state>]
                 [--kind <name> [--impact [--target <name>]]] [--limit <n>] [--offset <n>]
  relation-kinds [--query <text> | --kind <name> [--history]] [--limit <n>] [--offset <n>]
  relation-kind-edit                           Update a local vocabulary entry from stdin
  relation-edit                                Read a local relation edit as JSON from stdin
  entity-index                                 List entities and memories needing identification
  entity-edit                                  Read a local entity edit as JSON from stdin
  topic-rename <old> <new>                      Rename topic and keep old slug as alias
  alias-remove <alias> <topic>                  Remove an alias from a topic
  dream-review <structure|reflection|vocabulary> Inspect the next review batch without advancing
  finish-review <structure|reflection|vocabulary> <token>  Acknowledge a review batch
  changes --since-last-dream                    Up to 100 changes, no acknowledgement
  finish-dream <after> <through> <token>        Mark the reviewed range complete
  dream-lock [--ttl <seconds>]                  Acquire a cooperative Dreaming lock (1..604800s, default 1800s)
  dream-lock --renew <token> [--ttl <seconds>]  Extend an existing Dreaming lock
  dream-unlock <token> | --force [--allow-active]
                                                Release the cooperative Dreaming lock
  inspect-many <key>...                         Resolve 1-16 current references
  inspect <key> [--history | [--at <RFC3339>] [--depth 1..3]]
  search <query> [--history | --at <RFC3339>]
  record | correct                              Read one MCP arguments object from stdin
  forget <id> [--chain] [--dry-run [--audit-terms]] [--reason <text> --yes]
                                                Irreversibly delete memory (run backup and --dry-run first; --yes required)";

pub fn is_command(arg: &str) -> bool {
    matches!(
        arg,
        "init"
            | "ley"
            | "restore"
            | "version"
            | "skill"
            | "remote"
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
            | "wiki-edit"
            | "wiki-history"
            | "wiki-review"
            | "wiki-index"
            | "wiki-serve"
            | "wiki-publish"
            | "wiki-unpublish"
            | "relation-index"
            | "relation-kinds"
            | "relation-kind-edit"
            | "relation-edit"
            | "entity-index"
            | "entity-edit"
            | "topic-rename"
            | "alias-remove"
            | "dream-review"
            | "dream-round"
            | "finish-round"
            | "finish-review"
            | "changes"
            | "finish-dream"
            | "dream-lock"
            | "dream-unlock"
            | "inspect-many"
            | "inspect"
            | "search"
            | "record"
            | "correct"
            | "forget"
    )
}

fn relation_list(
    db: &rusqlite::Connection,
    kinds: bool,
    mut args: &[&str],
) -> Result<Value, SetupError> {
    let mut opts = relations::IndexOptions::default();
    let mut query = None;
    let mut seen = std::collections::HashSet::new();
    while let Some((&flag, rest)) = args.split_first() {
        if !seen.insert(flag) {
            return Err(store::Error::Invalid.into());
        }
        args = rest;
        match flag {
            "--history" => opts.history = true,
            "--impact" if !kinds => opts.impact = true,
            _ => {
                let (&value, rest) = args.split_first().ok_or(store::Error::Invalid)?;
                args = rest;
                match flag {
                    "--kind" => opts.kind = Some(value),
                    "--limit" => opts.limit = Some(value.parse()?),
                    "--offset" => opts.offset = value.parse()?,
                    "--query" if kinds => query = Some(value),
                    "--id" if !kinds => opts.id = Some(value.parse()?),
                    "--entity" if !kinds => opts.entity = Some(value.parse()?),
                    "--other" if !kinds => opts.other = Some(value.parse()?),
                    "--state" if !kinds => opts.state = Some(value),
                    "--target" if !kinds => opts.target = Some(value),
                    _ => return Err(store::Error::Invalid.into()),
                }
            }
        }
    }
    if kinds {
        if opts.kind.is_some() && !opts.history && (opts.limit.is_some() || opts.offset != 0) {
            return Err(store::Error::Invalid.into());
        }
        Ok(vocabulary::list(
            db,
            query,
            opts.kind,
            opts.history,
            opts.limit.unwrap_or(if query.is_some() { 5 } else { 25 }),
            opts.offset,
        )?)
    } else {
        if seen.contains("--offset") {
            opts.limit.get_or_insert(25);
        }
        Ok(relations::filtered_index(db, opts)?)
    }
}

const FORGET_FLAGS: &[&str] = &["--chain", "--dry-run", "--reason", "--yes", "--audit-terms"];

struct ForgetArgs<'a> {
    id: &'a str,
    chain: bool,
    dry_run: bool,
    audit_terms: bool,
    reason: Option<&'a str>,
}

fn parse_forget<'a>(args: &'a [&'a str]) -> Result<ForgetArgs<'a>, SetupError> {
    let [id, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let mut chain = false;
    let mut dry_run = false;
    let mut audit_terms = false;
    let mut confirmed = false;
    let mut reason = None;
    let mut iter = rest.iter();
    while let Some(&flag) = iter.next() {
        match flag {
            "--chain" => {
                if chain {
                    return Err("duplicate --chain flag".into());
                }
                chain = true;
            }
            "--dry-run" => {
                if dry_run {
                    return Err("duplicate --dry-run flag".into());
                }
                dry_run = true;
            }
            "--audit-terms" => {
                if audit_terms {
                    return Err("duplicate --audit-terms flag".into());
                }
                audit_terms = true;
            }
            "--yes" => {
                if confirmed {
                    return Err("duplicate --yes flag".into());
                }
                confirmed = true;
            }
            "--reason" => {
                if reason.is_some() {
                    return Err("duplicate --reason flag".into());
                }
                let value = iter.next().ok_or("--reason requires text")?;
                if FORGET_FLAGS.contains(value) {
                    return Err("--reason requires text, not another flag".into());
                }
                reason = Some(*value);
            }
            _ => return Err(USAGE.into()),
        }
    }
    if !dry_run {
        if audit_terms {
            return Err("--audit-terms requires --dry-run".into());
        }
        if reason.is_none() {
            return Err("forget requires --reason <text> (or use --dry-run to preview)".into());
        }
        if !confirmed {
            return Err(
                "forget is irreversible; run backup and --dry-run first, then pass --yes to execute"
                    .into(),
            );
        }
    }
    Ok(ForgetArgs {
        id,
        chain,
        dry_run,
        audit_terms,
        reason,
    })
}

pub fn many_args(keys: &[&str]) -> Result<GetMany, SetupError> {
    if !(1..=16).contains(&keys.len()) || keys.iter().any(|key| key.starts_with("--")) {
        return Err(USAGE.into());
    }
    Ok(GetMany {
        keys: keys.iter().map(|k| k.to_string()).collect(),
    })
}

pub fn lookup_args(command: &str, key: &str, flags: &[&str]) -> Result<Lookup, SetupError> {
    let (flags, depth) = match flags {
        [rest @ .., "--depth", depth] | ["--depth", depth, rest @ ..] if command == "inspect" => {
            (rest, Some(depth.parse()?))
        }
        _ => (flags, None),
    };
    let (at, history) = match flags {
        [] => (None, false),
        ["--history"] => (None, true),
        ["--at", time] => (Some(time.parse()?), false),
        _ => return Err(USAGE.into()),
    };
    let key = key.to_owned();
    Ok(if command == "inspect" {
        Lookup::Get(Get {
            key,
            at,
            history,
            depth,
        })
    } else {
        Lookup::Search(Search {
            query: key,
            at,
            history,
            ley_lines: [],
        })
    })
}

pub fn run(args: &[&str]) -> Result<Value, SetupError> {
    let (dir, args) = match args {
        ["ley", rest @ ..] => return crate::ley::run(rest),
        ["init", dir, actor] => return workspace::initialize(Path::new(dir), actor, None),
        ["restore", src, dir, actor] => {
            return workspace::initialize(Path::new(dir), actor, Some(Path::new(src)));
        }
        ["version"] => return Ok(skill::version_info()),
        ["skill", "show"] => return skill::show("irminsul"),
        ["skill", "show", kind] => return skill::show(kind),
        ["skill", "check", path] => return skill::check_file(Path::new(path), "irminsul"),
        ["skill", "check", path, kind] => return skill::check_file(Path::new(path), kind),
        ["remote", rest @ ..] => return remote::run(rest),
        ["--dir", dir, rest @ ..] => (*dir, rest),
        _ => (".", args),
    };
    let dir = workspace::data_dir(Path::new(dir))?;
    if let ["wiki-serve", options @ ..] = args {
        crate::viewer::serve(dir.join(workspace::DB), options)?;
        return Ok(Value::Null);
    }
    let forget_args = if matches!(args.first(), Some(&"forget")) {
        Some(parse_forget(&args[1..])?)
    } else {
        None
    };
    let writable = matches!(
        args,
        ["record"
            | "correct"
            | "wiki-publish"
            | "wiki-edit"
            | "wiki-review"
            | "entity-edit"
            | "relation-edit"
            | "relation-kind-edit"]
            | ["wiki-unpublish" | "source-register", _]
            | ["finish-dream", _, _, _]
            | [
                "finish-review" | "source-finish" | "topic-rename" | "alias-remove",
                _,
                _
            ]
            | ["source-relocate", _, _, _]
    ) || forget_args.as_ref().is_some_and(|args| !args.dry_run);
    let mut db = workspace::open(&dir.join(workspace::DB), writable)?;
    match args {
        ["check"] => return workspace::check(&db, false),
        ["check", "--full"] => return workspace::check(&db, true),
        ["backup"] => return workspace::backup(&dir, &db, None),
        ["backup", "--output", output] => {
            return workspace::backup(&dir, &db, Some(Path::new(output)));
        }
        ["dream-lock"] => return workspace::dream_lock(&dir, &local_actor(&dir)?, None),
        ["dream-lock", "--ttl", secs] => {
            return workspace::dream_lock(&dir, &local_actor(&dir)?, Some(secs.parse()?));
        }
        ["dream-lock", "--renew", token] => {
            local_actor(&dir)?;
            return workspace::dream_lock_renew(&dir, token, None);
        }
        ["dream-lock", "--renew", token, "--ttl", secs] => {
            local_actor(&dir)?;
            return workspace::dream_lock_renew(&dir, token, Some(secs.parse()?));
        }
        ["dream-unlock", "--force"] => {
            local_actor(&dir)?;
            return workspace::dream_unlock(&dir, None, true, false);
        }
        ["dream-unlock", "--force", "--allow-active"]
        | ["dream-unlock", "--allow-active", "--force"] => {
            local_actor(&dir)?;
            return workspace::dream_unlock(&dir, None, true, true);
        }
        ["dream-unlock", token] => {
            local_actor(&dir)?;
            return workspace::dream_unlock(&dir, Some(token), false, false);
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
    if writable {
        store::ensure_forget_meta(&db)?;
        store::enable_wal(&db)?;
    }
    let value = match args {
        [cmd @ ("relation-index" | "relation-kinds"), rest @ ..] => {
            relation_list(&db, *cmd == "relation-kinds", rest)?
        }
        ["relation-kind-edit"] => vocabulary::edit(
            &mut db,
            &local_actor(&dir)?,
            serde_json::from_reader(io::stdin().lock())?,
        )?,
        ["relation-edit"] => irminsul::relations::edit(
            &mut db,
            &local_actor(&dir)?,
            serde_json::from_reader(io::stdin().lock())?,
        )?,
        ["entity-index"] => entities::index(&db)?,
        ["entity-edit"] => entities::edit(
            &mut db,
            &local_actor(&dir)?,
            serde_json::from_reader(io::stdin().lock())?,
        )?,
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
        ["wiki-edit"] => irminsul::articles::edit(
            &mut db,
            &local_actor(&dir)?,
            serde_json::from_reader(io::stdin().lock())?,
        )?,
        ["wiki-review", id] => irminsul::articles::editorial::inspect(&mut db, id.parse()?)?,
        ["wiki-review"] => irminsul::articles::editorial::apply(
            &mut db,
            &local_actor(&dir)?,
            serde_json::from_reader(io::stdin().lock())?,
        )?,
        ["wiki-history", id] => irminsul::articles::history(&db, id.parse()?)?,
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
        ["dream-review", mode] => dreaming::review(&mut db, mode, None)?,
        ["dream-round", mode] => return workspace::rounds::run(&dir, &mut db, mode, None, None),
        ["dream-round", mode, "--start", lock] => {
            return workspace::rounds::run(&dir, &mut db, mode, Some(lock), None);
        }
        ["finish-round", mode, lock] => {
            return workspace::rounds::run(
                &dir,
                &mut db,
                mode,
                Some(lock),
                Some(serde_json::from_reader(io::stdin().lock())?),
            );
        }
        ["finish-review", mode, token] => {
            local_actor(&dir)?;
            dreaming::review(&mut db, mode, Some(token))?
        }
        ["changes", "--since-last-dream"] => dreaming::changes(&db)?,
        ["finish-dream", after, through, token] => dreaming::finish(
            &mut db,
            &local_actor(&dir)?,
            after.parse()?,
            through.parse()?,
            token,
        )?,
        ["inspect-many", keys @ ..] => store::get_many(&db, many_args(keys)?)?,
        [command @ ("inspect" | "search"), key, flags @ ..] => {
            store::lookup(&db, lookup_args(command, key, flags)?)?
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
        ["forget", ..] => {
            let ForgetArgs {
                id,
                chain,
                dry_run,
                audit_terms,
                reason,
            } = forget_args.expect("parsed forget args");
            if audit_terms {
                return Ok(store::forget_audit_preview(&mut db, id.parse()?, chain)?);
            }
            let actor = if dry_run {
                String::new()
            } else {
                local_actor(&dir)?
            };
            store::forget(&mut db, &actor, id.parse()?, chain, dry_run, reason)?
        }
        _ => return Err(USAGE.into()),
    };
    Ok(value)
}
