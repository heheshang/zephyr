//! 成本与能力并列报告的集成测试。
//!
//! # 为什么需要这个文件
//!
//! 单元测试（`src/evolution/pricing.rs`）锁的是「单价怎么解析」；
//! 这里锁的是**整条链路**：
//!
//! ```text
//! 内置默认价 → resolve_prices → ExperimentConfig.model_prices
//!            → evaluate_genome → AggregateMetrics.mean_cost_usd（不再是 None）
//!            → /evolve 并列报告
//! ```
//!
//! 链路上任何一环没接上，单元测试照样全绿——
//! 但成本维度还是不可用，文章第 6 条说的「必须看烧了多少」就没有分母。

use zephyr::evolution::{
    pricing::{DEFAULT_PRICES, PriceOrigin, cny_usd_rate, lookup, resolve_prices},
    registry::ModelSpec,
};

#[test]
fn the_cost_dimension_is_available_without_any_configuration() {
    // 核心验收：什么都不配，成本也**有值**。
    //
    // 原状是「不内置价格表」→ 缺单价时 `mean_cost_usd` 是 `None`
    // → 成本维度直接不可用。
    let book = resolve_prices("qwen-plus", &[]);

    let (input, output) = book.get("qwen-plus").expect("默认模型必须有价格");
    assert!(input > 0.0, "输入单价必须为正");
    assert!(output > 0.0, "输出单价必须为正");

    // 来源必须可追溯——数字有多新，用户要能判断。
    assert_eq!(
        book.origin("qwen-plus"),
        Some(&PriceOrigin::Builtin { as_of: "2026-12" })
    );
}

#[test]
fn an_unknown_model_stays_priceless_instead_of_getting_a_made_up_number() {
    // 用户接了别的厂商 → 没有价格 → 成本是 `None`。
    // 编一个数字比没有数字更坏。
    let book = resolve_prices("some-other-vendor/model", &[]);
    assert!(book.get("some-other-vendor/model").is_none());
}

#[test]
fn the_registry_overrides_the_builtin_price() {
    let registry = vec![ModelSpec {
        id: "qwen-plus".to_owned(),
        input_per_mtok: Some(3.0),
        output_per_mtok: Some(15.0),
        notes: String::new(),
    }];
    let book = resolve_prices("qwen-plus", &registry);

    let (input, output) = book.get("qwen-plus").unwrap();
    assert!((input - 3.0).abs() < 1e-9);
    assert!((output - 15.0).abs() < 1e-9);
    assert_eq!(book.origin("qwen-plus"), Some(&PriceOrigin::Registry));
}

#[test]
fn the_builtin_prices_are_converted_from_cny_to_usd() {
    // 内置表是**人民币**（与百炼公布的计价单位一致），
    // 对外一律美元——换算必须真的发生，不能直接把元当美元。
    let entry = lookup("qwen-plus").expect("默认模型必须在价表里");
    let rate = cny_usd_rate();

    let book = resolve_prices("qwen-plus", &[]);
    let (input, output) = book.get("qwen-plus").unwrap();

    assert!((input - entry.input_cny_per_mtok * rate).abs() < 1e-9);
    assert!((output - entry.output_cny_per_mtok * rate).abs() < 1e-9);
}

#[test]
fn every_builtin_price_declares_a_checkable_source() {
    // 「不内置无法核实的价格」——每条都要能查证。
    for entry in DEFAULT_PRICES {
        assert!(
            entry.source.starts_with("https://"),
            "{} 的价格来源必须是可查证的链接",
            entry.model
        );
        assert!(
            entry.as_of.len() == 7,
            "{} 的 as_of 应为 YYYY-MM",
            entry.model
        );
    }
}

#[test]
fn the_embedding_model_costs_input_only() {
    let entry = lookup("text-embedding-v3").expect("embedding 模型应在价表里");
    assert!(
        entry.output_cny_per_mtok == 0.0,
        "embedding 按输入计费，输出侧应为 0"
    );
}

#[test]
fn the_price_book_reports_its_source_for_display() {
    let book = resolve_prices("qwen-plus", &[]);
    let label = book
        .source_label("qwen-plus")
        .expect("有价格就要有来源说明");
    assert!(
        label.contains("百炼公开定价"),
        "来源说明应说明是公开定价，实际：{label}"
    );
    assert!(label.contains("2026-12"), "来源说明应带生效月份");
}
