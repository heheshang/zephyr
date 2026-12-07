use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Debug)]
pub struct HfResponse {
    pub rows: Vec<HfRow>,
}

#[derive(Deserialize, Debug)]
pub struct HfRow {
    pub row: GaiaRow,
}

#[derive(Deserialize, Clone, Debug)]
pub struct GaiaRow {
    pub task_id: String,

    #[serde(rename = "Question")]
    pub question: String,

    #[serde(rename = "Level")]
    pub level: String,

    #[serde(rename = "Final answer")]
    pub final_answer: String,

    pub file_name: Option<String>,

    pub file_path: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[schemars(deny_unknown_fields)]
pub struct GaiaOutput {
    pub is_solvable: bool,
    pub unsolvable_reason: String,
    pub final_answer: String,
}

#[derive(Serialize, Debug)]
pub struct GaiaEvalResult {
    pub task_id: String,
    pub model: String,
    pub correct: bool,
    pub is_solvable: Option<bool>,
    pub prediction: Option<String>,
    pub answer: String,
    pub unsolvable_reason: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct HfFile {
    #[serde(rename = "type")]
    pub file_type: String,

    pub oid: String,
    pub size: u64,
    pub path: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hf_rows_map_the_gaia_column_names() {
        // Hugging Face 的行格式是 {"row": {...}}，字段名带空格与大写，
        // 解析错了会让整批评测静默变成空问题。
        let raw = r#"{
            "rows": [{
                "row": {
                    "task_id": "t1",
                    "Question": "1+1 等于几",
                    "Level": "1",
                    "Final answer": "2",
                    "file_name": "a.txt",
                    "file_path": "2023/validation/a.txt"
                }
            }]
        }"#;

        let response: HfResponse = serde_json::from_str(raw).expect("parse hf response");
        assert_eq!(response.rows.len(), 1);
        let row = &response.rows[0].row;
        assert_eq!(row.task_id, "t1");
        assert_eq!(row.question, "1+1 等于几");
        assert_eq!(row.level, "1");
        assert_eq!(row.final_answer, "2");
        assert_eq!(row.file_name.as_deref(), Some("a.txt"));
        assert_eq!(row.file_path.as_deref(), Some("2023/validation/a.txt"));
    }

    #[test]
    fn attachments_are_optional() {
        let raw = r#"{"rows":[{"row":{
            "task_id":"t2","Question":"q","Level":"2","Final answer":"x"
        }}]}"#;

        let response: HfResponse = serde_json::from_str(raw).expect("parse hf response");
        let row = &response.rows[0].row;
        assert!(row.file_name.is_none());
        assert!(row.file_path.is_none());
    }

    #[test]
    fn the_verdict_round_trips_through_json() {
        let output = GaiaOutput {
            is_solvable: true,
            unsolvable_reason: String::new(),
            final_answer: "42".to_owned(),
        };

        let json = serde_json::to_string(&output).expect("serialize verdict");
        let parsed: GaiaOutput = serde_json::from_str(&json).expect("deserialize verdict");

        assert!(parsed.is_solvable);
        assert_eq!(parsed.final_answer, "42");
    }
}
