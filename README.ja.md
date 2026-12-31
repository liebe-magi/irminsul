# Irminsul

[English](README.md) | **日本語**

![Irminsul — AI エージェントのためのローカル長期記憶 ＆ Wiki 基盤](docs/assets/banner.jpg)

**AI エージェントのための、出典・時点・訂正履歴付きローカル長期記憶 ＆ Wiki 基盤**

Irminsul（世界樹）は、一人の利用者が複数の AI エージェント（Codex・Claude Code・Antigravity・T3 Code 等）と共有する長期記憶の正本です。Rust と SQLite で動作するローカルの **MCP サーバー** および **CLI** を提供します。

> **現在のステータス**：v0.4.0（スキーマ 12）。ローカル環境での実運用に対応しています（リモート公開や会話ログの自動取り込みは未対応）。ライセンスは `MIT OR Apache-2.0` です。

---

## 解決したい課題

複数の AI クライアントやモデルを行き来していると、「いつ・なぜ・何を判断したのか」「後から訂正された内容」が会話ごとに失われます。単なるテキストメモやベクトル検索だけでは、次のような問いに正確に答えられません。

- 「前のカメラを手放したのはいつ？ 今の所有状況は？」（**時点と状態変化**）
- 「買い直すなら何に注意する？」（**当時の判断理由と出典**）
- 「さっきの色は言い間違いだった」（**訂正履歴と撤回**）

Irminsul は個々の記憶を **出典・時点・改訂連鎖** とともに SQLite へ記録し、さらに複数の記憶をまとめた **根拠付き Wiki** としてエージェントへ配信します。記録に理由がなければ、エージェントは推測で補わず分かる範囲だけを答えます。

---

## Irminsul と P.A.I.M.O.N の関係

このプロジェクトは、役割の異なる 2 つのリポジトリで設計されています。

```text
クライアント A ─┐
                ├─ 選択したプロファイル ── 人格・行動方針・作業の続き・想起索引
クライアント B ─┘      (P.A.I.M.O.N)
        │
        └───────── MCP ── 個人の世界樹 ── 出典・時点・訂正履歴付きの長期記憶 ＆ Wiki
                           (Irminsul)
```

| プロジェクト | 管理単位 | 担う役割 | 単独利用 |
|---|---|---|---|
| **Irminsul**（本リポジトリ） | 利用者ごと | 事実・出来事・判断理由の長期記憶、訂正履歴、原資料の版管理、根拠付き Wiki（第 1〜3 層） | **可能** |
| [**P.A.I.M.O.N**](https://github.com/liebe-magi/paimon) | エージェントごと | 人格・行動方針、進行中の作業メモ、セッション開始時の記憶索引（第 4 層） | 可能（事実確認は Irminsul 連携を想定） |

- **まずは長期記憶を共有したい** → **Irminsul 単独**でそのまま始められます（MCP と公式 Skill だけで完結します）。
- **クライアントをまたいで同じエージェントの人格・作業の続きを引き継ぎたい** → [**P.A.I.M.O.N**](https://github.com/liebe-magi/paimon) と組み合わせます。

詳しい役割分担は[基本設計（P.A.I.M.O.N との境界）](docs/DESIGN.md#paimon)を参照してください。

---

## 主な特徴

- **出典・時点・改訂履歴を保つ記憶モデル**：単発の観測（`occurrence`）と継続する状態（`interval`）を区別し、訂正・状態終了・撤回・復帰の履歴を保持します。
- **Wiki と未反映記憶の統合検索**：整理済みの根拠付き Wiki に加え、次回の整理（Dreaming）までに追加された未反映記録（`unreflected`）や未確認事項（`questions`）をまとめて返します。引用元が訂正・撤回されると古い Wiki は自動で検索から外れます。
- **Dreaming による資料移行と知識整理**：許可した Markdown 原資料の版（SHA-256）と確認状況を管理し、エージェントと一緒に事実を抽出・照合して Wiki を育てられます。
- **MCP（stdio / Streamable HTTP）＋ Skills over MCP**：ローカルの複数クライアントから同一 DB（WAL モード）へ並行アクセスでき、公式 Skill（`irminsul`）も MCP 経由またはローカル配置で利用できます。
- **ローカル CLI 限定の安全な忘却**：物理削除（`forget`）は MCP からは実行できず、ローカル CLI でバックアップと `--dry-run`・`--yes` を経て実行します。削除済み主張の不用意な再取り込みも抑止します。

---

## 世界樹を星図と Wiki で辿る

ビューアを開くと、Wiki ページと対象が星として並ぶ世界樹の全景が現れます。星を選んでつながりを辿ったり、Wiki に切り替えて Dreaming が編纂したページを検索したりできます。

![金色の Wiki ページと青色の対象をつないだ世界樹の全景](docs/assets/wiki-viewer-atlas.png)

Wiki ページから詳細グラフを開くと、節・対象・根拠の記録のつながりを辿れます。本文を読みながら、節の下にある「根拠を読む」を開いて確認することもできます。

![観測所の案内を表示した Wiki。左に目次、本文の下に根拠を開く操作がある](docs/assets/wiki-viewer-page.png)

画像は架空の観測所のサンプルです。ビューアは読み取り専用で、Tailscale Serve 経由で手元の MacBook やスマートフォンから開けます。[ビューアの起動手順](docs/wiki-viewer.md#1-接続と起動)

---

## 地脈で共有資料を参照する

地脈（Ley Lines）は、明示的に公開した Markdown を版と節まで辿れる読み取り専用の共有資料庫です。本人向けの照合では、世界樹と複数の地脈を一度に検索できます。地脈への検索語の自動転送は既定で無効です。[地脈の起動と運用](docs/ley-runtime.md)

## クイックスタート

macOS / Linux で Nix Flakes と `direnv`（または Rust 1.89 以上）を使います。以下のコマンド例は `fish` シェルで検証しています。

### 1. ビルドして作業用ディレクトリを初期化する

```fish
direnv allow .
direnv exec . cargo build --release --locked
set -lx PATH "$PWD/target/release" $PATH

set work (mktemp -d)
irminsul init "$work/tree" (hostname)
cd "$work/tree"
```

### 2. 記憶を 1 件記録して照会する

`topic` は省略できます。未確定の呼称は `mentions`、確認済みの対象 UUID は `entity_ids` に配列で指定できます。従来のトピックと Wiki も引き続き使えます。旧版からは[バックアップと別ディレクトリへの復元](#バックアップ復元明示的な忘却)で移行してください。

```fish
printf '%s\n' '{"request_id":"2ab15b12-510b-428f-bacb-36f0b70a4314","topic":"camera-a","fact":{"text":"カメラは白色","source":{"kind":"statement","reference":"試験会話1"}}}' | irminsul record
irminsul inspect camera-a --history
irminsul stats
irminsul check
```

これでローカルの世界樹（`irminsul.sqlite3`・作業用ディレクトリ・Dreaming 用 `AGENTS.md` / Skill）が動き出します。

---

## クライアントから接続する（MCP）

Irminsul の MCP サーバーは次の 5 つのツールを提供します。

| MCP ツール | 役割 |
|---|---|
| `memory_record` | 事実・状態変化・判断理由・観測を出典付きで記録する（`request_id` で冪等） |
| `memory_search` | 記録・トピック・別名・Wiki を検索する（`at` で時点指定、`history` で履歴照会） |
| `memory_get` | UUID・スラッグ・別名から原文・出典・関連 Wiki・未反映記録を取得する |
| `memory_get_many` | 既知のキー1〜16件を同時点で[一括取得](docs/runtime.md#既知の参照の一括取得)する。CLI は `inspect-many` または `remote inspect-many` |
| `memory_correct` | 読んだ版を指定して訂正・状態終了・撤回・復帰を行う（楽観ロック） |

現状を追うなら対象、比較や手順ならページ、特定の説明なら節の UUID を保存します。`memory_get` と `inspect` の通常取得は [`reference`](docs/runtime.md#保存した参照先からの想起) に参照先の状態を返します。ページ・節では `evidence` から原文と出典も確認できます。Paimon は任意です。

### stdio 接続（同一端末・T3 Code 等）

同じ端末上のクライアントから使う場合、HTTP サーバーの常駐は不要です。初回の準備例です（未使用のディレクトリを指定してください）。

```fish
direnv exec . cargo build --release --locked
set data_dir "$HOME/Library/Application Support/Irminsul/t3-test"
mkdir -p -m 700 (dirname "$data_dir")
target/release/irminsul init "$data_dir" (hostname)
and install -m 700 target/release/irminsul "$data_dir/irminsul"
```

クライアントの MCP 設定に次を登録します。

- **コマンド**：配置した `irminsul` 実行ファイルの絶対パス
- **引数**：`--stdio` とデータディレクトリの絶対パス（別々の引数として指定）

同じディレクトリから起動した stdio 接続は記録者名と DB を共有します。接続元ごとに記録者名を分けたい場合は次の HTTP 方式を使います。

### Streamable HTTP 接続（複数接続元を識別したい場合）

接続元ごとにトークンを発行してローカルのループバックで待ち受けます（`Ctrl+C` で停止、再開は最終行のみ再実行）。

```fish
set data_dir (mktemp -d)
set token_a (openssl rand -hex 32)
set token_b (openssl rand -hex 32)
printf '[{"name":"agent-a","token":"%s"},{"name":"agent-b","token":"%s"}]\n' "$token_a" "$token_b" > "$data_dir/agents.json"
chmod 600 "$data_dir/agents.json"
direnv exec . cargo run --locked -- --http --listen 127.0.0.1:8765 "$data_dir"
```

各 MCP クライアントで接続先を `http://127.0.0.1:8765/mcp`、`Authorization: Bearer <token>` に各トークンを設定します（トークンは会話に貼らず、クライアントの秘密情報設定で渡してください）。

別端末から Tailscale Serve などの HTTPS プロキシ経由で MCP を使う場合は、サーバー起動時に `--allow-host` で外部のホスト名を指定します。既定以外のポートを使う場合は `--allow-host memory.example.net:18443` のように含めます。[HTTPS プロキシ経由の MCP](docs/runtime.md#https-プロキシ経由の-mcp)

1. `agent-a` に「架空のカメラ camera-a の色は白。出典は試験会話1。覚えておいて」と伝える。
2. `agent-b` に「camera-a の色と出典を調べて」と尋ねる。
3. `agent-b` に「白は言い間違い。試験会話2の申告で銀色に訂正して」と伝え、`agent-a` から現在の色と訂正履歴を確認する。

### 公式 Skill（`irminsul`）の使い方

[`irminsul` Skill](.agents/skills/irminsul/SKILL.md) は、出典の扱い・訂正と状態変化の使い分け・日常会話からの自律蓄積と報告手順をエージェントへ案内します。

- **Skills over MCP**：対応クライアントでは接続先から `irminsul` を選択できます（stdio / Streamable HTTP 共通）。
- **ローカル配置**：別プロジェクトでローカル Skill として使う場合は次のようにコピーし、更新後は `irminsul skill check` で版ずれを検査できます。

```fish
set project /path/to/your/project
mkdir -p "$project/.agents/skills/irminsul"
cp -n .agents/skills/irminsul/SKILL.md "$project/.agents/skills/irminsul/"
```

### 接続を許可する範囲

個人の世界樹では、接続を許可したすべてのエージェントが同じ記録を読み書き・訂正・撤回でき、履歴指定で撤回済み記録も読めます。**信頼する接続元だけを登録してください。** 旧形式の `permissions` が残っていると起動できません（[旧設定からの移行](docs/runtime.md#旧設定からの移行)）。

## MCP を使わず別端末から接続する

データを保管する端末で `agents.json` を用意し、`irminsul --http --api <データディレクトリ>` で起動します。Irminsul の待ち受けはループバックです。Tailscale Serve などのプライベートな HTTPS リバースプロキシを通し、信頼する接続元ごとにトークンを発行します。リモート CLI のアクセス範囲は MCP と共通です。

クライアント端末には Irminsul のバイナリを配置し、[`irminsul-remote` Skill](.agents/skills/irminsul-remote/SKILL.md) を各クライアントのローカル Skill ディレクトリへコピーします。エージェントを起動する環境に以下を設定します。

```fish
set -x IRMINSUL_REMOTE_URL https://memory.example.net
set -x IRMINSUL_REMOTE_TOKEN_FILE "$HOME/.config/irminsul/remote.token"
irminsul remote search 'カメラ'
```

トークンファイルにはトークンを1件だけ保存し、`chmod 600` で本人だけが読めるようにします。対象・記録・ページ・節の UUID、トピック、別名の取得には `remote inspect` を使います。`remote record` と `remote correct` はローカル CLI と同じ JSON を標準入力で受け付けます。[構成例と API の仕様](docs/runtime.md#mcp-を使わない別端末からの接続)を参照してください。

---

## 詳しい使い方

### 主な CLI コマンド

`--dir <data-directory>` を省略するとカレントディレクトリを対象にします。

| コマンド | 役割 |
|---|---|
| `irminsul init <dir> <name>` | ローカル stdio 用のデータディレクトリと作業指示・Dreaming Skill を初期化する |
| `irminsul stats` / `check [--full]` | 件数・Wiki 鮮度・SQLite / FTS5 の整合性を確認する |
| `irminsul inspect-many <key>...` | 既知のキー1〜16件を同時点で[一括取得](docs/runtime.md#既知の参照の一括取得)する |
| `irminsul inspect <key>` / `search <query>` | 記録・Wiki・履歴（`--history`）・時点（`--at <RFC3339>`）を照会する |
| `irminsul record` / `correct` | MCP と同じ JSON 引数を標準入力から読み込み、記録・訂正する |
| `irminsul dream-review structure` / `irminsul dream-review reflection` | 変更がないときも[構造点検と長期考察](docs/runtime.md#構造点検と長期考察)を個別に再開する |
| `irminsul dream-round <種類>` / `irminsul finish-round` | [記事の巡回](docs/runtime.md#記事の巡回)で過去の記録・採否・記事全体を個別に点検する |
| `irminsul finish-review <mode> <token>` | 結果と保留理由を記録してから確認範囲を確定する |
| `irminsul changes --since-last-dream` / `finish-dream <after> <through> <token>` | 前回 Dreaming 以降の変更を取得し、範囲内の Wiki 候補に未確認・要更新がないことを確認して完了位置を進める |
| `irminsul dream-lock [--ttl <s> \| --renew <token>]` / `dream-unlock` | Dreaming の任意協力ロックを取得・延長・解放する |
| `irminsul source-register` / `source-index` / `source-read` / `source-finish` | `sources/` 配下の原資料を版管理し、確認完了を記録する |
| `irminsul wiki-edit` / `wiki-history <ページID>` | [複数ページと節](docs/runtime.md#wiki-と未反映の記憶)の一括公開・編集履歴の確認。`inspect` でページ・節の UUID からリンクと被リンクを辿れる |
| `irminsul wiki-review <ページID>` / `wiki-review` | [記事の点検結果と記録の採否](docs/wiki-review.md)の確認・一括登録。記事の版を更新せず、ページごとに判断を残す |
| `irminsul wiki-index` / `wiki-publish` / `wiki-unpublish` | 根拠付き Wiki ページの一覧表示・登録・取り下げを行う |
| `irminsul wiki-serve --login <本人のログイン名>` | Tailscale Serve 経由で[世界樹の全景と Wiki](docs/wiki-viewer.md)を読む。任意の `--home <ページUUID>` で Wiki トップを指定する |
| `irminsul relation-kinds` / `relation-kind-edit` | [関係語彙](docs/relation-vocabulary.md)の検索・定義更新。週次は `dream-review vocabulary` で変更と用例を点検する |
| `irminsul relation-index` / `relation-edit` | [根拠と期間付きの関係](docs/runtime.md#対象間の関係)をローカルで一覧・編集する。`inspect <対象UUID> --depth 2` や MCP の `memory_get` で両方向に辿れる |
| `irminsul entity-index` / `entity-edit` | 対象と未同定記録を一覧し、標準入力の JSON で[同定・改名・統合・解除](docs/runtime.md#対象の同定)を行う（ローカル専用） |
| `irminsul topic-rename <old> <new>` / `alias-remove <alias> <topic>` | トピックの改名（旧スラッグは別名として保持）や別名の削除を行う |
| `irminsul backup [--output <path>]` / `restore <backup> <dir> <name>` | DB のバックアップ取得と、新ディレクトリへの復元・スキーマ移行を行う |
| `irminsul forget <id> [--chain] [--dry-run] [--reason <text> --yes]` | 本人の明示的な指示に基づき、記録を不可逆かつ整合的に物理削除する |
| `irminsul version` / `skill show` / `skill check <file>` | バージョン・スキーマ版・同梱 Skill のハッシュと版ずれを確認する |

### 単発の観測と継続する状態

「正午に北棟で確認」は単発の観測（`temporal_kind: "occurrence"`）、「4月から所有中」は継続する状態（`temporal_kind: "interval"`）として区別します。

```fish
printf '%s\n' '{"request_id":"f3ce444a-8222-4632-9c72-72897ef619c9","topic":"k72","fact":{"text":"双眼鏡を北棟で確認","occurred_at":"2025-05-03T12:00:00+09:00","source":{"kind":"observation","reference":"架空の点検1"}}}' | irminsul record
printf '%s\n' '{"request_id":"d193ab70-449e-4bf7-804e-1f91380f76af","topic":"k72","valid_from":"2025-04-12T14:00:00+09:00","fact":{"text":"双眼鏡を所有中","source":{"kind":"statement","reference":"架空の会話2"}}}' | irminsul record
irminsul inspect k72 --at 2025-05-03T12:00:00+09:00
irminsul inspect k72 --at 2025-05-03T12:00:01+09:00
```

- `valid_from` がある記録は `temporal_kind: "interval"`、`valid_from` がなく `occurred_at` のみの記録は `temporal_kind: "occurrence"`（過去は `status: "occurred"`、未来の予定は `status: "scheduled"`）になります。
- 通常の検索・取得は `current`・`occurred`・`scheduled` を返します（`status == "current"` だけで絞り込むと単発観測や予定が落ちる点に注意してください）。

### Dreaming（変更照合・Wiki 公開・Markdown 移行）

`irminsul init` で作ったディレクトリには、[作業指示](assets/workspace.md)（`AGENTS.md`）とローカル専用の [irminsul-dreaming Skill](assets/irminsul-dreaming/SKILL.md) が配置されます。このディレクトリを作業ディレクトリにしてエージェントへ「Dreaming を実行して、前回からの変更を原資料と照合し、判断と保留事項を報告して」と依頼すると、MCP 起動なしで整理を進められます（詳細は[ローカル CLI と手動 Dreaming](docs/runtime.md#ローカル-cli-と手動-dreaming)）。

#### Markdown 原資料から記憶を移す例（`fish` + `jq`）

```fish
printf '%s\n' '# 三脚' '三脚は旅行用に購入した。' > sources/tripod.md
irminsul backup
set doc (irminsul source-register tripod.md)
set id (echo "$doc" | jq -r .id)
set doc_version (echo "$doc" | jq -r .version)
irminsul source-index --verify
irminsul source-read "$id" "$doc_version"

jq -n --arg request (uuidgen) --argjson doc "$doc" \
  '{request_id:$request,topic:"tripod",fact:{text:"三脚の購入目的は旅行",source:{kind:"document",reference:"三脚の節・2行目",document:($doc | {id,version})}}}' | irminsul record
irminsul source-finish "$id" "$doc_version"
```

#### Wiki を登録して検索する例（`fish` + `jq`）

作業用の Markdown は自動で配信されず、`wiki-edit` または旧形式の `wiki-publish` で根拠となる記録 ID・版とともに明示登録した内容だけが全クライアントへ配信されます。

```fish
printf '%s\n' '# 旅行機材' '試験会話1で、カメラの色は白と申告された。' > wiki/camera-a.md
irminsul inspect camera-a | jq --rawfile body wiki/camera-a.md '{topic:"camera-a", markdown:$body, sources:[.records[0] | {id,version}], questions:[]}' | irminsul wiki-publish
irminsul wiki-index
irminsul search 旅行機材
```

引用元の資料に新版が登録されると `pending_sources` が付き、Wiki は `pending_review` になります。引用元の記録が訂正・撤回されると古いページは検索から外れます（[Wiki と未反映の記憶](docs/runtime.md#wiki-と未反映の記憶)）。

### バックアップ・復元・明示的な忘却

- **バックアップと旧スキーマからの移行**：旧スキーマの DB は起動時に自動更新しません。新版 CLI でバックアップを取り、新しい場所へ復元して移行します（`backup --output <path>` で外部ストレージ等への出力も可能）。

```fish
set snapshot (irminsul backup | jq -r .backup)
irminsul restore "$snapshot" "$work/restored" (hostname)
irminsul --dir "$work/restored" check --full
```

- **明示的な忘却（`forget`）**：物理削除は不可逆で `restore` でも戻せません。事前に `irminsul backup` と `--dry-run` で影響範囲を確認し、`--reason` には忘却対象の本文や固有名詞を書かないでください。

---

## 設計書

1. [基本設計（docs/DESIGN.md）](docs/DESIGN.md) — 個人の世界樹、アーカーシャ、四つの影、P.A.I.M.O.N との役割分担
2. [記憶のモデル（docs/memory.md）](docs/memory.md) — 出典、帰属、時間、訂正、忘却の具体例
3. [実行方式と検証計画（docs/runtime.md）](docs/runtime.md) — MCP、Dreaming、原資料・Wiki 管理、バックアップと移行

---

## 開発とテスト

開発中の変更は `develop` に push します。変更がまとまったら `develop` から `main` へのプルリクエストを作成し、レビューとテストを経てマージします。本番には `main` から反映します。

テストは一時 DB とループバックの空きポートのみを使用します。外部のエージェントや API キーは不要です。

```fish
direnv allow .
direnv exec . cargo test --locked
direnv exec . cargo fmt --check
direnv exec . cargo clippy --locked --all-targets -- -D warnings
```

---

## リポジトリの範囲

このリポジトリではコード、設計書、架空のテストデータを管理します。個人の記憶、会話、実資料、データベース、ログ、端末固有の設定、認証情報はリポジトリの外に置きます。

## ライセンス

次のいずれかのライセンスを選択して利用できます。

- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

明示的な別段の定めがない限り、本リポジトリへのコントリビューションも上記のデュアルライセンス（`MIT OR Apache-2.0`）の下で提供されるものとします。
