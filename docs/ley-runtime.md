# 地脈の起動と運用

[設計と合格条件](ley-lines.md)に対応する開発版。個人の DB はスキーマ 12 を使う。通常の個人 MCP は地脈へ問い合わせない。共有用と本人照合用でクライアントのプロファイル、会話、許可するツールを分ける。

| 場所 | 起動するもの | アクセスを与える範囲 |
|---|---|---|
| 管理者 | `ley stage`・`preview`・`publish`・`stop`、編纂 CLI | その地脈の管理領域と公開 DB |
| 共有サーバー | `ley serve` | 一つの地脈の公開 DB と読者設定だけ |
| 本人 | `ley compare`、`ley compare-serve`、`ley review`、Wiki ビューア | 本人の世界樹と本人に許可された地脈 |

## 1. 架空の観測所を作る

以下は `fish`、`jq`、`uuidgen`、ビルド済みの `irminsul` を使うローカル試験。リポジトリの外で新しい一時ディレクトリを使う。試験では一人の OS ユーザーで動かす。実運用では OS の権限や読み取り専用マウントで配信プロセスから管理領域・個人 DB を読めないようにする。

```fish
set root (mktemp -d)
cd $root
umask 077
set line (irminsul ley init admin public | jq -r .line)
set doc (uuidgen)
printf '# 運用手順\n## 転送\n翌朝8時までに転送する。\n' > guide.md
irminsul ley stage admin $doc 運用手順 guide.md
irminsul ley preview admin $doc 1
```

管理者がタイトルと各節の本文を確認してから公開する。見出しの階層・節番号と SHA-256 を確認できる。登録後にファイルを編集しても、登録版は変化しない。版番号は `stage` の結果を使う。

```fish
irminsul ley publish admin $doc 1
irminsul init tree reader
uuidgen | jq -R '[{name:"reader",token:.}]' > public/readers.json
jq --arg id "$line" '[{id:$id,name:"観測所",url:"http://127.0.0.1:8770",token:.[0].token,allow_references:true}]' public/readers.json > tree/ley-lines.json
irminsul ley serve public 127.0.0.1:8770 &
```

- `public/readers.json` と `tree/ley-lines.json` は所有者専用（0600）。実運用では接続先ごと、読者ごとに独立した十分に長いランダムトークンを使う。設定ファイルをリポジトリや資料に入れない。
- 共有 MCP は `/mcp` に Bearer 認証で接続する。`ley_search` と `ley_get` だけを公開する。本人側のアーカーシャは同じ読者権限で `POST /ley` を使う。利用者を外すには該当する設定を `readers.json` から取り除く。既存の接続でも次の要求から照合する。
- 別ホストからは HTTPS のリバースプロキシで両パスを転送する。必要なら `ley serve public 127.0.0.1:8770 example.ts.net` のように MCP が受け取る Host を指定する。本人側の `url` はパスを含まないオリジン。HTTP はループバック IP だけを許す。認証ヘッダー・検索語・本文をプロキシのログに残さない。
- 管理 DB は公開先の絶対パスを保持する。移動、バックアップや復旧は両 DB と読者設定を別途管理し、再開前に公開停止と権限解除を再確認する。個人 DB の `backup` には含まれない。

## 2. 個人の世界樹と照合する

```fish
jq -n --arg id (uuidgen) '{request_id:$id,fact:{text:"画像転送の実測は45分",source:{kind:"observation",reference:"架空の試験"}}}' | irminsul --dir tree record
jq -n --arg id "$line" '{query:"画像転送",ley_lines:[{id:$id,keyword:"転送"}]}' | irminsul ley search tree
```

本人専用の stdio MCP は `irminsul ley compare <本人のデータディレクトリ>`。通常の個人 MCP の登録・訂正は提供しない。専用の新しいセッションで使い、会話の保存・自動記録・再取り込みや別の書き込みツールを無効にする。クライアントが保持した会話をサーバーから消去することはできない。

- `memory_search` は上の JSON を受け付ける。省略時にも送信を許す地脈だけに `"forward_query_by_default":true` を設定する。既定は false。明示した配列は今回の送信先を置き換える。`[]`、時点・履歴検索は個人だけ。接続設定を変更したらクライアントを再起動して表示情報を更新する。
- `partial` が true なら `ley_results` の各 ID と `status` を確認し、未照合の地脈名を回答に添える。時間切れなどは `unavailable`、権限外などは `inaccessible`、通信版が合わなければ `incompatible`。検索が完了して該当なしなら `ok` と空の `matches` が返る。
- `ley_search` の引数は `line`、`keyword`、任意の `limit` と `cursor`。既定 5 件、最大 50 件。続きは同じ語と返されたカーソルを使い、`restart` の場合は最初から検索する。
- `ley_get` は候補の `line`、`document`、`version`、`section` の4項目を受け取る。回答前に毎回原文を引き、適用日と条件を確認する。`stale` は再検索し、取得できない資料に依存する結論は保留する。個人の根拠は `memory_get`・`memory_get_many` で確認する。

### 別PCのエージェントから統合検索する

世界樹を置いた PC で専用の `ley compare-serve` を起動する。エージェントには照合用 MCP の URL とそのエージェント専用の Bearer トークンを渡す。地脈の URL・トークンは世界樹側で管理する。通常の個人 MCP、共有用 MCP、照合用 MCP のトークンはそれぞれ別に発行する。

```text
別PCの本人用エージェント
  └─ Streamable HTTP /mcp → 世界樹の PC（ley compare-serve）
                             ├─ 個人 DB を読み取り
                             └─ HTTPS POST /ley → 地脈の PC（ley serve）
```

上記の試験用ディレクトリで初回設定を作る例。既存環境では `ley-agents.json` を上書きせず、配列に接続元を追加する。

```fish
umask 077
uuidgen | jq -R --arg id "$line" '[{name:"personal-client",token:.,lines:[$id]}]' > tree/ley-agents.json
irminsul ley compare-serve tree 127.0.0.1:8771
```

1. `tree/ley-agents.json` は 0600。各要素の `name` と `token` は一意にし、`token` は空白を含まない32文字以上のランダムな ASCII 文字列を使う。`lines` は必須で、参照を許可する地脈 UUID の配列。空なら個人だけを照会できる。**個人の記録と履歴をすべて読める**ので、共有先の利用者は登録せず、地脈側の `ley serve` に接続してもらう。
2. 別PCから接続する場合は、本人専用の HTTPS リバースプロキシで `/mcp` を転送する。例えば Tailscale Serve の外部 URL が `https://tree.example.ts.net:18446` なら、起動時に `irminsul ley compare-serve tree 127.0.0.1:8771 tree.example.ts.net:18446` として転送される Host を許可する。接続先は `https://tree.example.ts.net:18446/mcp`。地脈側には世界樹の PC から到達できればよい。
3. 専用セッションで `memory_search`、`memory_get`、`memory_get_many`、`ley_search`、`ley_get` の5つを確認する。`memory_record`・`memory_correct` や個人用 JSON API は提供しない。通常の個人 MCP のクライアント設定はそのまま残す。
4. アーカーシャは各リクエストで `ley-agents.json` と `ley-lines.json` を再確認する。接続元の削除でアクセスを停止できる。地脈の自動転送は `lines` の範囲内でのみ有効。設定を更新したら、初期化時の地脈一覧も更新するためクライアントを再接続する。

別PCの地脈を更新する際は双方の `irminsul version` の `ley_protocol` を確認する。[通信仕様と互換性](ley-protocol.md)に対象バージョンと失敗時の動作をまとめた。

## 3. 意思決定を見直す

`allow_references` は既定で false。資料参照の保存と定期確認を地脈の運用者が認めた場合だけ本人側で true にする。短い私的な判断名と引用先を `tree/ley-reviews.sqlite3` に登録する。判断 ID は本人用に発行し、共有資料の本文や判断内容を名前に入れない。

```fish
set decision (uuidgen)
jq -n --arg id "$decision" --arg line "$line" --arg doc "$doc" '{id:$id,version:1,label:"転送開始時刻",citations:[{line:$line,document:$doc,version:1,section:2}]}' | irminsul ley track tree
printf '# 運用手順\n## 転送\n翌朝7時までに転送する。\n' > guide.md
irminsul ley stage admin $doc 運用手順 guide.md
irminsul ley preview admin $doc 2
irminsul ley publish admin $doc 2
irminsul ley review tree
irminsul ley decisions tree
```

- `ley watch tree 900` は起動時と各処理終了の 900 秒後に再照合する常駐コマンド。インストールや自動起動は行わない。既存のスケジューラから `ley review` を実行してもよい。
- [Wiki ビューア](wiki-viewer.md)のナビゲーションに地脈と未解決件数が現れる。`/ley` で見直し一覧と地脈を選び、星図から引用節を開ける。表示時の権限確認に失敗したら個人の全景 `/` へ戻れる。閲覧だけで改訂のフラグは消えない。
- 維持・変更するときは内容と適用日を再確認し、同じ判断 ID の `version` を 1 増やして現行の根拠とともに `track` する。ほかの判断を前提にする場合は `requires` にその `id` と `version` の組を配列で置く。先に前提を更新し、次に依存する判断を確認する。判断自体の取り下げは `irminsul ley retire tree $decision 1`。
- 資料を全員に対して停止するには `irminsul ley stop admin $doc 2` を使う。停止後は再登録・再承認が必要。非公開の旧版は管理者が `preview` で確認できる。

## 4. 地脈の Dreaming

専用の編纂エージェントが [DREAMING.md](../assets/ley-dreaming.md) に従って `irminsul ley dream admin` の公開資料から案を作る。管理者が承認した JSON 配列を `irminsul ley compile admin` に渡す。入力例は上記第2版の公開中に使う。

```fish
set claim (uuidgen)
jq -n --arg line "$line" --arg doc "$doc" --arg id "$claim" --arg wiki (uuidgen) '[{kind:"claim",id:$id,label:"転送期限は朝7時",citations:[{line:$line,document:$doc,version:2,section:2}]},{kind:"wiki",id:$wiki,label:"転送手順",markdown:"翌朝7時までに画像を転送する。",requires:[$id]}]' | irminsul ley compile admin
```

各項目に地脈内で一意な UUID を付ける。前提は先に登録する。`claim`、`entity`、`relation`、`wiki` の各項目に直接引用 `citations` または前提 `requires` を付ける。`valid_from`・`valid_until` は任意の RFC 3339 日時で、終了時点は含まない。前提を含め期間外の項目は星図から省く。

関係は `requires` の先頭2件が始点・終点の対象で、別途引用または前提が必要。`label` に語彙名を使い、新語には `define_kind` に `meaning`、`from_role`、`to_role`、`distinction` を指定する。`irminsul ley kinds admin <語句>` と `irminsul ley kind-edit admin` で地脈専用の語彙を管理する。

資料改訂・公開停止時は間接的な引用先まで取り下げる。個別の誤りは `irminsul ley retract admin $claim` で依存先とともに取り下げ、承認し直す。Wiki 本文は星図でテキストとして読む。地脈の検索対象は公開資料の節。意味の判断、適用日の読み取り、再編纂の提案は外部エージェントが担当する。PDF 取り込みと個人の派生回答の永続化は対象外。
