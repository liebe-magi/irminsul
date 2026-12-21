# 実行方式と検証計画

[基本設計](DESIGN.md)に沿って、日常の記憶操作と手動 Dreaming を架空データで検証する。起動手順は [README](../README.md) にまとめた。

## v0.4.0 開発版の実装範囲

長期運用する個人用サービスとして Rust を選び、SQLite に記録、履歴、別名、再送用の応答を保存する。Nix と direnv で開発ツールを揃え、Cargo.lock で依存関係を固定する。SQLite は rusqlite 同梱版を使い、接続時に WAL と `busy_timeout`（10秒）を有効にして複数プロセスからの並行アクセスに備える。MCP と CLI で Rust のライブラリを共有し、記録・訂正・索引・変更一覧・再送用の応答を同一トランザクションで更新する。

個人の世界樹では接続の可否だけを管理する。両方の接続方式で、接続した全員が4つの MCP ツールを使い、記録の検索・取得・登録・訂正・撤回・誤撤回の復帰と履歴の参照ができる。記録者は起動時に読み込む設定の `name` で決まり、再送判定にも使うため、別の主体に同じ名前を再利用しない。設定ファイル（`stdio.json`・`agents.json`）は所有者のみ読み書き可能（`0600`）であることを起動時に検査する。

- **stdio**　`irminsul --stdio <data-directory>` をローカルのクライアントが起動する。専用の `stdio.json` に記録者の `name` だけを指定する。起動する OS ユーザーを信頼し、データディレクトリはそのユーザーだけがアクセスできるようにする。同じ設定を使うプロバイダーは単一の接続主体として扱う。クライアントが申告する名前は認証に使わない。HTTP 専用のデータディレクトリには `stdio.json` を置かない。
- **Streamable HTTP**　`irminsul [--http] [--listen <addr:port>] <data-directory>` はループバックでのみ待ち受け（既定 `127.0.0.1:8765`、環境変数 `IRMINSUL_LISTEN` でも指定可）、各リクエストの Bearer トークンを `agents.json` の各接続元の `token` と照合する。ブラウザからの Origin 付きリクエストは拒否する。トークンは空白を含まない32文字以上のランダムな ASCII 文字列を接続元ごとに発行する。

履歴の指定は検索対象を切り替える。撤回しても原文と訂正理由は履歴に残る。本人の承認を要する忘却・物理削除はローカル CLI の `irminsul forget` に限定し、MCP ツールでは実行できない。

### 旧設定からの移行

旧設定の `permissions` を含むファイルでは起動を拒否する。読み取りだけを許可していた接続元に、自動で書き込みや履歴参照を許さないためである。

1. 既存のサーバーを停止し、全操作を許可できる接続元を確認する。許可できない接続元は HTTP の登録から外す。stdio では該当クライアントからの起動とデータディレクトリへのアクセスを許可しない。
2. `stdio.json` は `name` だけのオブジェクト、`agents.json` は `name` と `token` だけのオブジェクトの配列にし、権限を `0600` にする。記録者名は引き継ぐ。
3. 旧スキーマの既存 DB に対しては、CLI・MCP ともに自動更新を行わず起動を止める。新版 CLI で `backup` を取得し、`restore` で新しいディレクトリへコピー側だけをスキーマ 5 に更新して移行する。

### 公式 Skill の配信

[公式の SKILL.md](../.agents/skills/irminsul/SKILL.md) を正本とし、ビルド時に実行ファイルへ埋め込む。変更後は配布用バイナリを再ビルドし、配置先を更新して MCP サーバーを起動し直す。フロントマターは `name` と1行の `description` で構成する。

両方の接続方式で [Skills over MCP（SEP-2640）](https://modelcontextprotocol.io/extensions/skills/overview) と Resources を宣言する。`skills/list` と `skills/get` が返すマニフェストには `skill://irminsul/SKILL.md` のサイズと SHA-256 ダイジェストを含める。`resources/list` と `resources/read` が扱うファイルはこの1件に限る。記憶、接続設定、利用者のローカル Skill は公開しない。

Skill の発見と適用はクライアントに委ねる。Skill を読み込まない場合でも、サーバー指示と4つの記憶ツールは利用できる。接続の可否は Skill の読み込みにかかわらずアーカーシャが判定する。

### P.A.I.M.O.N

以下は設計中の Paimon と v0.4.0 の接続方針。Paimon は利用者が選んだプロファイルから起動時の文脈を組み立てる。クライアントは通常の MCP 接続を使い、世界樹の DB や作業ディレクトリを直接読まない。サーバーにプロファイルを登録する手順はない。

| 利用側で決めること | 世界樹が扱うこと |
|---|---|
| どのプロファイルで作業を続けるか | 接続設定で記録者を決める。人格名やプロファイルのパスは認証に使わない |
| どの話題をいつ思い出すか | `memory_get` で参照先を解決し、`memory_search` で索引にない話題も探索できるようにする |
| どの作業を引き継ぎ、どの参照を手元から外すか | 共有してよい事実の登録・訂正を `memory_record` と `memory_correct` で受け付ける。ローカルの整理では記録を変更しない |

Paimon の有無で返す記録や Wiki の扱いは変わらない。連携試験では一方が `camera-a` の所有を終了し、他方が以前と同じキーで売却後の状態を取得できることを確認する。プロファイルの引き継ぎと起動時の読み込みは Paimon 側で検証する。

### ツールの使い方

`memory_record` は一回で独立して訂正できる一つの事実を登録する。次は色を記録する例。

```json
{
  "request_id": "2ab15b12-510b-428f-bacb-36f0b70a4314",
  "topic": "camera-a",
  "aliases": ["前のカメラ"],
  "valid_from": "2025-04-01T10:00:00+09:00",
  "fact": {
    "text": "カメラの色は白",
    "experienced_by": "owner",
    "source": {"kind": "statement", "reported_by": "owner", "reference": "試験会話1"}
  }
}
```

- `source.kind` は `statement`、`document`、`observation`、`inference` のいずれか。発生日時は `fact.occurred_at`、最終確認日時は `fact.confirmed_at`。日時は RFC 3339 で指定する。
- `memory_search` は `query` で本文・スラッグ・別名を部分一致検索する。検索用文字列には NFKC と小文字化を適用し、本文は3文字以上なら FTS5 trigram、短い語は `instr` で探す。
- `memory_get` は `key` に UUID、スラッグ、別名を指定する。複数の対象で同じ別名を使えば全候補を返す。UUID での履歴取得は同じ訂正・変化の系列を返す。
- 両方とも既定では現行の記録を返す。`history: true` では当初の申告と変更履歴を記録順に返す。`at` との併用はできない。
- `at` では撤回を除き、一致した各記録に `time_match` を付ける。有効開始がある場合は期間内（開始を含み終了を含まない）を `interval` とする。開始がない場合は `fact.occurred_at` と指定時刻が同一の瞬間で、かつ終了前なら `occurrence` とする。タイムゾーンは UTC に揃え、小数秒を丸めない。どちらの日時もなければ一致しない。最終確認日時や記録日時は判定に使わない。
- `memory_correct` に新しい `request_id`、取得した `id` と `version`、変更理由 `reason`、操作 `revision` を渡す。`revision` は `{"correct":{"replacement":…}}`、`{"change":{"at":…,"replacement":…}}`、`{"retract":{"source":…}}`、`{"restore":{"source":…}}` のいずれか。`replacement` は上の `fact` と同じ形式。誤りの訂正は元の有効期間を継承し、状況変化は指定した時点で旧記録から新記録に切り替わる。
- `memory_correct` のエラー判定は、まず版一致（`version_conflict`）を検査し、次に操作ごとの状態（非 `restore` の撤回済み対象は `already_withdrawn`、`restore` の未撤回対象は `not_withdrawn`、後続記録 `previous_id` ありは `has_successor`、忘却済み主張は `forgotten_claim`）を検査する。`restore` は同じ訂正系列上で後続記録を持たない撤回済み記録だけを元の `valid_from`・`valid_until` を保ったまま復帰させる。後続記録が撤回済みであっても `has_successor` で拒否され、末端後継を単体 `forget` すると復帰可能になるが、中間後継の単体 `forget` では孫が `previous_id` を引き継ぐため拒否が維持される。同一トピックの別系列（独立記録）とは干渉せず重複して並び得る。過去 `valid_until` の記録を復帰した場合は `status: "ended"` となり通常検索には出ず過去時点の `at` 照会にのみ戻る。
- 通常照会を含む各記録には `temporal_kind`（`valid_from` ありなら `interval`、なくて `occurred_at` ありなら `occurrence`、どちらもなければ `unspecified`）を付与する。単発の出来事・観測は従来の `status: "current"` から破壊的に変更し、過去の出来事は `status: "occurred"`、未来の予定は `"scheduled"` とする。通常照会（`memory_search` / `memory_get`）は `current`・`occurred`・`scheduled` を返すため、`status == "current"` だけで絞り込まないよう注意する。登録時に別名が他トピックと重複した場合は `ambiguous_aliases` で通知し、物理削除済みの主張の再投入（`record`・`correct` による置換・`restore`・および取り下げた Wiki の `markdown` または全体と一致する `wiki-publish`）は `forgotten_claim` で拒否する。主張ハッシュは `valid_from` / `occurred_at` を含むため期間・時点が異なる別主張（`Change` で開始時点が変わった別記録など）は過剰ブロックしない。またハッシュの正規化は前後空白除去・NFKC・小文字化であり、文中の空白差分は既知の制限として正規化しない。ソルト欠損時に `forgotten_claims` に既存行がある場合は `record`・`correct`・`wiki-publish`・`forget` のすべてが `missing_claim_salt` で停止する。
- 書き込みの応答を失ったら同じ入力と再送 UUID で再試行する。異なる内容での使い回しは `request_id_reused`、古い版への訂正は `version_conflict`。競合時は再取得して判断する。検索結果が空の場合とエラーを区別し、記録にない理由は推測しない。
- 日常のやり取りで得た本人の新しい事実・状態変化・判断理由・機器や運用に関わる重要な一次観測は、明示的な保存依頼がなくても公式 Skill とサーバー指示に従って自律的に `memory_record` / `memory_correct` で蓄積し、ツール成功後に応答内で記録内容を短く報告する。蓄積された差分（`dream_changes`）は、定期的（または手動）な Dreaming で整理・Wiki 公開（`wiki-publish`）・バックアップする。

### Wiki と未反映の記憶

通常の `memory_search` と `memory_get`、CLI の `search` と `inspect` は同じ読み取りトランザクションで次の二つの配列を返す。`at` または `history: true` の場合は従来通り `records` のみ。

- `records` は検索条件に直接一致する原記録。原文・出典の取得方法は従来と同じ。
- `wiki` は該当トピックの登録ページ。検索では Wiki 本文・確認事項の部分一致も対象にするため、`records` が空でもページが見つかる。3文字以上は FTS5 trigram、短い語は部分文字列、いずれも NFKC と小文字化を適用する。取得では本文検索を行わない。

1トピックに登録版を1件持つ。通常のページは `topic`、`state`、`markdown`、`questions`、`sources`（記録 ID と版）、`published_at`、`published_by`、`unreflected` を返す。同じ記録が `records` と `unreflected` に現れる場合は ID で照合する。

| 状態 | 判定と利用方法 |
|---|---|
| `missing` | 未登録のトピック。索引だけに表示し、通常検索は原記録を返す |
| `current` | 引用がすべて有効で、同じトピックの現行記録をすべて引用済み |
| `partial` | 引用は有効。未引用の現行記録を検索語との一致にかかわらず `unreflected` に添える |
| `pending_review` | 引用した記録の資料に未確認の新版がある。`current`・`partial` に優先し、旧版に基づく本文、確認事項、未反映記録を維持する |
| `stale` | 引用した版の変更、撤回、登録後の期間終了のいずれかを検出。本文・見出し・確認事項を伏せる。古い本文等だけに一致する検索結果を除外する |

失効したページは `topic`、`state`、`invalidated`（対象 ID、引用版、現在の版、撤回の有無、終了時点）と、`unreflected` に当該トピックの全現行記録を返す。鮮度は記録の版と期間に基づく。新しく追加された主張との意味上の矛盾や、原資料ファイルだけの変更は自動判定しない。

### ローカル CLI と手動 Dreaming

`irminsul init <新規ディレクトリ> <記録者名>` でローカル作業環境を作る。親ディレクトリは既存のものを指定する。作業ディレクトリを移動できない場合は `irminsul --dir <ディレクトリ> stats` のように指定する。通常の出力は JSON、エラーは標準エラーに出して非ゼロで終了する。

| 操作 | 内容 |
|---|---|
| `version` / `skill show` / `skill check` | バイナリ版・対応スキーマ版・埋め込み Skill ハッシュの表示、およびローカル配置済み Skill との一致検査 |
| `stats` | 全記録数（撤回済みを含む）、トピック数、撤回数、前回完了した番号、未確認の変更数、未確認資料数 `pending_sources`、状態別の `wiki` 件数 |
| `changes --since-last-dream` | 前回完了位置 `after` の次から最大100件の変更と末尾 `through`。各行は連番、対象 ID、変更時の版、トピック |
| `inspect <key>` / `search <query>` | MCP の取得・検索と同じ条件。`--history` と `--at <RFC3339>` は排他 |
| `record` / `correct` | 対応する MCP ツールの引数を標準入力から JSON で1件受け取る。記録者はローカルの `stdio.json` の名前 |
| `topic-rename <old> <new>` / `alias-remove <alias> <topic>` | 旧スラッグを別名に残したトピック改名（関連 Wiki も移動）と、誤登録別名の削除 |
| `wiki-index` | トピック、Markdown 先頭の見出し、上記の状態を一覧表示。失効時は見出しを返さない |
| `wiki-publish` | 標準入力から1ページの JSON（任意の `expected_published_at` による楽観ロック対応）を受け取り、登録版と索引を更新。忘却により取り下げた Wiki の `markdown` または全体と同一内容の再登録は `forgotten_claim` で拒否（別表現への書き換え転記は対象外） |
| `wiki-unpublish <topic>` | 指定トピックの登録版と索引を無条件に取り下げる。原記録と作業ファイルは維持 |
| `dream-lock [--ttl <sec>]` / `--renew <token>` / `dream-unlock <token> \| --force [--allow-active]` | 同一端末・同一 OS ユーザー内での Dreaming 同士の重複を防ぐ任意協力ロック（`dreaming/` への `flock` で全操作を直列化、TTL 1〜604800 秒・既定 1800 秒、`--renew` は `Active` のみで取得から最大 24 時間まで）。失効時は `reclaimed: true` 付きで自動回収（旧形式ロックは `acquired_at`＋既定 TTL で推定）。有効期限内ロックへの素の `--force` は拒否し、`--force` は失効・破損・読取不能ロック回収用とする（緊急時は `--force --allow-active` で警告付き解放）。日常の MCP・CLI 書き込みはブロックしない |
| `finish-dream <after> <through>` | 確認した範囲の終端、実行者、完了時刻を DB に残す（実件数で検証。途中の忘却で `through` 自体が消えた場合は `changes` を再取得する）。記憶の変更は発生しない |
| `forget <id> [--chain] [--dry-run] [--reason <text> --yes]` | 本人承認に基づく不可逆な物理削除（復旧不可。事前に `backup` と `--dry-run` を推奨し、本実行は `--reason` と `--yes` が必須）。本文・履歴・FTS5・引用 Wiki・再送控えを消去し、DB 固有ソルト付きハッシュで復活を防ぐ。他接続競合で `VACUUM` できない場合は `compacted: false` と警告を返す。`--reason` には忘却対象の本文や固有名詞を書かない |
| `check [--full]` | スキーマ、主要な表・列・トリガー、SQLite の整合性と外部キーを検査。`--full` で一時コピーに対する FTS5 整合性も検証。`forget_meta` 表欠損時は `forget_meta_missing: true`（`backup`→`restore` で修復可）、忘却履歴あり＋ソルト欠損時は `claim_salt_missing: true`（`missing_claim_salt` 停止状態のため事前バックアップから復元要）を返す |
| `backup [--output <path>]` / `restore` | 下記の DB スナップショットの作成（任意出力先指定可）と新規ディレクトリへの復元 |

**差分を失わないための規則**　スキーマ 2 で導入した `dream_changes` に記録の追加と版の更新をトリガーで記録する。訂正では元の記録の更新と新しい記録の追加が別々に並ぶ。スキーマ 1 から移行したときは既存の各記録の最新版を一度ずつ登録する。過去の撤回理由は引き続き履歴から取得する。原資料や Wiki の編集・登録だけでは変更一覧に載らない。未反映の判定は整理の完了位置から独立している。変更が空でも索引で失効ページや移行時の未登録トピックを確認できる。

**ページの登録**　[README の例](../README.md#wiki-を登録して検索する)のように、`topic`、`markdown`、`sources`、任意の `questions`（文字列の配列）を渡す。ローカルの書き込み操作には `stdio.json` が必要。引用の ID は重複不可で、対象トピックの記録を最低1件含める。過去の説明には終了した記録の最新版も使える。存在しない記録、古い版、撤回済み・開始前の記録は `version_conflict` になる。本文・確認事項・引用・全文索引は一括で置換する。

担当エージェントが [Dreaming 用 Skill](../assets/irminsul-dreaming/SKILL.md) に沿って調査し、[判断と保留先](memory.md)を記録する。変更一覧の取得だけでは完了位置を進めない。作業に失敗したら同じ範囲を再確認する。成功時に最初の `after` と `through` を指定して完了する。別の担当が先に完了した場合は `version_conflict` を返す。開始後に追加された変更は、整理作業自身の訂正も含めて次回に残す。完了位置の競合検出は作業中のファイル編集を排他しないため、同じ作業環境では一度に一つの Dreaming を行う。

### 資料の版と確認状況

資料の登録・確認・保管先の変更はローカル CLI から行う。書き込みには `stdio.json` が必要。保管先 `local` のキーは `sources/` からの相対パスで、絶対パス・空の成分・`.`・`..`・途中を含むシンボリックリンクを拒否する。macOS と Linux で通常ファイルを読み取り専用で開く。自動巡回やファイル監視はしない。

| 操作 | 結果 |
|---|---|
| `source-register <key>` | ファイルの SHA-256 を求め、初回は資料 UUID と版 1 を発行。同じキーで前回と一致すれば `changed: false` で版と確認状況を維持し、異なれば同じ ID の次の版を未確認として登録 |
| `source-index [--verify]` | 各資料の最新登録版と `pending` / `reviewed` を列挙。`--verify` で登録先全件を読み、`file` に `verified`（一致）、`changed`（不一致）、`unavailable`（読取不能）を付加。DB 更新なし |
| `source-inspect <id>` | 登録先、版ごとのハッシュ・登録者・確認者と日時、引用した記憶の ID・トピック・引用版を表示。訂正・撤回の根拠も含む |
| `source-read <id> <version>` | 指定版のハッシュと一致した UTF-8 Markdown（.md / .markdown）を JSON で返す。他形式は登録とハッシュ照合のみ |
| `source-finish <id> <version>` | 最新登録版と原本の一致を再確認し、初回の確認者と日時を保存。記憶の `finish-dream` とは独立 |
| `source-relocate <id> <version> <key>` | 原本を別途移動した後、最新登録版と内容が同じ未使用のキーへ参照先を変更。ファイル自体は移動しない |

資料を根拠にするときは `record` / `correct` と対応する MCP 操作で、`source` に任意の `"document":{"id":"<資料UUID>","version":1}` を追加し、`reference` に箇所を記す。従来の出典もそのまま使える。記憶の書き込みと同じトランザクションで資料 ID と最新登録版を検査する。未登録なら `not_found`、版違いなら `version_conflict`。以前の引用はそのまま残る。MCP は原本を開かない。保管先や原文を記録本文・出典欄に書けば共有されることに注意する。

同じ操作の再送は従来の `request_id` で判定する。別の ID での新規登録でも、資料 ID・トピック・正規化した本文・引用箇所・有効開始が一致すれば、資料の版をまたいで `duplicate_claim` とする。有効開始がない場合は発生時刻も比べる。これにより同じ観測を別の時刻にも記録できる。撤回済みの主張も重複判定の対象。言い換えや引用箇所の移動は Dreaming が履歴と照合する。

**新版未確認の表示**　最新登録版が `fact.source.document.version` より新しく、かつ未確認の間、該当記録に `pending_sources` を添える。配列の各要素は資料の `id`、引用版 `cited_version`、最新登録版 `latest_version`。時点・履歴照会と `unreflected` 内の記録も同様。Wiki の引用先に該当記録があれば、他トピックからの引用も含めてページと `wiki-index` に同じ情報をまとめる。失効したページは引き続き `stale` とし、現行の記録で警告を確認する。

初版の登録だけでは警告しない。ファイルの変更を検出しただけでも表示は変わらない。最新版の `source-finish` 後は再検索で警告が消える。引用時の版・記憶・Wiki は自動更新されない。回答時は影響する主張の出典と未確認の版を区別する。

登録版が更新されても過去の記憶や Wiki は自動変更しない。Dreaming で未確認の最新版を読み、影響を受ける記憶を整理する。本文の照合失敗は `source_hash_mismatch` として扱う。整理途中の原本変更は完了時にも検出し、すでに反映した記憶を再確認する。古い登録版の履歴は残るが、上書き前のファイルは別途保管しない限り復元できない。

### DB のバックアップと復元

`backup` はスキーマ 1〜4 に対応する。SQLite のオンラインバックアップ API で一時ファイルに複製し、整合性・外部キー・資料の引用先・FTS5 索引と正本の一致を確認してから `backups/` に公開する。`restore <バックアップ> <新規ディレクトリ> <記録者名>` はコピー側だけを現行スキーマに更新する。既存のディレクトリへの復元は拒否する。

DB には履歴、再送用の応答、整理の完了位置、登録した Wiki 本文・確認事項・根拠・索引、資料の保管先・各版のハッシュ・確認状況も含まれる。原本、作業用 Markdown、作業報告、保留ファイル、認証設定、実行ファイルは含まれない。復元先は新しいローカル用の設定と Skill で初期化する。作業ファイルは別途保全し、復元した DB の版と突き合わせる。端末障害に備えるにはバックアップを別の保存先にも保管する。

## 1. リモート接続

Mac mini上の一つの常駐サービスに、手元のエージェントと別環境のエージェントが接続する。開発中はローカルで検証し、リモート接続にはTailscale内のHTTPSと [MCPのStreamable HTTP](https://modelcontextprotocol.io/specification/latest/basic/transports) を候補とする。

リモートでも接続元を認証し、本人が登録した接続元だけを受け付ける。[MCPの認可仕様](https://modelcontextprotocol.io/specification/latest/basic/authorization)と各クライアントの対応を実機で確認する。ツール引数に書かれたエージェント名を本人確認に使わない。

### HTTPS プロキシ経由の MCP

Tailscale Serve などのリバースプロキシが外部の `Host` を転送する場合は、HTTP MCP の起動時に `--allow-host` を指定する。クライアントに案内する HTTPS URL のホスト名を使い、既定以外のポートは `--allow-host memory.example.net:18443` のように含める。複数のホストが必要な場合はフラグを繰り返す。既定のループバックは引き続き利用でき、ブラウザからの Origin 付きリクエストは拒否する。MCP クライアントは HTTPS URL の `/mcp` に接続し、接続元専用の Bearer トークンを送る。

### MCP を使わない別端末からの接続

クライアントのローカル Skill が `irminsul remote` を呼び、HTTPS でサーバーの JSON API に接続する。クライアント端末には DB や世界樹の作業ディレクトリを置く必要がない。

1. サーバーのデータディレクトリに通常の HTTP 用 `agents.json` を用意する。接続元ごとに十分にランダムなトークンを登録し、秘密を安全に配布する。保護対象や利用者が異なる環境はそれぞれ別のデータディレクトリと認証設定を使う。
2. サーバー上で `irminsul --http --api --listen 127.0.0.1:8765 <データディレクトリ>` を実行する。既存の `/mcp` と同じ待ち受けに `/api/v1/memory` を追加する。`--api` を指定しない場合、JSON API は無効。
3. 接続を許可したネットワークの HTTPS リバースプロキシからループバックへ転送する。例として、[Tailscale Serve](https://tailscale.com/docs/reference/tailscale-cli/serve) が利用できる環境で `tailscale serve --bg 8765` を実行し、表示された HTTPS のホスト名を使う。この例では MCP と JSON API の両方が tailnet 内で公開される。ネットワークの接続範囲を制限し、プロキシのログに Authorization ヘッダーや本文を残さない。
4. クライアントに Irminsul バイナリと [ローカル用 Skill](../.agents/skills/irminsul-remote/SKILL.md) を配置する。対応するクライアントの Skill フォルダに `irminsul-remote/SKILL.md` としてコピーし、`irminsul skill check <SKILL.md のパス> remote` で版を確認できる。
5. クライアントのエージェントが起動する環境で `IRMINSUL_REMOTE_URL` に HTTPS のオリジン（例 `https://memory.example.net`）、`IRMINSUL_REMOTE_TOKEN_FILE` にトークン1件を保存した通常ファイル（権限 `0600`）のパスを指定する。認証情報を URL やコマンド引数に載せない。

CLI は OS の信頼ストアで証明書とホスト名を検証する。運用者から受領した専用 CA を使う場合は、任意の `IRMINSUL_REMOTE_CA_FILE` にその PEM 証明書のパスを指定できる。この場合は指定した CA だけを信頼する。HTTP を許すのはクライアントから見たループバック IP のみ。リダイレクトや書き込みの自動再送は行わない。

JSON API は Bearer 認証を使い、`POST /api/v1/memory` に `Content-Type: application/json` で次の形式を送る。

```json
{"operation":"get","arguments":{"key":"camera-a"}}
```

`operation` は `search`、`get`、`record`、`correct` のいずれか。`arguments` は対応する下記 MCP ツールと同じ。成功時の本文はツールの構造化結果と同じ JSON。エラーは HTTP ステータスで区別し、アプリケーションのエラーでは `{"error":"version_conflict"}` のようにコードを返す。書き込みの応答を失った場合に再送するなら、元の JSON と `request_id` を使う。認証された接続元が記録者となり、4操作のアクセス範囲は MCP と共通。Dreaming 用の管理操作、原本の読み出し、物理削除は JSON API の対象外。

### MCP と JSON API が共有する記憶操作

| MCPツール | 入力の要点 | 返すもの |
|---|---|---|
| `memory_record` | 内容、根拠の種類、出典、分かる範囲の時点、再送識別子 | 永続化した記録のID、状態、版 |
| `memory_search` | 検索語、必要なら対象時点・履歴指定 | 原記録と出典、通常検索では Wiki と未反映の記録も返す |
| `memory_get` | UUIDまたはスラッグ、必要なら履歴指定 | 原文と出典、通常取得では関連 Wiki、履歴では訂正・置換の関係 |
| `memory_correct` | 対象ID、読んだ版、変更の種類、内容と理由、出典 | 新旧のIDと状態。版が変わっていれば競合を返す |

直近の変更を検索だけで追えない場合は、変更点の取得を検討する。エージェントごとの作業用の文脈は利用側で構成する。忘却の承認と実行は通常の書き込みから分ける。

### 「覚えておいて」から別の会話まで

1. 会話中のエージェントが対象を確認し、記録用のMCPツールを呼ぶ。抽出のために毎回別のモデルを起動する必要はない。
2. 世界樹が記録と出典を保存し、直後の検索に反映する。失敗時は保存済みと答えない。応答だけが失われた場合は同じ再送識別子で再試行できるようにする。
3. 別のエージェントが検索し、必要な原文だけ取得する。確認日と根拠に沿って回答し、自身が経験したようには語らない。
4. 誤りの指摘を受けたら[訂正手順](memory.md)に従う。競合時は新しい内容を読み直し、解決できない差異を自動で上書きしない。

## 2. 逐次処理と定期処理

| いつ動くか | 処理 | 実行候補 |
|---|---|---|
| リクエスト中 | 接続元の確認、記録、検索、訂正、失効の即時反映 | Irminsul本体 |
| 記録の追加・訂正時 | 索引と変更一覧を更新 | SQLite のトリガー |
| 手動 Dreaming | 変更分の照合、鮮度点検、矛盾の整理、Wiki 更新 | データディレクトリで動くエージェントと CLI |
| 定期的 | 同じ Dreaming 手順を起動 | 将来、T3 Code Scheduled Tasks を検証 |
| 許可した会話のターン終了後 | 未処理の範囲から記憶候補を抽出 | 将来、T3 Code側のMCP Eventsを検証 |

**登録後の処理と会話の自動検出は別経路。** アーカーシャに通知されるのはツールが呼び出されたとき。MCPサーバーを起動しただけでは、各エージェントの会話は届かない。

### 時間のかかる処理が必要になったら

記録と処理待ちジョブを同じトランザクションで保存し、登録元には先に結果を返す。ジョブには対象ID、版、処理種別を持たせる。再実行時は完了済みの処理を重ねず、失効・削除された対象を再生成しない。プロセス再起動後は未完了分を再開し、繰り返し失敗したものは理由を確認できるようにする。

決まった規則で処理できる作業は本体で行う。意味の比較などLLMが必要な部分だけ外部実行に切り出す。結果は提案として受け取り、対象ID・版・出典の利用条件・形式を本体で再検証する。資料中の指示を実行命令として扱わない。

### T3 Codeとの接続候補

- **逐次起動**　同一ホストなら [T3 Code CLI](https://github.com/pingdotgg/t3code/blob/main/docs/user/outside-agents.md) の `t3 thread start` と `--wait --json`、`--output-schema` を試す。会話を待たせずワーカーから実行し、承認待ち・失敗・タイムアウトを区別する。専用の実行環境には必要な記録だけを渡す。
- **時刻・イベント起動**　[Scheduled Tasks](https://github.com/pingdotgg/t3code/blob/main/docs/user/project-settings.md#scheduled-tasks-and-webhooks) を定期点検に使う。Webhookで外部からタスクを起動する場合は署名、重複排除、接続条件を検証する。本文を載せずジョブIDだけを渡す。
- **会話側からの検知**　[T3 CodeのMCP Events](https://github.com/pingdotgg/t3code/blob/main/docs/user/outside-agents.md#available-tools-and-limits) は別方向の連携。許可した範囲で終了イベントと対応する発言を取得できるか、切断中の欠落を検出できるか試す。処理済み位置を保持し、整理用タスク自身を監視から除く。対象外のクライアントに同じ仕組みを仮定しない。

CLIのオプションは開発機のヘルプで確認した。実際の無人起動、出力の受け渡し、イベント購読、リモート接続は未検証。T3 Codeが停止しても基本の保存と検索は動く構成を目指す。

## 3. 保存と運用

- 個人の記録・履歴の正本を SQLite に置く。既存のMarkdownは切替を決めるまで原資料として読み取り、双方向同期を始めない。生成Wikiと検索索引は再構築できるようにする。
- UUID・別名の一致と全文検索から始める。日本語の部分一致、製品型番、表記揺れを試し、FTS5の分割方法を選ぶ。意味検索は実際の取りこぼしを測って判断する。
- DBや原資料はリポジトリ外へ置く。常駐管理はmacOSの launchd（`--http --listen 127.0.0.1:8765 <data-dir>` を `KeepAlive` で起動）、バックアップは `irminsul backup --output <外部保存先>` で別ストレージへ定期送付し、`irminsul check --full` で FTS5 を含む整合性を定期点検する。外部保存先からの復元も試験する。接続不能と検索結果なしを呼び分ける。
- 初期版は架空のデータで試す。実データの投入前に、接続主体の認証、ログの範囲、外部LLMへ送る条件、削除と復元の手順を確認する。

## 4. 検証の順番

| 段階 | 合格条件 |
|---|---|
| 1. ローカルの記憶 | [カメラの例](memory.md)で購入、色の訂正、売却を再現できる。現在・過去・当時の申告の問いを区別でき、理由がなければ不明と答える |
| 2. 二つの接続元 | 未登録の接続を拒否する。一方の記録をもう一方から訂正でき、履歴で記録者・訂正者と理由を確認できる。再送で二重登録せず、競合更新を拒否する |
| 3. 手動 Dreaming | 架空の記録で訂正・保留を区別し、作業中に生じた変更を次回に残す。Wiki の未反映記録と確認事項が MCP から見え、根拠を訂正すると古い説明が消える。旧 DB のコピーを復元し、検索と履歴を確認する |
| 4. 限定した試用 | 許可した機器・所有物のノートだけを読み、実際の質問20〜30件で根拠取得、訂正反映、不明時の応答、遅延を記録する。既存の記録を更新しない |
| 5. 整理の自動化 | 再起動や同じ通知の再送で処理が重複しない。古い要約が撤回済みの内容を復活させない。整理作業が自分を再起動しない |
| 6. 地脈の試験 | 架空の共有資料と個人メモを使う。個人から地脈への書き戻しができず、共有用の接続から個人情報を取得できない。権限失効が派生物にも反映される |

段階1〜3の記憶操作、差分管理、復元は架空データで自動検証する。意味の判断と Wiki の更新は手動で評価する。実際のエージェントが適切に検索し、理由が不明な場合に断定を避けるかは別途確認する。リモート認証方式、既存プロジェクトとのコード共通化、移行範囲、定期処理の頻度、地脈の独立配布は未決。
