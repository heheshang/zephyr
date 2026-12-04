//! 模型注册表：模型替换维度的候选来源。
//!
//! 默认从 `ZEPHYR_MODEL_REGISTRY`（JSON 文件）读取；没有配置时使用
//! 当前模型 + `ZEPHYR_EVOLUTION_MODELS` 或内置的 Qwen 系列备选。

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelSpec {
    pub id: String,
    #[serde(default)]
    pub input_per_mtok: Option<f64>,
    #[serde(default)]
    pub output_per_mtok: Option<f64>,
    #[serde(default)]
    pub notes: String,
}

pub fn load_registry(current: &str) -> Vec<ModelSpec> {
    if let Ok(path) = std::env::var("ZEPHYR_MODEL_REGISTRY")
        && let Ok(content) = std::fs::read_to_string(&path)
        && let Ok(mut specs) = serde_json::from_str::<Vec<ModelSpec>>(&content)
    {
        if !specs.iter().any(|spec| spec.id == current) {
            specs.insert(0, spec(current));
        }
        return dedup(specs);
    }

    let mut ids = vec![current.to_owned()];
    if let Ok(list) = std::env::var("ZEPHYR_EVOLUTION_MODELS") {
        ids.extend(list.split(',').map(|id| id.trim().to_owned()));
    } else {
        ids.extend([
            "qwen-turbo".to_owned(),
            "qwen-plus".to_owned(),
            "qwen-max".to_owned(),
        ]);
    }

    dedup(ids.into_iter().map(|id| spec(&id)).collect())
}

fn spec(id: &str) -> ModelSpec {
    ModelSpec {
        id: id.to_owned(),
        input_per_mtok: None,
        output_per_mtok: None,
        notes: String::new(),
    }
}

fn dedup(specs: Vec<ModelSpec>) -> Vec<ModelSpec> {
    let mut seen = std::collections::HashSet::new();
    specs
        .into_iter()
        .filter(|spec| seen.insert(spec.id.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_always_contains_the_current_model() {
        let registry = load_registry("qwen-plus");
        assert!(registry.iter().any(|spec| spec.id == "qwen-plus"));
        let unique = registry
            .iter()
            .map(|spec| spec.id.clone())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(unique.len(), registry.len());
    }
}
