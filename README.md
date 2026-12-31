# Irminsul

**English** | [日本語](README.ja.md)

![Irminsul — Long-Term Memory & Grounded Wiki for AI Agents](docs/assets/banner.jpg)

**A local, SQLite-backed long-term memory and grounded Wiki system for AI agents — with sources, timestamps, and revision history.**

Irminsul is a persistent source of truth shared across multiple AI agents and clients (Codex, Claude Code, Antigravity, T3 Code, etc.) for a single user. Implemented in Rust and SQLite, it runs locally as an **MCP server** and **CLI**.

> **Status**: v0.4.0 (schema v12). Ready for local personal use (remote exposure and automatic conversation ingestion are not yet in scope). Dual-licensed under `MIT OR Apache-2.0`.
>
> **Language note**: Design documents (`docs/`), bundled Skills, and generated workspace templates are currently written in Japanese. Modern LLMs handle them directly; English localization is left for future work.

---

## Why Irminsul?

When switching across AI clients and models, context about *when* something happened, *why* a decision was made, and *what was later corrected* gets lost. Flat notes or vector search alone cannot reliably answer questions like:

- *"When did I sell my previous camera, and do I still own it?"* (**time & state transitions**)
- *"What should I watch out for if I buy a replacement?"* (**past reasoning & source attribution**)
- *"Actually, the color I mentioned earlier was a mistake."* (**corrections & retractions**)

Irminsul stores individual memories in SQLite with **provenance, temporal semantics, and revision chains**, and serves curated, citation-backed **Wiki pages** alongside unreflected recent records. If no reason was recorded, agents report what is known instead of fabricating explanations.

---

## Relationship with P.A.I.M.O.N

The overall architecture is split across two companion repositories:

```text
Client A ─┐
          ├─ Selected profile ── Persona, rules, working memory, recall index
Client B ─┘    (P.A.I.M.O.N)
    │
    └─────── MCP ── Personal Irminsul ── Long-term memory, history & grounded Wiki
                       (Irminsul)
```

| Repository | Scope | Responsibility | Standalone use |
|---|---|---|---|
| **Irminsul** (this repo) | Per user | Source-backed facts, events, decisions, revision history, document editions, grounded Wiki (Layers 1–3) | **Yes** |
| [**P.A.I.M.O.N**](https://github.com/liebe-magi/paimon) | Per agent | Persona, behavioral rules, working memory handoff, startup memory index (Layer 4) | Yes (designed to pair with Irminsul for facts) |

- **Want shared long-term memory right away?** Start with **Irminsul alone** — the MCP server and bundled Skill work standalone.
- **Want the same agent persona and in-progress tasks across different clients?** Pair it with [**P.A.I.M.O.N**](https://github.com/liebe-magi/paimon).

See [Design Overview — P.A.I.M.O.N](docs/DESIGN.md#paimon) (Japanese) for the full responsibility boundary.

---

## Key Features

- **Provenance, temporal semantics, and revision chains**: Distinguishes point-in-time observations (`occurrence`) from ongoing states (`interval`), tracking corrections, state endings, retractions, and restorations with optimistic concurrency control.
- **Grounded Wiki + unreflected records**: Returns published Wiki pages together with unreflected records (`unreflected`) added since the last review and open `questions`. When a cited record is corrected or retracted, stale Wiki pages are automatically excluded from search.
- **Dreaming workflow for curation & Markdown migration**: Tracks source Markdown files by SHA-256 edition and review status so an agent can reconcile changes, extract facts with citations, and publish updated Wiki pages.
- **MCP (stdio & Streamable HTTP) + Skills over MCP**: Supports concurrent local clients against SQLite WAL mode and serves the official `irminsul` Skill over MCP or as a local file.
- **CLI-only irreversible forgetting**: Physical deletion (`forget`) is intentionally unavailable over MCP. It runs only from the local CLI with mandatory backup awareness, `--dry-run`, `--yes`, and tombstones that prevent accidental re-import.

---

## Explore the Wiki and Stellar Atlas

Open Irminsul to a constellation of your Wiki pages and entities. Select a star to explore its connections, or switch to the Wiki to search and read what Dreaming has published.

![Irminsul Stellar Atlas showing gold Wiki pages and blue entities connected across a star field](docs/assets/wiki-viewer-atlas.png)

From a Wiki page, open its graph to follow the links between sections, entities, and the original records. You can also expand the evidence directly beneath a section as you read.

![Irminsul Wiki showing an observatory guide, its table of contents, and a section's evidence toggle](docs/assets/wiki-viewer-page.png)

The screenshots show a fictional observatory in the Japanese-language viewer. The viewer is read-only and can be reached from a laptop or phone through Tailscale Serve. [Viewer setup](docs/wiki-viewer.md#1-接続と起動) (Japanese).

## Ley Lines

Publish selected Markdown documents to a separate, read-only MCP service. A private comparison session can search personal memories and selected collections together, cite a specific edition and section, and report unavailable collections. Automatic query forwarding is off by default for each collection. [Setup and operation](docs/ley-runtime.md) (Japanese).

---

## Quick Start

Requires macOS or Linux with Rust 1.89+ (or Nix Flakes + `direnv`). Examples below use standard POSIX shell (`bash` / `zsh`).

### 1. Build and initialize a workspace

```bash
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"

work="$(mktemp -d)"
irminsul init "$work/tree" "$(hostname)"
cd "$work/tree"
```

### 2. Record and inspect your first memory

`topic` is optional. Omit it to save a fact before you know where it belongs. Add `mentions` for unresolved names or `entity_ids` for confirmed entity UUIDs. Existing topics and their Wiki pages still work. To upgrade, [back up and restore to a fresh directory](#backup-schema-migration-and-explicit-forgetting).

```bash
printf '%s\n' '{"request_id":"2ab15b12-510b-428f-bacb-36f0b70a4314","topic":"camera-a","fact":{"text":"Camera color is white","source":{"kind":"statement","reference":"test-chat-1"}}}' | irminsul record
irminsul inspect camera-a --history
irminsul stats
irminsul check
```

This creates a local workspace containing `irminsul.sqlite3`, working directories (`sources/`, `wiki/`, `dreaming/`), and local Dreaming instructions (`AGENTS.md` and `.agents/skills/irminsul-dreaming/SKILL.md`).

---

## Connecting Clients via MCP

The MCP server provides five tools:

| MCP Tool | Purpose |
|---|---|
| `memory_record` | Record a fact, state change, decision, or observation with source (idempotent via `request_id`) |
| `memory_search` | Search records, topics, aliases, and Wiki pages (`at` for point-in-time, `history` for revision history) |
| `memory_get` | Fetch exact records, sources, related Wiki, and unreflected records by UUID, topic slug, or alias |
| `memory_get_many` | Resolve 1–16 known keys in one snapshot with shared records and Wiki pages. Use `inspect-many` or `remote inspect-many` from the CLI. |
| `memory_correct` | Apply a correction, state end, retraction, or restoration against a specific version (optimistic lock) |

Save an entity UUID to follow changes, a page UUID for a guide, or a section UUID for a specific explanation. Ordinary `memory_get` and `inspect` calls return the lookup status in `reference`. For a page or section, `evidence` includes the original records that still support it. If a record becomes inactive, follow `reference.current_ids` to check its successors. These lookups also work without Paimon.

### stdio transport (local machine, e.g. T3 Code)

No daemon process is needed when clients run on the same machine:

```bash
cargo build --release --locked
data_dir="$HOME/Library/Application Support/Irminsul/t3-test"
mkdir -p -m 700 "$(dirname "$data_dir")"
target/release/irminsul init "$data_dir" "$(hostname)"
install -m 700 target/release/irminsul "$data_dir/irminsul"
```

Register the MCP server in your client with:

- **Command**: absolute path to the installed `irminsul` binary
- **Args**: `--stdio` and the absolute path to `data_dir` (as two separate arguments)

All stdio connections pointing to the same directory share the same actor name and database. To distinguish multiple actors, use Streamable HTTP below.

### Streamable HTTP transport (multiple distinct actors)

```bash
data_dir="$(mktemp -d)"
token_a="$(openssl rand -hex 32)"
token_b="$(openssl rand -hex 32)"
printf '[{"name":"agent-a","token":"%s"},{"name":"agent-b","token":"%s"}]\n' "$token_a" "$token_b" > "$data_dir/agents.json"
chmod 600 "$data_dir/agents.json"
cargo run --locked -- --http --listen 127.0.0.1:8765 "$data_dir"
```

Point each MCP client to `http://127.0.0.1:8765/mcp` with `Authorization: Bearer <token>` (pass tokens via client secret settings, never paste them into chats).

For remote MCP over Tailscale Serve or another private HTTPS reverse proxy, pass the external host to `--allow-host` when starting Irminsul. Include a non-default HTTPS port, for example `--allow-host memory.example.net:18443`. See [MCP behind an HTTPS reverse proxy](docs/runtime.md#https-プロキシ経由の-mcp) (Japanese).

### Official `irminsul` Skill

The [`irminsul` Skill](.agents/skills/irminsul/SKILL.md) (Japanese) guides agents on source attribution, distinguishing corrections from state changes, and proactive recording.

- **Skills over MCP**: Clients supporting SEP-2640 can load `irminsul` directly from the MCP connection (both stdio and Streamable HTTP).
- **Local copy**: To install locally into another project, copy `.agents/skills/irminsul/SKILL.md` and check for drift after upgrades with `irminsul skill check`:

```bash
project=/path/to/your/project
mkdir -p "$project/.agents/skills/irminsul"
cp -n .agents/skills/irminsul/SKILL.md "$project/.agents/skills/irminsul/"
```

### Trust boundary

Every authorized client connected to a personal Irminsul instance can read, write, correct, and retract shared records (and read retracted history via `history: true`). **Only register trusted clients.** Legacy `permissions` fields are rejected at startup; see [Migrating legacy config](docs/runtime.md#旧設定からの移行) (Japanese).

## Connect from another computer without MCP

On the computer that holds the database, start `irminsul --http --api <data-directory>` with the usual `agents.json`. Irminsul listens on loopback. Put it behind a private HTTPS reverse proxy, such as Tailscale Serve, and give each trusted client its own token. This gives the remote CLI the same memory access as an MCP connection.

On the client computer, install the Irminsul binary and copy the [`irminsul-remote` Skill](.agents/skills/irminsul-remote/SKILL.md) into the client's local skills directory. Set these variables in the environment that launches the agent:

```bash
export IRMINSUL_REMOTE_URL=https://memory.example.net
export IRMINSUL_REMOTE_TOKEN_FILE="$HOME/.config/irminsul/remote.token"
irminsul remote search 'camera'
```

The token file contains one token and must be private (`chmod 600`). Use `remote inspect` for a topic, alias, or an entity, record, page, or section UUID. `remote record` and `remote correct` accept the same JSON as the local commands on stdin. See [server setup, TLS, and the API contract](docs/runtime.md#mcp-を使わない別端末からの接続) (Japanese).

---

## Detailed Usage

### Common CLI Commands

Omit `--dir <data-directory>` to operate on the current working directory.

| Command | Description |
|---|---|
| `irminsul init <dir> <name>` | Initialize a local stdio workspace, `AGENTS.md`, and Dreaming Skill |
| `irminsul stats` / `check [--full]` | Inspect counts, Wiki freshness, and SQLite / FTS5 integrity |
| `irminsul inspect-many <key>...` | Resolve 1–16 known references in one snapshot with shared records and Wiki pages |
| `irminsul inspect <key>` / `search <query>` | Query records, Wiki, history (`--history`), or point-in-time (`--at <RFC3339>`) |
| `irminsul record` / `correct` | Read one MCP-format JSON payload from stdin and apply it |
| `irminsul dream-review structure` / `irminsul dream-review reflection` | Inspect links, duplicates and open questions or revisit evidence across time. Each review resumes independently. |
| `irminsul dream-round <mode>` / `irminsul finish-round` | [Review older records, outstanding editorial decisions and whole articles](docs/runtime.md#記事の巡回) in independent batches. |
| `irminsul finish-review <mode> <token>` | Confirm the reviewed batch after checking the results and recording the decisions |
| `irminsul changes --since-last-dream` / `finish-dream <after> <through> <token>` | Fetch changes since the last Dreaming run. Advance the watermark once no Wiki candidates in the batch are unreviewed or require an update. |
| `irminsul dream-lock [--ttl <s> \| --renew <token>]` / `dream-unlock` | Acquire, extend, or release the cooperative Dreaming lock |
| `irminsul source-register` / `source-index` / `source-read` / `source-finish` | Register, verify, read, and mark reviewed Markdown editions under `sources/` |
| `irminsul wiki-edit` / `wiki-history <page-id>` | Publish [linked pages and versioned sections](docs/runtime.md#wiki-と未反映の記憶) in one batch or review local edits. Use `inspect` with a page or section UUID to follow links and backlinks. |
| `irminsul wiki-review <page-id>` / `wiki-review` | Read [editorial decisions](docs/wiki-review.md) and tokens, or submit JSON on stdin. Page checks and per-record decisions leave published text unchanged. |
| `irminsul wiki-index` / `wiki-publish` / `wiki-unpublish` | List, publish (JSON via stdin), or unpublish grounded Wiki pages |
| `irminsul wiki-serve --login <tailscale-login>` | Browse the read-only [graph and Wiki](docs/wiki-viewer.md) through Tailscale Serve. Set the Wiki home page with `--home <page-uuid>`. |
| `irminsul relation-kinds` / `relation-kind-edit` | Search and maintain the [relation vocabulary](docs/relation-vocabulary.md). Use `dream-review vocabulary` to review changes and examples. |
| `irminsul relation-index` / `relation-edit` | Review or edit [evidence-backed relations](docs/runtime.md#対象間の関係) locally. Use `inspect <entity-id> --depth 2` or MCP `memory_get` with `depth` to follow them in either direction. |
| `irminsul entity-index` / `entity-edit` | List entities and unresolved records, or [identify, rename, merge and unmerge entities](docs/runtime.md#対象の同定) locally via JSON on stdin |
| `irminsul topic-rename <old> <new>` / `alias-remove <alias> <topic>` | Rename a topic (preserving the old slug as an alias) or remove an alias |
| `irminsul backup [--output <path>]` / `restore <backup> <dir> <name>` | Create an online SQLite backup or restore/upgrade into a new directory |
| `irminsul forget <id> [--chain] [--dry-run] [--reason <text> --yes]` | Irreversibly delete a record (or revision chain) and its FTS/Wiki traces |
| `irminsul version` / `skill show` / `skill check <file>` | Print version, schema version, and verify bundled Skill hashes |

### Point-in-Time Observations vs. Ongoing States

```bash
printf '%s\n' '{"request_id":"f3ce444a-8222-4632-9c72-72897ef619c9","topic":"k72","fact":{"text":"Spotted binoculars in North Wing","occurred_at":"2025-05-03T12:00:00+09:00","source":{"kind":"observation","reference":"inspection-1"}}}' | irminsul record
printf '%s\n' '{"request_id":"d193ab70-449e-4bf7-804e-1f91380f76af","topic":"k72","valid_from":"2025-04-12T14:00:00+09:00","fact":{"text":"Owns binoculars","source":{"kind":"statement","reference":"chat-2"}}}' | irminsul record
irminsul inspect k72 --at 2025-05-03T12:00:00+09:00
irminsul inspect k72 --at 2025-05-03T12:00:01+09:00
```

- Records with `valid_from` have `temporal_kind: "interval"`. Records with only `occurred_at` have `temporal_kind: "occurrence"` (`status: "occurred"` in the past, `"scheduled"` in the future).
- Default queries return `current`, `occurred`, and `scheduled` records. Avoid filtering strictly on `status == "current"` if you want observations and scheduled events.

### Dreaming (Review, Markdown Migration, and Wiki Publishing)

Open the initialized workspace directory in your coding agent and ask it to run Dreaming (no MCP server needed; it uses the local [workspace instructions](assets/workspace.md) and [irminsul-dreaming Skill](assets/irminsul-dreaming/SKILL.md)).

#### Migrating a Markdown note with `jq`

```bash
printf '%s\n' '# Tripod' 'Bought the tripod for travel.' > sources/tripod.md
irminsul backup
doc="$(irminsul source-register tripod.md)"
id="$(printf '%s\n' "$doc" | jq -r .id)"
doc_version="$(printf '%s\n' "$doc" | jq -r .version)"
irminsul source-index --verify
irminsul source-read "$id" "$doc_version"

jq -n --arg request "$(uuidgen)" --argjson doc "$doc" \
  '{request_id:$request,topic:"tripod",fact:{text:"Tripod was bought for travel",source:{kind:"document",reference:"Tripod section, line 2",document:($doc | {id,version})}}}' | irminsul record
irminsul source-finish "$id" "$doc_version"
```

#### Publishing a grounded Wiki page with `jq`

```bash
printf '%s\n' '# Travel Gear' 'In test-chat-1, the camera color was stated as white.' > wiki/camera-a.md
irminsul inspect camera-a | jq --rawfile body wiki/camera-a.md '{topic:"camera-a", markdown:$body, sources:[.records[0] | {id,version}], questions:[]}' | irminsul wiki-publish
irminsul wiki-index
irminsul search "Travel Gear"
```

### Backup, Schema Migration, and Explicit Forgetting

- **Backup & restore**: Older schema versions are never auto-migrated in place. Take a backup with the newer CLI and restore into a fresh directory (`--output <path>` also supports external drives):

```bash
snapshot="$(irminsul backup | jq -r .backup)"
irminsul restore "$snapshot" "$work/restored" "$(hostname)"
irminsul --dir "$work/restored" check --full
```

- **Forgetting (`forget`)**: Physical deletion is irreversible and cannot be undone via `restore`. Always run `irminsul backup` and `--dry-run` first, and do not include sensitive deleted text or proper nouns in `--reason`.

---

## Design Docs (Japanese)

1. [Architecture Overview (`docs/DESIGN.md`)](docs/DESIGN.md) — Personal Irminsul, Akasha, the Four Shades, and boundary with P.A.I.M.O.N
2. [Memory Model (`docs/memory.md`)](docs/memory.md) — Provenance, attribution, time, corrections, and forgetting
3. [Runtime & Verification (`docs/runtime.md`)](docs/runtime.md) — MCP, Dreaming, document editions, Wiki, backup & restore

---

## Development & Testing

Push development changes to `develop`. When a batch is ready, open a pull request from `develop` into `main` and merge after review and tests. Deploy production from `main`.

All tests use temporary databases and ephemeral loopback ports; no external agents or API keys are required.

```bash
# With Nix Flakes + direnv (or run cargo directly with Rust 1.89+)
direnv allow .
direnv exec . cargo test --locked
direnv exec . cargo fmt --check
direnv exec . cargo clippy --locked --all-targets -- -D warnings
```

---

## Repository Scope

This repository contains source code, design documents, and fictional test data only. Personal memories, conversations, real source files, databases, logs, host-specific settings, and credentials stay outside this repository.

## License

Licensed under either of:

- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this repository shall be dual-licensed as above (`MIT OR Apache-2.0`), without any additional terms or conditions.
