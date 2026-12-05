//! 单轮进化的 token 预算。
//!
//! # 为什么要有这个
//!
//! 进化循环默认是**后台自动跑**的，每轮消耗真实 token。
//! 结构上限（用例条数 / 重复次数 / 候选数 / 代数）约束的是
//! 「跑多少条用例」，**管不住花了多少钱**——单条用例的 token 用量
//! 不是常数，而且进化循环自己就能把成本推上去：
//! 提示词变长会抬高每一轮的输入 token（工具 schema 占大头），
//! `max_steps` 维度还能合法地把步数调大。
//!
//! 更糟的是**失控是静默的**：候选被拒绝时循环正常结束，
//! 用户看不出这一轮花了多少，只有账单能发现。
//!
//! # 口径
//!
//! - **用 token 数，不用钱**：token 是直接观测量（LLM 调用返回 usage）；
//!   钱需要单价表，而仓库不内置价格表（要手工配
//!   `ZEPHYR_PRICE_INPUT_PER_MTOK` / `ZEPHYR_PRICE_OUTPUT_PER_MTOK`），
//!   缺配置时成本维度根本不可用。输入/输出单价又不同，
//!   钱的口径要分两项算，token 是一个数，直接比。
//! - **单轮预算跨代累计**：多代搜索里每一代都花钱，
//!   预算要管住的是「一轮」的总花费。
//! - **基线评估也算数**：基线同样要跑一遍用例、同样花钱。

/// 单轮进化的 token 预算。
///
/// `limit` 为 `None` 表示**不限**；`Some(0)` 同样按不限处理
/// （与其它环境变量「0 = 没配」的惯例一致）。
#[derive(Clone, Debug, Default)]
pub struct TokenBudget {
    limit: Option<u64>,
    spent: u64,
}

impl TokenBudget {
    /// 新建预算。`limit` 为 `None` 或 `0` 表示不限。
    pub fn new(limit: Option<u64>) -> Self {
        Self {
            limit: limit.filter(|value| *value > 0),
            spent: 0,
        }
    }

    /// 是否已触顶（且确实设了上限）。
    pub fn exhausted(&self) -> bool {
        match self.limit {
            Some(limit) => self.spent >= limit,
            None => false,
        }
    }

    /// 记一笔花费。
    ///
    /// 返回 `false` 表示**这笔之后已超限**，调用方应停止继续花钱。
    /// 返回 `true` 表示仍在预算内。
    ///
    /// 注意：超限的那笔**照样记账**——超了多少是要如实报告的，
    /// 不能因为「反正超了」就不记。
    pub fn charge(&mut self, tokens: u64) -> bool {
        self.spent = self.spent.saturating_add(tokens);
        !self.exhausted()
    }

    /// 已花费的 token。
    pub fn spent(&self) -> u64 {
        self.spent
    }

    /// 上限；`None` 表示不限。
    pub fn limit(&self) -> Option<u64> {
        self.limit
    }

    /// 剩余可用 token；不限时返回 `None`。
    pub fn remaining(&self) -> Option<u64> {
        self.limit.map(|limit| limit.saturating_sub(self.spent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_limit_is_never_exhausted() {
        let mut budget = TokenBudget::new(None);
        assert!(!budget.exhausted());
        assert!(budget.charge(1_000_000));
        assert!(!budget.exhausted());
        assert_eq!(budget.limit(), None);
        assert_eq!(budget.remaining(), None);
    }

    #[test]
    fn a_zero_limit_means_unlimited() {
        // 0 = 没配（惯例），不能掐断进化。
        let mut budget = TokenBudget::new(Some(0));
        assert_eq!(budget.limit(), None);
        assert!(!budget.exhausted());
        assert!(budget.charge(1_000_000));
        assert!(!budget.exhausted());
    }

    #[test]
    fn charging_up_to_the_limit_stays_within_budget() {
        let mut budget = TokenBudget::new(Some(1000));
        assert!(budget.charge(400));
        assert!(!budget.exhausted());
        // 刚好花到上限：**已触顶**，所以这次 charge 返回 false。
        // 触顶与「超限」是同一件事——都在「别再花了」之后。
        assert!(!budget.charge(600));
        assert!(budget.exhausted());
        assert_eq!(budget.spent(), 1000);
        assert_eq!(budget.remaining(), Some(0));
    }

    #[test]
    fn charging_past_the_limit_reports_overspend() {
        let mut budget = TokenBudget::new(Some(1000));
        assert!(!budget.charge(1500));
        assert!(budget.exhausted());
        // 超的那笔照样记账——超了多少要如实报告。
        assert_eq!(budget.spent(), 1500);
    }

    #[test]
    fn the_limit_is_enforced_not_just_reported() {
        // 这条锁的是「非零值必须真的生效」——
        // 把 charge 的返回值忽略掉的话，预算就只是个摆设。
        let mut budget = TokenBudget::new(Some(1000));
        let mut charged = 0u64;
        for _ in 0..10 {
            if !budget.charge(500) {
                break;
            }
            charged += 500;
        }
        assert_eq!(charged, 500, "超限后必须停止继续花钱");
        assert_eq!(budget.spent(), 1000);
    }

    #[test]
    fn remaining_counts_down() {
        let mut budget = TokenBudget::new(Some(1000));
        assert_eq!(budget.remaining(), Some(1000));
        budget.charge(250);
        assert_eq!(budget.remaining(), Some(750));
    }
}
