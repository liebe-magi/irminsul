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

テストは一時 DB とループバックの空きポートを使います。公式 Rust SDK の2クライアントで、カメラの購入・色の訂正・売却、権限、同時更新を検証します。外部のエージェントや API キーは不要です。

## T3 Code から試す（stdio）

同じ端末で複数のエージェントから試す場合、T3 Code のプロジェクト単位の MCP 設定に `irminsul` を一つ登録します。T3 Code から必要時に起動でき、HTTP サーバーの常駐は不要です。

初回の準備例です。fish で実行し、未使用のディレクトリを選んでください。

```fish
direnv exec . cargo build --release --locked
set data_dir "$HOME/Library/Application Support/Irminsul/t3-test"
mkdir -p -m 700 "$data_dir"
install -m 700 target/release/irminsul "$data_dir/irminsul"
printf '{"name":"%s","permissions":["read","record","correct","history"]}\n' (hostname) >? "$data_dir/stdio.json"
```

MCP のコマンドに配置した実行ファイルの絶対パス、引数に `--stdio` とデータディレクトリの絶対パスを別々に指定します。登録前から開いている会話にツールが表示されない場合は、新しい会話で試してください。

接続試験では Antigravity で架空の記録を保存し、Codex から別名で検索・訂正して履歴を確認できました。Antigravity の `auto` モードでは、検索でも T3 Code から実行の承認を求められることがあります。

この設定では同じディレクトリから起動した接続が記録者名・権限・DB を共有します。プロバイダーを追加するときは同じ範囲を許可してよいか確認してください。接続ごとに権限を分ける場合は次の HTTP 方式を使います。

## ローカルで試す（Streamable HTTP）

fish で試験用のディレクトリと接続元ごとのトークンを作ります。起動後は Ctrl+C で停止できます。同じ DB で再開するには最後の行だけを再実行します。

```fish
set data_dir (mktemp -d)
set writer_token (openssl rand -hex 32)
set reader_token (openssl rand -hex 32)
printf '[{"name":"writer","token":"%s","permissions":["read","record","correct","history"]},{"name":"reader","token":"%s","permissions":["read"]}]\n' "$writer_token" "$reader_token" > "$data_dir/agents.json"
direnv exec . cargo run --locked -- "$data_dir"
```

各 MCP クライアントで Streamable HTTP の接続先を `http://127.0.0.1:8765/mcp` にし、`Authorization: Bearer <token>` にそれぞれの値を設定します。トークンは会話に貼らず、クライアントの秘密情報設定で渡してください。DB は同じディレクトリの `irminsul.sqlite3` に作成されます。

1. writer に「架空のカメラ camera-a の色は白。出典は試験会話1。覚えておいて」と伝えます。
2. reader に「camera-a の色と出典を調べて」と尋ねます。
3. writer に「白は言い間違い。試験会話2の申告で銀色に訂正して」と伝え、reader から再取得します。

ツールの引数、時点と履歴の違い、権限の範囲は[実行方式](docs/runtime.md)を参照してください。

## 設計書

1. [基本設計](docs/DESIGN.md) — 個人の世界樹、アーカーシャ、四つの影、共有資料を扱う地脈の境界
2. [記憶のモデル](docs/memory.md) — 出典、帰属、時間、訂正、忘却を具体例で確認
3. [実行方式と検証計画](docs/runtime.md) — MCP、逐次処理、T3 Codeとの連携、初期版の合格条件

## リポジトリの範囲

将来の公開を見据え、コード、設計書、架空のテストデータをここで管理します。個人の記憶、会話、実資料、データベース、ログ、端末固有の設定、認証情報はリポジトリの外に置きます。公開時期とライセンスは未定です。
