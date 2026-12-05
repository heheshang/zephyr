//! 打印真实用例的 holdout 切分结果（人工核对用）。
//!
//! ```text
//! cargo run --example holdout_preview
//! ```

use zephyr::evolution::{case::load_default_cases, holdout::split_cases};

fn main() -> anyhow::Result<()> {
    let cases = load_default_cases()?;
    let split = split_cases(&cases, zephyr::evolution::DEFAULT_HOLDOUT_RATIO);

    println!("总计 {} 条用例", cases.len());
    println!("可见 {} 条：", split.visible.len());
    for case in &split.visible {
        println!("  - {} [{}]", case.case_id, case.tier);
    }
    println!("隐藏 {} 条（提案者看不到）：", split.holdout.len());
    for case in &split.holdout {
        println!("  - {} [{}]", case.case_id, case.tier);
    }
    Ok(())
}
