# Irminsul

Irminsul（世界樹）は、一人の利用者が複数のAIエージェントと使う長期記憶の基盤です。過去の出来事、判断の理由、後から判明した訂正を、出典とともに次の会話へ引き継ぎます。

たとえば「前のカメラを手放したのはいつ？」「買い直すなら何に注意する？」には、それぞれ売却記録と当時の判断が必要です。記録に理由がなければ、エージェントは理由を推測で補わず、分かる範囲を答えます。

**v0.1.0 開発版** は Rust と SQLite で動くローカル専用の MCP サーバーです。架空のデータで、複数の接続元から記録・検索・取得・訂正を試せます。実データの投入、リモート公開、自動取り込みはまだ対象外です。

## 開発と検証

Nix Flakes と direnv を使います。初回はリポジトリ直下で `.envrc` を確認し、次を実行します。

```fish
direnv allow .
direnv exec . cargo test --locked
direnv exec . cargo fmt --check
direnv exec . cargo clippy --locked --all-targets -- -D warnings
```

テストは一時 DB とループバックの空きポートを使います。公式 Rust SDK の2クライアントで、カメラの購入・色の訂正・売却、接続認証、履歴の共有、同時更新を検証します。外部のエージェントや API キーは不要です。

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

旧形式の `permissions` が残っていると起動できません。既存環境では[旧設定からの移行](docs/runtime.md#旧設定からの移行)を確認してください。DB の移行は不要です。

## T3 Code から試す（stdio）

同じ端末で複数のエージェントから試す場合、T3 Code のプロジェクト単位の MCP 設定に `irminsul` を一つ登録します。T3 Code から必要時に起動でき、HTTP サーバーの常駐は不要です。

初回の準備例です。fish で実行し、未使用のディレクトリを選んでください。

```fish
direnv exec . cargo build --release --locked
set data_dir "$HOME/Library/Application Support/Irminsul/t3-test"
mkdir -p -m 700 "$data_dir"
install -m 700 target/release/irminsul "$data_dir/irminsul"
printf '{"name":"%s"}\n' (hostname) >? "$data_dir/stdio.json"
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
direnv exec . cargo run --locked -- "$data_dir"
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
