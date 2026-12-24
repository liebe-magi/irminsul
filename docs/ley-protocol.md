# 地脈通信プロトコル v1

アーカーシャ、本人の Wiki ビューア、見直し処理が、地脈の公開資料を読み取るための JSON API。接続設定は[運用ガイド](ley-runtime.md)を参照。エージェント向けの `/mcp` は MCP のバージョン交渉に従い、この API の形式は使わない。

## 接続とバージョン

- 地脈ごとに HTTPS のオリジンと読者トークンを設定する。ループバック IP に限り HTTP も許す。パスは `POST /ley`。ヘッダーは `Authorization: Bearer <読者トークン>` と `Content-Type: application/json`。地脈は要求ごとに読者設定を再確認する。
- `protocol_version` は正の整数。資料の版を表す `version`、個人 DB のスキーマ版、バイナリのバージョンから独立している。対応版は `irminsul version` の `ley_protocol` で確認する。
- 要求は `protocol_version` と `request`、正常応答は同じ `protocol_version` と `result`。v1 の要求は未定義の項目を拒否する。互換性のある応答項目の追加は同一版で扱い、受信側は未知の追加項目に依存しない。必須項目の変更、既存の意味の変更、認可条件の緩和を伴う変更には新しい版を割り当てる。
- 現行の送受信は v1 のみ。未対応版の要求には操作を実行せず HTTP 409 を返す。クライアントは異なる版の結果を使わず、自動で旧版に再送しない。バージョンのない試作版とは互換性がない。両端を同じ通信版に更新する。旧版のサーバーが新しい要求を解釈できず HTTP 422 を返す場合は `unavailable` となる。
- 1 回の問い合わせは最大 8 秒。リダイレクトや自動再試行は行わない。地脈へのリクエストに個人の記録、ほかの送信先、会話履歴を加えない。検索語そのものの扱いは[送信設定](ley-lines.md#地脈ごとに検索語の転送を許可する)に従う。

## 操作

### search

`line` は地脈 UUID。`keyword` は空でない検索語。既定の `limit` は 5 件で、1〜50 件を指定できる。初回の `cursor` は省略または null。検索対象は現行の公開版の節で、結果は資料 UUID と節番号の順に並ぶ。

```json
{
  "protocol_version": 1,
  "request": {
    "op": "search",
    "line": "a6e15c55-5072-478a-a854-30b0e981fd02",
    "keyword": "転送",
    "limit": 5
  }
}
```

```json
{
  "protocol_version": 1,
  "result": {
    "status": "ok",
    "line": "a6e15c55-5072-478a-a854-30b0e981fd02",
    "matches": [{
      "line": "a6e15c55-5072-478a-a854-30b0e981fd02",
      "document": "4005fa56-fa33-419e-9f3c-8e8e75647ac5",
      "version": 3,
      "section": 4,
      "title": "運用手順",
      "heading": "観測 / 転送",
      "excerpt": "翌朝8時までに転送する。"
    }],
    "cursor": null
  }
}
```

該当なしは空の `matches`。続きがある場合、返された `cursor`（`generation` は公開状態を示す UUID、`offset` は非負整数）を同じ地脈・検索語で渡す。公開状態が変わったら `restart` を返す。

### get

`document` は資料 UUID。`version` と `section` は 1 始まりの整数。指定した節の版と権限を確認し、`status: "ok"`、`line` と `source` を返す。`source` は `document`、`version`、`section`、`title`、`heading`、`body`（Markdown 原文）を含む。旧版を指定しても新版に読み替えない。

```json
{
  "protocol_version": 1,
  "request": {
    "op": "get",
    "line": "a6e15c55-5072-478a-a854-30b0e981fd02",
    "document": "4005fa56-fa33-419e-9f3c-8e8e75647ac5",
    "version": 3,
    "section": 4
  }
}
```

### map

```json
{
  "protocol_version": 1,
  "request": {"op":"map","line":"a6e15c55-5072-478a-a854-30b0e981fd02"}
}
```

`status: "ok"`、`line`、`sections`、`nodes` を返す。`sections` は `source` から本文を除いた一覧。`nodes` は有効な編纂項目で、`id`、`kind`（claim・entity・relation・wiki）、`label`、`citations`（get の4項目の組）、`requires`（同じ地脈内の前提 ID の配列）を持つ。任意に `markdown`、`valid_from`、`valid_until` を含む。関係の先頭2つの前提は始点と終点。星図の再表示時にも取得し直す。

## エラーの扱い

| HTTP または結果 | アーカーシャでの扱い |
|---|---|
| 200 で `status: "stale"` | 公開済みの旧版。現行の `version` を返す。引用内容の再確認まで回答を保留 |
| 200 で `status: "restart"` | 検索の続きが無効。最初から検索 |
| 200 で `status: "inaccessible"`、または 401・403・404 | `inaccessible`。権限外・公開停止・未知の参照を区別しない |
| 409、または 200 の JSON に対応する通信版がない | `incompatible`。内容は採用しない |
| 通信失敗、不正な応答、その他のエラー | `unavailable`。該当なしとは扱わない |

認証後、要求の通信版が欠落または未対応の場合の HTTP 409 本文は次のとおり。対応版の要求で未知の操作や必須項目の欠落があれば HTTP 400 と `invalid_request` を返す。

```json
{"error":"unsupported_protocol_version","supported_versions":[1]}
```

統合検索では一つでも完了できない地脈があれば `partial: true` とし、地脈ごとの ID と状態を `ley_results` で返す。個人と他の地脈の結果は維持する。通信非互換時は星図の該当レイヤーを返さず、意思決定の見直しでも未照合として扱う。
