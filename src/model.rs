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
    /// ローカル CLI の source-register で登録した資料の UUID。
    pub id: Uuid,
    /// 引用時に確認した資料の最新版の番号。
    pub version: i64,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// statement は申告、document は資料、observation は観測、inference は推論。
    pub kind: Evidence,
    /// 会話の参照先、資料の版と箇所、実測条件、推論の根拠となった記録IDなど。
    pub reference: String,
    /// 情報を伝えた人やエージェント。体験者は fact.experienced_by に指定する。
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
    /// 出来事を体験した人。報告者と異なる場合も、分かる範囲で指定する。
    pub experienced_by: Option<String>,
    /// この主張の出典。種類と、後から根拠を確認できる参照先を記す。
    pub source: Source,
    /// 購入や一時点の観測の発生日時。valid_from がなければこの瞬間だけ時点検索に一致する。
    pub occurred_at: Option<DateTime<Utc>>,
    /// 最終確認日時。時点検索の対象期間を決めない。
    pub confirmed_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// 登録ごとに新しい UUID を発行する。同じ入力の再送時だけ再利用する。
    pub request_id: Uuid,
    /// 従来の分類。省略しても登録・全文検索できる。aliases は topic がある場合のみ。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// トピックの別名。指定時は topic が必須。entity_ids と併用しても対象に別名は付かない。対象の別名はローカル CLI の entity-edit（alias_add）で追加する。
    #[serde(default)]
    pub aliases: Vec<String>,
    /// 出典付きで登録する一つの主張。独立して訂正する主張は別々に登録する。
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
#[schemars(transform = describe_revision_keys)]
pub enum Revision {
    /// 誤りの訂正。元の有効期間に遡る。
    Correct {
        /// 訂正後の主張と出典の全体。変更しない項目も含める。
        replacement: Fact,
    },
    /// 状況の変化。旧記録の有効期間を閉じる。
    Change {
        /// 新しい状態に切り替わった日時（RFC3339）。旧状態はこの直前まで有効。
        at: DateTime<Utc>,
        /// 切り替わった後の主張と出典の全体。
        replacement: Fact,
    },
    /// change 後の記録を指定し、前後の有効期間の境界だけを一緒に訂正する。
    Retime {
        /// 訂正後の切替日時（RFC3339）。前の記録の終了と後続の開始を同時に直す。
        at: DateTime<Utc>,
        /// 同じ系列で切替直前に有効だった記録の UUID。後続の UUID は最上位の id に指定する。
        previous_id: Uuid,
        /// previous_id の記録を照会して確認した現行版の番号。
        previous_version: i64,
        /// 訂正後の切替日時を裏付ける出典。
        source: Source,
    },
    /// 代わりの主張を作らず誤りを撤回する。
    Retract {
        /// 撤回の根拠となる出典。
        source: Source,
    },
    /// 後続記録のない撤回済み記録を同じ履歴系列のまま復帰させる。
    Restore {
        /// 撤回が誤りだったと確認した出典。
        source: Source,
    },
}

// schemars は列挙子の説明を oneOf の枝に付ける。操作名だけを表示するクライアントにも届ける。
fn describe_revision_keys(schema: &mut schemars::Schema) {
    if let Some(serde_json::Value::Array(branches)) = schema.get_mut("oneOf") {
        for branch in branches {
            let description = branch["description"].clone();
            if let Some(fields) = branch["properties"].as_object_mut() {
                for field in fields.values_mut() {
                    field["description"] = description.clone();
                }
            }
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Correct {
    /// 操作ごとに新しい UUID を発行する。同じ入力の再送時だけ再利用する。
    pub request_id: Uuid,
    /// 操作する記録の UUID。retime では切替後の記録を指定する。
    pub id: Uuid,
    /// id の記録を照会して確認した現行版の番号。競合時は再取得する。
    pub version: i64,
    /// 変更の根拠。出来事そのものの理由とは区別する。
    #[schemars(length(min = 1))]
    pub reason: String,
    /// correct（訂正）、change（状況変化）、retime（切替日時の訂正）、retract（撤回）、restore（復帰）の一つをキーにして操作内容を指定する。
    pub revision: Revision,
    /// correct・change の後続記録に残す未確定の呼称。自動継承されない。他の操作では省略する。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    /// correct・change の後続記録に紐付ける確認済みの対象 UUID。自動継承されない。他の操作では省略する。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entity_ids: Vec<Uuid>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Search {
    /// 記録・対象・別名・Wiki から部分一致で探す語句。機器名など短い手掛かりを一つ指定する。
    #[schemars(length(min = 1))]
    pub query: String,
    /// この時点で有効な状態と、この瞬間の出来事を調べる。
    pub at: Option<DateTime<Utc>>,
    /// 撤回を含む記録履歴。at とは併用不可。
    #[serde(default)]
    pub history: bool,
    /// 通常の接続は個人の世界樹専用。省略または空配列だけを受け付ける。
    #[serde(default, skip_serializing)]
    pub ley_lines: [(); 0],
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
    /// 撤回を含む記録の訂正履歴を取得する。at・depth とは併用不可。Wiki は含まない。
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
