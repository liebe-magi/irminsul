use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    Statement,
    Document,
    Observation,
    Inference,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub id: Uuid,
    pub version: i64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub kind: Evidence,
    /// 会話の参照先、資料の版と箇所、実測条件、推論の根拠となった記録IDなど。
    pub reference: String,
    pub reported_by: Option<String>,
    /// 登録資料の ID と版。該当箇所は reference に書く。
    // 旧版の再送用ダイジェストを変えない。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<Document>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    /// 独立して訂正できる一つの主張。留保も残す。
    #[schemars(length(min = 1))]
    pub text: String,
    pub experienced_by: Option<String>,
    pub source: Source,
    /// 購入や一時点の観測の発生日時。valid_from がなければこの瞬間だけ時点検索に一致する。
    pub occurred_at: Option<DateTime<Utc>>,
    /// 最終確認日時。時点検索の対象期間を決めない。
    pub confirmed_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// 同じ操作の再送時にだけ再利用する。
    pub request_id: Uuid,
    /// 従来の分類。省略しても登録・全文検索できる。aliases は topic がある場合のみ。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub fact: Fact,
    /// 継続する状態の有効開始。単発の出来事や開始不明の場合は省略する。
    pub valid_from: Option<DateTime<Utc>>,
    /// 未確定の呼称。名前が一致しても自動で同定しない。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    /// 確認済みの対象 UUID。mentions とは独立した紐付け。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entity_ids: Vec<Uuid>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Revision {
    /// 誤りの訂正。元の有効期間に遡る。
    Correct { replacement: Fact },
    /// 状況の変化。旧記録の有効期間を閉じる。
    Change {
        at: DateTime<Utc>,
        replacement: Fact,
    },
    /// change 後の記録を指定し、前後の有効期間の境界だけを一緒に訂正する。
    Retime {
        at: DateTime<Utc>,
        previous_id: Uuid,
        previous_version: i64,
        source: Source,
    },
    /// 代わりの主張を作らず誤りを撤回する。
    Retract { source: Source },
    /// 後続記録のない撤回済み記録を同じ履歴系列のまま復帰させる。
    Restore { source: Source },
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Correct {
    pub request_id: Uuid,
    pub id: Uuid,
    pub version: i64,
    /// 変更の根拠。出来事そのものの理由とは区別する。
    #[schemars(length(min = 1))]
    pub reason: String,
    pub revision: Revision,
    /// 未確定の呼称。名前が一致しても自動で同定しない。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    /// 確認済みの対象 UUID。mentions とは独立した紐付け。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entity_ids: Vec<Uuid>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Search {
    #[schemars(length(min = 1))]
    pub query: String,
    /// この時点で有効な状態と、この瞬間の出来事を調べる。
    pub at: Option<DateTime<Utc>>,
    /// 撤回を含む記録履歴。at とは併用不可。
    #[serde(default)]
    pub history: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Get {
    /// 一意に決まる対象から同じ時点の関係を両方向に何段辿るか（1〜3、既定1）。履歴と併用不可。
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 3))]
    pub depth: Option<u8>,
    /// 記録・対象・Wiki ページ・節の UUID、対象名、従来のトピック、別名。対象が曖昧なら候補の UUID で再取得する。ページ・節は通常取得のみ。
    pub key: String,
    /// この時点で有効な状態と、この瞬間の出来事を調べる。
    pub at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub history: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetMany {
    /// 現在の状態を照合する既知のキー（memory_get と同じ形式、1〜16件）。
    #[schemars(length(min = 1, max = 16))]
    pub keys: Vec<String>,
}
