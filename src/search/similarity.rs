//! 余弦相似度。
//!
//! 检索栈的数学基础：向量检索与混合检索都靠它打分。

/// 计算两个向量的余弦相似度。
///
/// 维度不等视为**不可比较**，直接返回 0：vec0 的维度在建库时固定，
/// 换 embedding 模型必须重建库。若按较短向量 `zip` 截断，一个维度
/// 错配的向量仍会得到非零分，检索结果看起来「有点像」，故障却查不出来。
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let norm_a = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        0.0
    } else {
        dot / (norm_a * norm_b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 断言两个浮点数在 `epsilon` 内相等。
    ///
    /// 余弦相似度涉及开方与除法，浮点误差不可避免，
    /// 直接用 `==` 比较会随机失败。
    fn assert_close(actual: f32, expected: f32) {
        let epsilon = 1e-6;
        assert!(
            (actual - expected).abs() < epsilon,
            "期望 {expected}，实际 {actual}（误差超过 {epsilon}）"
        );
    }

    #[test]
    fn identical_vectors_are_maximally_similar() {
        // 完全相同的向量余弦为 1.0。
        // 这条是检索排名的上界：查到的最相似结果分数就是 1.0。
        assert_close(cosine_similarity(&[1.0, 2.0, 3.0], &[1.0, 2.0, 3.0]), 1.0);
    }

    #[test]
    fn a_scalar_multiple_is_also_maximally_similar() {
        // 正比例向量的方向相同，余弦仍为 1.0。
        // 检索里 embedding 归一化与否都会遇到这个情形。
        assert_close(cosine_similarity(&[1.0, 2.0], &[2.0, 4.0]), 1.0);
    }

    #[test]
    fn opposite_vectors_are_maximally_dissimilar() {
        // 方向完全相反，余弦为 -1.0。
        // 下游排序把它放在最后，而不是当成 0.0 混在中游。
        assert_close(cosine_similarity(&[1.0, 0.0], &[-1.0, 0.0]), -1.0);
        assert_close(
            cosine_similarity(&[1.0, 2.0, 3.0], &[-1.0, -2.0, -3.0]),
            -1.0,
        );
    }

    #[test]
    fn orthogonal_vectors_are_neutral() {
        // 正交向量余弦为 0.0。
        assert_close(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]), 0.0);
    }

    #[test]
    fn a_zero_vector_has_no_similarity() {
        // 零向量的模长为 0，余弦无定义。
        // 返回 0.0 而不是 NaN：NaN 参与排序会让比较结果不确定，
        // 在 `partial_cmp` 里会退化成"等于"，把两条记录排成任意顺序。
        assert_close(cosine_similarity(&[0.0, 0.0], &[1.0, 2.0]), 0.0);
        assert_close(cosine_similarity(&[1.0, 2.0], &[0.0, 0.0]), 0.0);
        assert_close(cosine_similarity(&[0.0, 0.0], &[0.0, 0.0]), 0.0);
    }

    #[test]
    fn an_empty_vector_pair_scores_zero() {
        // 空向量的模长也是 0，走同一条零向量分支。
        assert_close(cosine_similarity(&[], &[]), 0.0);
        assert_close(cosine_similarity(&[], &[1.0]), 0.0);
    }

    #[test]
    fn the_result_is_never_nan() {
        // NaN 会毒化下游排序（`partial_cmp` 返回 None）。
        // 任何输入组合都不该产生 NaN。
        let cases: [(&[f32], &[f32]); 6] = [
            (&[0.0, 0.0], &[0.0, 0.0]),
            (&[], &[]),
            (&[1.0], &[1.0]),
            (&[1.0, 0.0], &[0.0, 1.0]),
            (&[-1.0], &[1.0]),
            (&[0.0], &[1.0]),
        ];

        for (a, b) in cases {
            let score = cosine_similarity(a, b);
            assert!(!score.is_nan(), "相似度不应为 NaN：a={a:?} b={b:?}");
            assert!((-1.0..=1.0).contains(&score), "相似度越界：{score}");
        }
    }

    #[test]
    fn a_known_pair_matches_the_hand_computed_value() {
        // 手算：(1*3 + 2*4) / (sqrt(1+4) * sqrt(9+16)) = 11 / (sqrt5 * 5)
        let expected = 11.0 / (5.0_f32.sqrt() * 5.0);
        assert_close(cosine_similarity(&[1.0, 2.0], &[3.0, 4.0]), expected);
    }

    #[test]
    fn similarity_is_symmetric() {
        // 余弦是对称的：交换两个参数结果必须相同。
        // 检索侧有时会交换比较顺序（例如查询与文档互换）。
        let a = [1.0, 2.0, 3.0];
        let b = [4.0, 5.0, 6.0];
        assert_close(cosine_similarity(&a, &b), cosine_similarity(&b, &a));
    }

    #[test]
    fn mismatched_dimensions_are_never_reported_as_similar() {
        // 与 `memory/strategy_store.rs` 的私有同名函数、以及
        // 「vec0 维度固定，换模型需重建库」的约束保持一致：
        // 维度错配是数据问题，不是「相似度低」。
        assert_close(cosine_similarity(&[1.0, 0.0], &[1.0, 0.0, 5.0]), 0.0);
        assert_close(cosine_similarity(&[1.0, 0.0, 5.0], &[1.0, 0.0]), 0.0);
        assert_close(cosine_similarity(&[], &[1.0]), 0.0);
    }
}
