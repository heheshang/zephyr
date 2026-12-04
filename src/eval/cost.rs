//! 基于 token 用量的成本估算。
//!
//! # 为什么不让代码内置价格表
//!
//! 模型价格会变，且同一个网关可能按不同合约计价。写死一张价格表，
//! 过几个月就会得到"看起来精确、实际错误"的成本数字——这比没有更糟。
//!
//! 因此只在**用户显式配置**单价时估算：
//!
//! - `ZEPHYR_PRICE_INPUT_PER_MTOK`
//! - `ZEPHYR_PRICE_OUTPUT_PER_MTOK`
//!
//! 单位是"每百万 token 的美元价格"。两个都缺失时返回 `None`，
//! 轨迹里保持 `null`。

use crate::{
    constant::{PRICE_INPUT_PER_MTOK_ENV, PRICE_OUTPUT_PER_MTOK_ENV},
    env::env_f64,
};

/// 用显式单价计算成本（纯函数，便于测试）。
pub fn estimate(input_tokens: u64, output_tokens: u64, input_rate: f64, output_rate: f64) -> f64 {
    input_tokens as f64 / 1_000_000.0 * input_rate
        + output_tokens as f64 / 1_000_000.0 * output_rate
}

/// 从环境变量读取单价并估算；未配置时返回 `None`。
pub fn estimate_from_env(input_tokens: u64, output_tokens: u64) -> Option<f64> {
    let input_rate = env_f64(PRICE_INPUT_PER_MTOK_ENV)?;
    let output_rate = env_f64(PRICE_OUTPUT_PER_MTOK_ENV)?;
    Some(estimate(
        input_tokens,
        output_tokens,
        input_rate,
        output_rate,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_is_computed_per_million_tokens() {
        // 输入 1M token、$2/M；输出 0.5M token、$8/M → 2 + 4 = 6
        assert_eq!(estimate(1_000_000, 500_000, 2.0, 8.0), 6.0);
    }

    #[test]
    fn zero_usage_costs_nothing() {
        assert_eq!(estimate(0, 0, 2.0, 8.0), 0.0);
    }
}
