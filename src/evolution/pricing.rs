//! 模型价格：内置**可核实**的默认价 + 三级覆盖。
//!
//! # 为什么有内置价格
//!
//! 仓库原约定是「不内置价格表」——理由正当：**臆造的价格比没有价格更坏**。
//! 缺单价时 `mean_cost_usd` 是 `None`，成本维度直接不可用，
//! 文章第 6 条说的「必须看烧了多少」就看不到分母。
//!
//! 但「不内置**无法核实**的价格」和「不内置**任何**价格」是两件事。
//! 百炼托管的模型，其公开定价是**事实**，不是臆造——只是会漂移。
//!
//! 所以这里的取舍是：
//!
//! 1. **只内置仓库实际在用的模型**（Qwen 系列，走百炼网关）；
//! 2. **每条价格带来源与生效月份**（`source` / `as_of`），
//!    用户能判断这个数字有多新；
//! 3. **汇率也是显式配置**——人民币定价要换算成美元，
//!    汇率同样是会漂移的事实，不能拍脑袋写死；
//! 4. **内置表未命中 → 成本仍是 `None`**——不编数字。
//!
//! # 三级优先级
//!
//! ```text
//! ZEPHYR_PRICE_INPUT_PER_MTOK / OUTPUT_PER_MTOK   ← 最高：显式覆盖（美元）
//!   ↓ 未设置
//! ZEPHYR_MODEL_REGISTRY 里的 input_per_mtok       ← 次高：逐模型配置（美元）
//!   ↓ 未配置
//! 内置默认价表                                       ← 兜底（人民币 + 汇率）
//!   ↓ 未命中
//! None（该模型无价格）—— 不编数字
//! ```
//!
//! # 单位
//!
//! - 内置表：**人民币元 / 百万 token**（与百炼公布的计价单位一致）；
//! - 对外一律**美元 / 百万 token**（`ExperimentConfig::model_prices` 的约定）。
//!
//! 换算用 `ZEPHYR_CNY_USD_RATE`（默认 `0.14`）。
//!
//! 设计文档：[`docs/design/evolution-pricing.md`](../../../docs/design/evolution-pricing.md)。

use std::collections::HashMap;

use crate::constant::{PRICE_INPUT_PER_MTOK_ENV, PRICE_OUTPUT_PER_MTOK_ENV};

use super::registry::ModelSpec;

/// 人民币兑美元的汇率。
///
/// 默认值是**近似的**——它只用来把人民币定价换算成美元做量级比较，
/// 不是汇率报价。漂移的影响是「成本数字偏几个百分点」，
/// 而**不是**「成本数字是编的」。
///
/// 需要精确时用 `ZEPHYR_CNY_USD_RATE` 覆盖。
pub const DEFAULT_CNY_USD_RATE: f64 = 0.14;

/// 汇率环境变量名。
pub const CNY_USD_RATE_ENV: &str = "ZEPHYR_CNY_USD_RATE";

/// 一条模型价格。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PriceEntry {
    /// 模型 ID（与百炼的模型 ID 一致）。
    pub model: &'static str,
    /// 输入单价（**人民币元** / 百万 token）。
    pub input_cny_per_mtok: f64,
    /// 输出单价（**人民币元** / 百万 token）。embedding 模型没有输出侧。
    pub output_cny_per_mtok: f64,
    /// 价格来源（可公开查证的定价页）。
    pub source: &'static str,
    /// 价格适用的时间（YYYY-MM）。
    pub as_of: &'static str,
}

/// 百炼公开定价页（中国大陆区域，标准调用非 Batch）。
pub const BAILIAN_PRICING_URL: &str = "https://help.aliyun.com/zh/model-studio/model-pricing";

/// 内置默认价表。
///
/// 只覆盖**仓库实际在用的**模型：
/// - `qwen-plus`（默认模型 `GPT_6_LUNA_PRO_MODEL`）
/// - `qwen-max`（`ZEPHYR_EVOLUTION_MODELS` 的候选之一）
/// - `text-embedding-v3`（`TEXT_EMBEDDING_3_SMALL_MODEL`）
///
/// 价格取百炼中国大陆区域的**标准调用**（非 Batch、非限时折扣）价。
///
/// ⚠️ **会漂移**。用户应定期核对上表的定价页；
/// 需要精确值时用环境变量覆盖。
pub const DEFAULT_PRICES: &[PriceEntry] = &[
    PriceEntry {
        model: "qwen-plus",
        // 0<Token≤128K 阶梯档；仓库的 max_tokens 默认 2048，远低于此。
        input_cny_per_mtok: 0.8,
        output_cny_per_mtok: 2.0,
        source: BAILIAN_PRICING_URL,
        as_of: "2026-12",
    },
    PriceEntry {
        model: "qwen-max",
        input_cny_per_mtok: 2.4,
        output_cny_per_mtok: 9.6,
        source: BAILIAN_PRICING_URL,
        as_of: "2026-12",
    },
    PriceEntry {
        model: "text-embedding-v3",
        input_cny_per_mtok: 0.5,
        // embedding 只按输入计费，输出侧记 0。
        output_cny_per_mtok: 0.0,
        source: BAILIAN_PRICING_URL,
        as_of: "2026-12",
    },
];

/// 查内置价表。
pub fn lookup(model: &str) -> Option<&'static PriceEntry> {
    DEFAULT_PRICES.iter().find(|entry| entry.model == model)
}

/// 汇率（可被 `ZEPHYR_CNY_USD_RATE` 覆盖）。
pub fn cny_usd_rate() -> f64 {
    crate::env::env_f64(CNY_USD_RATE_ENV).unwrap_or(DEFAULT_CNY_USD_RATE)
}

/// 价格解析的结果，带来源说明。
#[derive(Clone, Debug)]
pub struct ResolvedPrice {
    /// 每百万 token 的美元单价（输入、输出）。
    pub usd_per_mtok: (f64, f64),
    /// 价格来自哪里（用于报告里如实标注）。
    pub origin: PriceOrigin,
}

/// 单价的来源。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PriceOrigin {
    /// 环境变量显式覆盖（美元）。
    Env,
    /// 模型注册表逐模型配置（美元）。
    Registry,
    /// 内置默认价（人民币，已按汇率换算）。
    Builtin { as_of: &'static str },
}

impl PriceOrigin {
    /// 报告用的中文说明。
    pub fn label(&self) -> String {
        match self {
            PriceOrigin::Env => "环境变量覆盖".to_owned(),
            PriceOrigin::Registry => "模型注册表配置".to_owned(),
            PriceOrigin::Builtin { as_of } => format!("百炼公开定价（{as_of}）"),
        }
    }
}

/// 解析后的价格集合。
#[derive(Clone, Debug, Default)]
pub struct PriceBook {
    /// 模型 ID → 单价。
    pub prices: HashMap<String, (f64, f64)>,
    /// 模型 ID → 来源。
    pub origins: HashMap<String, PriceOrigin>,
}

impl PriceBook {
    /// 查某模型的单价。
    pub fn get(&self, model: &str) -> Option<(f64, f64)> {
        self.prices.get(model).copied()
    }

    /// 查某模型的来源。
    pub fn origin(&self, model: &str) -> Option<&PriceOrigin> {
        self.origins.get(model)
    }

    /// 单价集合（供 `ExperimentConfig::model_prices` 用）。
    pub fn to_rate_map(&self) -> HashMap<String, (f64, f64)> {
        self.prices.clone()
    }

    /// 报告用的价格来源说明（用于在 UI 上如实标注数字的出处）。
    ///
    /// 没有价格时返回 `None`——不编来源。
    pub fn source_label(&self, model: &str) -> Option<String> {
        self.origin(model).map(|origin| origin.label())
    }
}

/// 按三级优先级解析价格。
///
/// `registry` 是 `ZEPHYR_MODEL_REGISTRY` 读进来的逐模型配置
/// （**美元** / 百万 token）。
pub fn resolve(current_model: &str, registry: &[(String, Option<f64>, Option<f64>)]) -> PriceBook {
    let mut book = PriceBook::default();

    // 1) 内置默认价（人民币 → 美元）。
    let rate = cny_usd_rate();
    let mut candidates: Vec<&str> = DEFAULT_PRICES.iter().map(|e| e.model).collect();
    if !candidates.contains(&current_model) {
        candidates.push(current_model);
    }
    for model in candidates {
        if let Some(entry) = lookup(model) {
            book.prices.insert(
                model.to_owned(),
                (
                    entry.input_cny_per_mtok * rate,
                    entry.output_cny_per_mtok * rate,
                ),
            );
            book.origins.insert(
                model.to_owned(),
                PriceOrigin::Builtin { as_of: entry.as_of },
            );
        }
    }

    // 2) 模型注册表逐模型配置（美元）——优先于内置价。
    for (model, input, output) in registry {
        let (Some(input), Some(output)) = (input, output) else {
            continue;
        };
        book.prices.insert(model.clone(), (*input, *output));
        book.origins.insert(model.clone(), PriceOrigin::Registry);
    }

    // 3) 环境变量显式覆盖（美元）——最高优先级。
    let env_input = crate::env::env_f64(PRICE_INPUT_PER_MTOK_ENV);
    let env_output = crate::env::env_f64(PRICE_OUTPUT_PER_MTOK_ENV);
    if let (Some(input), Some(output)) = (env_input, env_output) {
        // 环境变量是「全局单价」，对**所有**已知模型生效。
        let models: Vec<String> = book.prices.keys().cloned().collect();
        for model in models {
            book.prices.insert(model.clone(), (input, output));
            book.origins.insert(model, PriceOrigin::Env);
        }
    }

    book
}

/// 按三级优先级解析价格（内置默认价 → 注册表 → 环境变量）。
///
/// `registry` 是模型注册表（逐模型单价，**美元** / 百万 token）。
///
/// 优先级**从低到高**：内置默认价 < 注册表 < 环境变量。
///
/// 与 [`resolve`] 的区别只是这里吃的是 [`ModelSpec`] 而不是元组——
/// 让调用点不必自己拆字段。
pub fn resolve_prices(current_model: &str, registry: &[ModelSpec]) -> PriceBook {
    let entries: Vec<(String, Option<f64>, Option<f64>)> = registry
        .iter()
        .map(|spec| (spec.id.clone(), spec.input_per_mtok, spec.output_per_mtok))
        .collect();
    resolve(current_model, &entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_builtin_table_covers_the_models_the_repo_actually_uses() {
        // 默认模型。
        assert!(lookup(crate::constant::GPT_6_LUNA_PRO_MODEL).is_some());
        // embedding 模型。
        assert!(lookup(crate::constant::TEXT_EMBEDDING_3_SMALL_MODEL).is_some());
    }

    #[test]
    fn an_unknown_model_has_no_price() {
        // 不编数字——用户接了别的厂商就是没有价格。
        assert!(lookup("some-other-vendor/model").is_none());
    }

    #[test]
    fn the_builtin_prices_are_converted_to_usd() {
        let book = resolve("qwen-plus", &[]);
        let (input, output) = book.get("qwen-plus").expect("内置价应命中");
        let rate = cny_usd_rate();
        assert!((input - 0.8 * rate).abs() < 1e-9);
        assert!((output - 2.0 * rate).abs() < 1e-9);
    }

    #[test]
    fn the_registry_overrides_the_builtin_price() {
        let registry = vec![("qwen-plus".to_owned(), Some(1.0), Some(4.0))];
        let book = resolve("qwen-plus", &registry);
        let (input, output) = book.get("qwen-plus").unwrap();
        assert!((input - 1.0).abs() < 1e-9);
        assert!((output - 4.0).abs() < 1e-9);
        assert_eq!(book.origin("qwen-plus"), Some(&PriceOrigin::Registry));
    }

    #[test]
    fn an_incomplete_registry_entry_does_not_override() {
        // 只配了输入单价 → 不算配置完整，不覆盖。
        let registry = vec![("qwen-plus".to_owned(), Some(1.0), None)];
        let book = resolve("qwen-plus", &registry);
        assert_eq!(
            book.origin("qwen-plus"),
            Some(&PriceOrigin::Builtin { as_of: "2026-12" })
        );
    }

    #[test]
    fn an_unknown_model_stays_priceless_after_resolution() {
        let book = resolve("some-other-vendor/model", &[]);
        assert!(book.get("some-other-vendor/model").is_none());
    }

    #[test]
    fn the_embedding_model_has_no_output_cost() {
        let entry = lookup(crate::constant::TEXT_EMBEDDING_3_SMALL_MODEL).unwrap();
        assert!(entry.output_cny_per_mtok == 0.0);
    }

    #[test]
    fn every_builtin_price_declares_its_source_and_date() {
        // 「不内置无法核实的价格」——每条都必须能查证。
        for entry in DEFAULT_PRICES {
            assert!(!entry.source.is_empty());
            assert!(entry.as_of.len() == 7, "as_of 应为 YYYY-MM");
        }
    }
}
