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
    /// 対象の一意なスラッグ。同名の別個体には別のスラッグを使う。
    pub topic: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub fact: Fact,
    /// 継続する状態の有効開始。単発の出来事や開始不明の場合は省略する。
    pub valid_from: Option<DateTime<Utc>>,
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
    pub reason: String,
    pub revision: Revision,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Search {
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
    /// 記録UUID、対象スラッグ、または別名。別名が曖昧なら全候補を返す。
    pub key: String,
    /// この時点で有効な状態と、この瞬間の出来事を調べる。
    pub at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub history: bool,
}
