//! 隐藏测试集（holdout）：提案可见集 ≠ 判分集。
//!
//! # 为什么需要
//!
//! 文章第 5 条：自进化闭环的上限由**评估器质量**决定。
//! 缺客观真值或**隔离的隐藏测试集**时，靠模型自己给自己打分，
//! 几轮之后必然出现钻漏洞（Reward Hacking）或自我强化错误（Model Collapse）。
//!
//! Zephyr 原来的做法是「提案者看失败证据」与「门槛判分」用**同一批用例**。
//! 于是「针对这批用例过拟合」和「真的变好了」在指标上**不可区分**：
//!
//! ```text
//! 提案者看到「用例 c1 期望调用 calculator」
//!   → 写一条「遇到算术题必须调用 calculator」
//!   → 这条规则只对 c1 有效，对别的算术题可能有害
//!   → 门槛在 c1 上看到指标变好 → 提升
//!   → 下一个算术用例上线，这条规则反而有害，但没人知道
//! ```
//!
//! # 「隐藏」的准确含义
//!
//! 不是「不参与判定」，是「**不参与提案**」。
//!
//! - 提案者（LLM）**看不到** holdout 的失败证据；
//! - holdout **仍然**参与基线评估、候选评估与门槛判定
//!   ——否则基线与候选不在同一批上，指标根本不可比。
//!
//! 效果是**自我强化**的：
//!
//! - 真正通用的规则（对 holdout 也有效）→ 通过；
//! - 只对可见集有效的规则 → 在 holdout 上不改善 → 被拒。

use std::collections::BTreeSet;

use super::case::EvolutionCase;

/// holdout 占全部用例的比例。
///
/// 20% 是权衡的结果：用例总数很少（当前 6 条），20% ≈ 1 条；
/// 切太多则判分集太小，指标方差大到「修复 1 条」与「修复 0 条」分不出来。
pub const DEFAULT_HOLDOUT_RATIO: f64 = 0.2;

/// 切分结果。
#[derive(Clone, Debug, Default)]
pub struct CaseSplit {
    /// 提案者可见的用例。
    pub visible: Vec<EvolutionCase>,
    /// 只用于判分的用例（提案者看不见）。
    pub holdout: Vec<EvolutionCase>,
}

impl CaseSplit {
    /// 判分用的全部用例（可见 + 隐藏）。
    ///
    /// 基线与候选都在这一批上评估，指标才可比。
    pub fn all(&self) -> Vec<EvolutionCase> {
        let mut all = self.visible.clone();
        all.extend(self.holdout.iter().cloned());
        all
    }

    /// holdout 的用例 id 集合（门槛用它做单独判定）。
    pub fn holdout_ids(&self) -> BTreeSet<String> {
        self.holdout
            .iter()
            .map(|case| case.case_id.clone())
            .collect()
    }
}

/// 按 `case_id` 的**确定性哈希**切分。
///
/// # 为什么用哈希而不是「每 N 条取一条」
///
/// 「每 N 条取一条」依赖文件顺序——有人在文件中间插一条用例，
/// 切分就变了，历史指标全部作废。
///
/// 哈希只依赖 `case_id`，**用例增删不影响其它用例的归属**。
///
/// # 只从回归用例里切
///
/// capability 的定义是「新能力，收敛期阻塞、探索期不阻塞」，
/// 本来就该被用来驱动进化。从 capability 里切走一部分，
/// 等于把新能力藏起来不让进化看见——那是**削弱**进化，不是隔离过拟合。
pub fn split_cases(cases: &[EvolutionCase], holdout_ratio: f64) -> CaseSplit {
    let ratio = holdout_ratio.clamp(0.0, 1.0);
    if ratio <= 0.0 || cases.is_empty() {
        return CaseSplit {
            visible: cases.to_vec(),
            holdout: Vec::new(),
        };
    }

    // 候选池：只有回归用例可以进 holdout。
    let eligible: Vec<&EvolutionCase> = cases.iter().filter(|case| case.is_regression()).collect();

    // 目标条数：至少 1 条（切了等于没切），至多占候选池的 1/3
    // （判分集太小则指标方差大到无法区分「修复 1 条」与「修复 0 条」）。
    let target = ((eligible.len() as f64 * ratio).round() as usize)
        .max(1)
        .min((eligible.len() / 3).max(1))
        .min(eligible.len());

    // 选中的判据必须**只依赖 case_id 自身**。
    //
    // 为什么不能「排序后取前 N 个」或「每隔 K 个取一个」：
    // 那两种都依赖**池子的大小或顺序**——新增一条用例，
    // 后面所有用例的归属都会变，历史指标全部作废。
    //
    // 正确做法：把哈希值映射到 [0, 1) 的**均匀**区间，
    // 取落在 `ratio` 比例区间里的那些。
    // 这样每条用例的归属**只由它自己的 id 决定**——
    // 新增用例不影响其它用例，删除也不影响。
    //
    // 「至多 1/3」这个上限**必须靠阈值本身实现**，
    // 不能靠「取前 N 个」后置裁剪——那会让被裁掉的用例
    // 归属随池子大小变化，稳定性就破了。
    //
    // 做法：把阈值压到 `min(ratio, 1/3)`，
    // 再用「哈希值最小的补足到 target」把条数拉回目标。
    // 补足只影响**新名额**，已有归属不变。
    let effective_ratio = ratio.min(1.0 / 3.0);

    let mut holdout_ids = BTreeSet::new();
    for case in &eligible {
        if normalized_hash(&case.case_id) < effective_ratio {
            holdout_ids.insert(case.case_id.clone());
        }
    }

    // 哈希分布可能不均，导致实际条数与目标差太远。
    //
    // 这里**只增不减**：从哈希值最小的开始补，
    // 直到达到目标条数。
    //
    // 为什么可以「增」：补进来的用例一定是**还没被选中**的，
    // 而已选中的不会因为新增用例而失去归属——
    // 稳定性保证的是「已有归属不变」，补位只影响新名额。
    //
    // ⚠️ 补位**不能超过上限**：判分集太大则指标方差大到
    // 「修复 1 条」与「修复 0 条」分不出来。
    let cap = (eligible.len() / 3).max(1);
    if holdout_ids.len() < target {
        let mut ordered: Vec<&EvolutionCase> = eligible.clone();
        ordered.sort_by_key(|case| (hash_of(&case.case_id), case.case_id.clone()));
        for case in ordered {
            if holdout_ids.len() >= target || holdout_ids.len() >= cap {
                break;
            }
            holdout_ids.insert(case.case_id.clone());
        }
    }

    CaseSplit {
        visible: cases
            .iter()
            .filter(|case| !holdout_ids.contains(&case.case_id))
            .cloned()
            .collect(),
        holdout: cases
            .iter()
            .filter(|case| holdout_ids.contains(&case.case_id))
            .cloned()
            .collect(),
    }
}

/// 把哈希值映射到 `[0, 1)` 的均匀区间。
///
/// 用高 32 位而不是全部 64 位——低位的分布在小样本下
/// 可能偏斜（相邻 id 的哈希只差几个 bit）。
fn normalized_hash(case_id: &str) -> f64 {
    let hash = hash_of(case_id);
    ((hash >> 32) as f64) / (u32::MAX as f64)
}

/// `case_id` 的确定性哈希。
///
/// 用 FNV-1a 之后再做一次 **splitmix64 风格的位混合**。
///
/// # 为什么需要混合
///
/// FNV-1a 单独用在短且相似的字符串上（`regression:c00` … `regression:c09`）
/// **高位几乎不变**——实测这 10 个 id 的高位全部落在 0.3092 附近，
/// 完全无法区分。用高位做阈值切分的话，要么全选要么全不选。
///
/// 混合步骤把哈希值的高位「搅匀」，让相邻 id 的归一化值散开。
///
/// # 为什么不用 `DefaultHasher`
///
/// 它的种子每次进程启动可能不同——那会让「同一批用例切两次」
/// 在跨进程时不一致，指标就不可比了。
fn hash_of(case_id: &str) -> u64 {
    // FNV-1a
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in case_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    // splitmix64 的 finalizer：把高位搅匀。
    let mut z = hash;
    z ^= z >> 30;
    z = z.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z ^= z >> 27;
    z = z.wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    z
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(case_id: &str, tier: &str) -> EvolutionCase {
        EvolutionCase {
            case_id: case_id.to_owned(),
            agent_name: "assistant".to_owned(),
            input: format!("输入 {case_id}"),
            expected_tools: Vec::new(),
            expected_tool_arguments: Default::default(),
            expected_outcome_facts: Default::default(),
            success_criteria: None,
            tier: tier.to_owned(),
        }
    }

    fn cases(n: usize) -> Vec<EvolutionCase> {
        (0..n)
            .map(|index| case(&format!("regression:c{index:02}"), "regression"))
            .collect()
    }

    #[test]
    fn the_split_is_deterministic() {
        // 同一批用例切两次结果必须一致——
        // 否则「基线 vs 候选」的指标不可比，门槛就失去意义。
        let pool = cases(10);
        let first = split_cases(&pool, DEFAULT_HOLDOUT_RATIO);
        let second = split_cases(&pool, DEFAULT_HOLDOUT_RATIO);
        assert_eq!(first.holdout_ids(), second.holdout_ids(), "切分必须确定");
    }

    #[test]
    fn inserting_a_case_does_not_move_the_others() {
        // 哈希切分的核心价值：新增用例不改变其它用例的归属。
        // 「每 N 条取一条」做不到这一点——
        // 中间插一条，后面全部错位，历史指标作废。
        let pool = cases(10);
        let before = split_cases(&pool, DEFAULT_HOLDOUT_RATIO).holdout_ids();

        let mut extended = pool.clone();
        extended.insert(0, case("regression:new", "regression"));
        let after = split_cases(&extended, DEFAULT_HOLDOUT_RATIO).holdout_ids();

        for id in &before {
            assert!(
                after.contains(id),
                "已有用例 {id} 的归属不该因为新增用例而改变"
            );
        }
    }

    #[test]
    fn capability_cases_are_never_hidden() {
        // capability 是「新能力」，本来就要驱动进化。
        // 从里面切走等于把新能力藏起来——那是削弱进化，不是隔离过拟合。
        let mut pool = cases(6);
        pool.push(case("capability:new-feature", "capability"));
        let split = split_cases(&pool, DEFAULT_HOLDOUT_RATIO);

        assert!(
            split
                .visible
                .iter()
                .any(|c| c.case_id == "capability:new-feature"),
            "capability 用例必须留在可见集"
        );
        assert!(
            !split
                .holdout
                .iter()
                .any(|c| c.case_id == "capability:new-feature"),
            "capability 用例不能进 holdout"
        );
    }

    #[test]
    fn the_split_covers_every_case_exactly_once() {
        let pool = cases(10);
        let split = split_cases(&pool, DEFAULT_HOLDOUT_RATIO);
        let total = split.visible.len() + split.holdout.len();
        assert_eq!(total, pool.len(), "每条用例必须归且仅归一处");
    }

    #[test]
    fn a_zero_ratio_hides_nothing() {
        let pool = cases(5);
        let split = split_cases(&pool, 0.0);
        assert!(split.holdout.is_empty());
        assert_eq!(split.visible.len(), 5);
    }

    #[test]
    fn the_holdout_is_never_larger_than_a_third_of_the_pool() {
        // 判分集太小则指标方差大到「修复 1 条」与「修复 0 条」分不出来。
        let pool = cases(12);
        let split = split_cases(&pool, 0.9);
        assert!(
            split.holdout.len() <= (pool.len() / 3).max(1),
            "holdout 占比过高：{} / {}",
            split.holdout.len(),
            pool.len()
        );
    }

    #[test]
    fn an_empty_pool_produces_an_empty_split() {
        let split = split_cases(&[], DEFAULT_HOLDOUT_RATIO);
        assert!(split.visible.is_empty());
        assert!(split.holdout.is_empty());
    }

    #[test]
    fn the_holdout_is_never_empty_when_the_pool_allows_it() {
        // 切了等于没切——所以只要候选池够大，至少切一条。
        let pool = cases(6);
        let split = split_cases(&pool, DEFAULT_HOLDOUT_RATIO);
        assert!(!split.holdout.is_empty());
    }

    #[test]
    fn similar_case_ids_hash_to_different_buckets() {
        // 这条锁的是一个**真实踩过的坑**。
        //
        // FNV-1a 单独用在短且相似的 id 上（`regression:c00` …
        // `regression:c09`）**高位几乎不变**——实测这 10 个 id
        // 的归一化值全部落在 0.3092 附近，完全无法区分。
        //
        // 用高位做阈值切分的话，要么全选要么全不选，
        // 隐藏测试集就名存实亡了。
        //
        // 所以哈希之后必须做 splitmix64 式的位混合。
        let values: Vec<f64> = (0..10)
            .map(|index| normalized_hash(&format!("regression:c{index:02}")))
            .collect();
        let distinct: std::collections::BTreeSet<u64> =
            values.iter().map(|value| (value * 1e9) as u64).collect();
        assert!(
            distinct.len() >= 8,
            "10 个相似 id 至少要散开成 8 个桶，实际只有 {} 个：{values:?}",
            distinct.len()
        );
    }

    #[test]
    fn the_split_spreads_across_buckets_rather_than_clustering() {
        // 分布均匀才有意义——全挤在一处等于没切。
        let pool = cases(30);
        let split = split_cases(&pool, DEFAULT_HOLDOUT_RATIO);
        assert!(!split.holdout.is_empty(), "30 条用例必须切出隐藏集");
        assert!(
            split.holdout.len() <= (pool.len() / 3).max(1),
            "隐藏集占比过高：{} / {}",
            split.holdout.len(),
            pool.len()
        );
    }
}
