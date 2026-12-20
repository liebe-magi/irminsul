# Irminsul

Irminsul（世界樹）は、一人の利用者が複数のAIエージェントと使う長期記憶の基盤です。過去の出来事、判断の理由、後から判明した訂正を、出典とともに次の会話へ引き継ぎます。

たとえば「前のカメラを手放したのはいつ？」「買い直すなら何に注意する？」には、それぞれ売却記録と当時の判断が必要です。記録に理由がなければ、エージェントは理由を推測で補わず、分かる範囲を答えます。

**v0.4.0 開発版** は Rust と SQLite で動くローカルの MCP サーバーと CLI です。日常の記憶を MCP で共有し、Dreaming で既存の Markdown を資料の版と出典を保ちながら記憶に移行できます。検証には架空のデータを使います。実データの投入、リモート公開、自動取り込みはまだ対象外です。

Irminsul は単独で利用できます。別プロジェクトの **P.A.I.M.O.N**（設計段階）は、エージェントごとに人格や作業の続き、世界樹のどこをいつ参照するかを管理します。[両者の役割分担](docs/DESIGN.md#paimon)に沿って、同じ世界樹を複数のエージェントから利用できるようにします。

## 開発と検証

Nix Flakes と direnv を使います。初回はリポジトリ直下で `.envrc` を確認し、次を実行します。

```fish
direnv allow .
direnv exec . cargo test --locked
direnv exec . cargo fmt --check
direnv exec . cargo clippy --locked --all-targets -- -D warnings
```

テストは一時 DB とループバックの空きポートを使います。公式 Rust SDK の2クライアントで、カメラの購入・色の訂正・売却、接続認証、履歴の共有、同時更新を検証します。外部のエージェントや API キーは不要です。

## 手動で Dreaming を試す

リポジトリ直下から fish で実行します。初期化先には、リポジトリ外の未使用のパスを指定します。

```fish
direnv exec . cargo build --release --locked
set -lx PATH "$PWD/target/release" $PATH
set work (mktemp -d)
irminsul init "$work/tree" (hostname)
cd "$work/tree"
printf '%s\n' '{"request_id":"2ab15b12-510b-428f-bacb-36f0b70a4314","topic":"camera-a","fact":{"text":"カメラは白色","source":{"kind":"statement","reference":"試験会話1"}}}' | irminsul record
irminsul check
irminsul stats
irminsul changes --since-last-dream
irminsul inspect camera-a --history
```

作成した `tree` をエージェントの作業ディレクトリにし、同じ実行ファイルを PATH から呼べるようにします。「Dreaming を実行して、前回からの変更を原資料と照合し、判断と保留事項を報告して」と依頼してください。MCP サーバーの起動は不要です。

- [作業指示](assets/workspace.md)と [irminsul-dreaming Skill](assets/irminsul-dreaming/SKILL.md) が `AGENTS.md` と `.agents/skills/irminsul-dreaming/SKILL.md` に配置されます。Dreaming 用 Skill はローカル専用です。
- `sources/` に許可した原資料を置きます。エージェントは関連記録を調べ、`wiki/` に根拠付きの説明、`dreaming/reports/` に作業結果、`dreaming/proposals/` に保留事項を残します。
- `record` と `correct` は MCP と同じ JSON 引数を標準入力から読みます。正本の変更には CLI を使い、直接の SQL 操作は読み取りに限ります。
- 確認を終えたら、最初に取得した `after` と `through` を `irminsul finish-dream <after> <through>` に渡します。詳しくは[差分管理と完了手順](docs/runtime.md#ローカル-cli-と手動-dreaming)を参照してください。
- 本人の明示的な依頼による物理削除はローカル CLI の `irminsul forget <id> [--chain] --reason <理由> --yes` に限定しています（MCP からは実行できません）。物理削除は不可逆で `restore` でも戻せないため、事前に `irminsul backup` と `--dry-run` で影響範囲を確認し、`--reason` には忘却対象の本文や固有名詞を書かないでください。

### Markdown から一つの記憶を移す

ファイルの保管先は世界樹から分離しています。資料の登録は任意です。以下は上の試験環境で、架空のノートの一節を読んで採用するまでの例です。fish と `jq` を使います。

```fish
printf '%s\n' '# 三脚' '三脚は旅行用に購入した。' > sources/tripod.md
irminsul backup
set doc (irminsul source-register tripod.md)
set id (echo "$doc" | jq -r .id)
set doc_version (echo "$doc" | jq -r .version)
irminsul source-index --verify
irminsul source-read "$id" "$doc_version"
irminsul source-inspect "$id"
irminsul inspect tripod --history
```

原文と履歴を照合し、この例では購入目的を一件だけ登録します。末尾の確認後に資料の整理を完了します。

```fish
jq -n --arg request (uuidgen) --argjson doc "$doc" \
  '{request_id:$request,topic:"tripod",fact:{text:"三脚の購入目的は旅行",source:{kind:"document",reference:"三脚の節・2行目",document:($doc | {id,version})}}}' | irminsul record
irminsul inspect tripod
irminsul source-inspect "$id"
irminsul source-finish "$id" "$doc_version"
irminsul stats
```

実際の整理は Dreaming 担当者に依頼できます。資料の登録だけでは記憶や Wiki は増えません。`source-finish` 後も新しい記憶は `changes --since-last-dream` に残ります。資料の再登録、移動、原本不在時の扱いは[資料の版と確認状況](docs/runtime.md#資料の版と確認状況)を参照してください。

### その瞬間の観測と継続する状態

「正午に北棟で確認」はその瞬間の観測です。「4月から所有中」のように続く状態には `valid_from` を指定します。次の例では、正午の検索は両方に一致し、1秒後の検索には所有の記録だけが残ります。

```fish
printf '%s\n' '{"request_id":"f3ce444a-8222-4632-9c72-72897ef619c9","topic":"k72","fact":{"text":"双眼鏡を北棟で確認","occurred_at":"2025-05-03T12:00:00+09:00","source":{"kind":"observation","reference":"架空の点検1"}}}' | irminsul record
printf '%s\n' '{"request_id":"d193ab70-449e-4bf7-804e-1f91380f76af","topic":"k72","valid_from":"2025-04-12T14:00:00+09:00","fact":{"text":"双眼鏡を所有中","source":{"kind":"statement","reference":"架空の会話2"}}}' | irminsul record
irminsul inspect k72 --at 2025-05-03T12:00:00+09:00
irminsul inspect k72 --at 2025-05-03T12:00:01+09:00
```

`valid_from` がある記録は `occurred_at` の有無にかかわらず `temporal_kind: "interval"`（継続状態）として扱われ、`valid_from` がなく `occurred_at` のみを持つ記録は `temporal_kind: "occurrence"`（過去の観測は `status: "occurred"`、未来の予定は `status: "scheduled"`）になります。通常の検索・取得は `current`・`occurred`・`scheduled` を返します（`status == "current"` だけで絞り込むと単発観測や未来の予定が落ちる点に注意してください）。過去に北棟で確認したことから現在の所在は判断できません。

### Wiki を登録して検索する

上で作った試験環境で、原記録に基づく説明を登録します。ここでは fish と `jq` を使います。作業用の Markdown は自動で共有されません。`wiki-publish` が明示的に受け取った本文・根拠・確認事項を、同じ世界樹のすべての接続元に配信します。

```fish
printf '%s\n' '# 旅行機材' '試験会話1で、カメラの色は白と申告された。' > wiki/camera-a.md
irminsul inspect camera-a | jq --rawfile body wiki/camera-a.md '{topic:"camera-a", markdown:$body, sources:[.records[0] | {id,version}], questions:[]}' | irminsul wiki-publish
irminsul wiki-index
irminsul search 旅行機材
```

「旅行機材」は Wiki だけにある語です。検索結果の `records` が空でも、`wiki` から説明と根拠を取得できます。実際の登録時は説明に使った記録の ID と版だけを列挙し、未解決の点を `questions` に含めます。同じトピックを再登録するとページ全体が置き換わります。

- 記録を追加すると、次の Dreaming まで Wiki と未反映の現行記録（`unreflected`）を合わせて読めます。
- 引用元の資料に新版が登録され、まだ照合が済んでいない間は、記録と Wiki の `pending_sources` に引用版と最新登録版が表示されます。Wiki は `pending_review` になります。新版を確認するまでは、旧版に基づく説明だと明示します。
- 引用した記録が訂正・撤回されたり、有効期間が終了したりすると、古い説明は検索から外れます。再整理には [Wiki の状態と確認手順](docs/runtime.md#wiki-と未反映の記憶)を使います。
- MCP の `memory_search` と `memory_get` でも同じ情報を取得できます。時点指定・履歴の照会には現在の Wiki を含めません。

### バックアップと旧版からの移行

**旧スキーマの DB は MCP 起動時・CLI 実行時ともに自動更新しません。** 旧環境を残して現行スキーマへ移行するには、新版 CLI でバックアップを取り、新しい場所へ復元します。`backup --output <path>` でデータディレクトリ外の保存先も指定できます。次の例は上の作業ディレクトリで `jq` を使います。

```fish
set snapshot (irminsul backup | jq -r .backup)
irminsul restore "$snapshot" "$work/restored" (hostname)
irminsul --dir "$work/restored" check --full
```

バックアップは登録版の Wiki、資料の参照先・版・確認状況を含む SQLite DB が対象です。原本の各版、作業用 Markdown、整理報告、保留ファイル、接続設定は別途保管してください。復元先には新しい stdio 設定と最新の作業指示・Skill が作られます。原本を復元したら `source-index --verify` で照合できます。

旧版の作業ファイルは自動では登録されません。復元先へ必要なものを移し、`wiki-index` で未登録のトピックを確認して、根拠を照合してから登録します。既存ディレクトリで DB だけを更新する場合は、作業指示と Dreaming 用 Skill も差分を確認して更新してください。

## 公式 Skill の使い方

[`irminsul` Skill](.agents/skills/irminsul/SKILL.md) は、過去の実態と当時の申告の調べ分け、出典の扱い、訂正と状況変化の使い分けを案内します。どちらの配布方法でも、記憶の読み書きには下記の MCP 接続が必要です。

- **Skills over MCP** に対応するクライアントでは、接続先の Skill 一覧から `irminsul` を選びます。stdio と Streamable HTTP で同じ内容を配信します。読み込みや承認の方法はクライアントによって異なります。
- **ローカル Skill** はこのリポジトリの `.agents/skills/irminsul/SKILL.md` にあります。Codex と Antigravity ではこのプロジェクトを開いて使えます。別のプロジェクトで使う場合は、次の例のようにリポジトリ直下からコピーします。

```fish
set project /path/to/your/project
mkdir -p "$project/.agents/skills/irminsul"
cp -n .agents/skills/irminsul/SKILL.md "$project/.agents/skills/irminsul/"
```

既存ファイルは上書きしません。両方の配布元が表示された場合は、利用する方を一つ選びます。ローカルにコピーした Skill は更新時に差分を確認してください。

## 接続を許可する範囲

個人の世界樹では、接続を許可したすべてのエージェントが同じ記録を読み書きできます。他のエージェントの記録も訂正・撤回でき、履歴を指定すると撤回済みの記録や訂正理由も読めます。信頼する接続元だけを登録してください。

旧形式の `permissions` が残っていると起動できません。既存環境では[旧設定からの移行](docs/runtime.md#旧設定からの移行)を確認してください。設定変更と DB の更新は別々に行います。

## T3 Code から試す（stdio）

同じ端末で複数のエージェントから試す場合、T3 Code のプロジェクト単位の MCP 設定に `irminsul` を一つ登録します。T3 Code から必要時に起動でき、HTTP サーバーの常駐は不要です。

初回の準備例です。fish で実行し、未使用のディレクトリを選んでください。

```fish
direnv exec . cargo build --release --locked
set data_dir "$HOME/Library/Application Support/Irminsul/t3-test"
mkdir -p -m 700 (dirname "$data_dir")
target/release/irminsul init "$data_dir" (hostname)
and install -m 700 target/release/irminsul "$data_dir/irminsul"
```

MCP のコマンドに配置した実行ファイルの絶対パス、引数に `--stdio` とデータディレクトリの絶対パスを別々に指定します。登録前から開いている会話にツールが表示されない場合は、新しい会話で試してください。

接続試験では Antigravity で架空の記録を保存し、Codex から別名で検索・訂正して履歴を確認できました。Antigravity の `auto` モードでは、検索でも T3 Code から実行の承認を求められることがあります。

同じディレクトリから起動した接続は記録者名と DB を共有します。接続元ごとに記録者名を分けたい場合は次の HTTP 方式を使います。

## ローカルで試す（Streamable HTTP）

fish で試験用のディレクトリと接続元ごとのトークンを作ります。起動後は Ctrl+C で停止できます。同じ DB で再開するには最後の行だけを再実行します。

```fish
set data_dir (mktemp -d)
set token_a (openssl rand -hex 32)
set token_b (openssl rand -hex 32)
printf '[{"name":"agent-a","token":"%s"},{"name":"agent-b","token":"%s"}]\n' "$token_a" "$token_b" > "$data_dir/agents.json"
chmod 600 "$data_dir/agents.json"
direnv exec . cargo run --locked -- --http --listen 127.0.0.1:8765 "$data_dir"
```

各 MCP クライアントで Streamable HTTP の接続先を `http://127.0.0.1:8765/mcp` にし、`Authorization: Bearer <token>` にそれぞれの値を設定します。トークンは会話に貼らず、クライアントの秘密情報設定で渡してください。DB は同じディレクトリの `irminsul.sqlite3` に作成されます。

1. agent-a に「架空のカメラ camera-a の色は白。出典は試験会話1。覚えておいて」と伝えます。
2. agent-b に「camera-a の色と出典を調べて」と尋ねます。
3. agent-b に「白は言い間違い。試験会話2の申告で銀色に訂正して」と伝え、agent-a から現在の色と訂正履歴を確認します。

ツールの引数や時点と履歴の違いは[実行方式](docs/runtime.md)を参照してください。

## 設計書

1. [基本設計](docs/DESIGN.md) — 個人の世界樹、アーカーシャ、四つの影、共有資料を扱う地脈の境界
2. [記憶のモデル](docs/memory.md) — 出典、帰属、時間、訂正、忘却を具体例で確認
3. [実行方式と検証計画](docs/runtime.md) — MCP、逐次処理、T3 Codeとの連携、初期版の合格条件

## リポジトリの範囲

将来の公開を見据え、コード、設計書、架空のテストデータをここで管理します。個人の記憶、会話、実資料、データベース、ログ、端末固有の設定、認証情報はリポジトリの外に置きます。公開時期とライセンスは未定です。
