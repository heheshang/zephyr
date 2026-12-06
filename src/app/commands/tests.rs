//! 命令分发测试。
//!
//! `handle_command` 需要一个完整的 `App`（要连 LLM、建知识库），
//! 在单测里造不出来。所以这里测的是**能独立验证的那部分**：
//! 命令名的解析规则。

/// 命令名 → 子命令的解析，与 `handle_command` 保持同一套规则。
///
/// 这份实现与 `handle_command` 的分发逻辑是**同一套规则的两次表述**——
/// 放在这里是为了让规则本身可测。
/// 改分发逻辑时两处要一起改。
fn parse_command(input: &str) -> (String, Option<String>) {
    let mut parts = input.split_whitespace();
    let command = parts.next().unwrap_or_default().to_owned();
    (command, parts.next().map(str::to_owned))
}

#[test]
fn a_bare_command_has_no_subcommand() {
    let (command, sub) = parse_command("/evolve");
    assert_eq!(command, "/evolve");
    assert_eq!(sub, None);
}

#[test]
fn a_command_with_a_subcommand_keeps_both_parts() {
    let (command, sub) = parse_command("/evolve run");
    assert_eq!(command, "/evolve");
    assert_eq!(sub.as_deref(), Some("run"));
}

#[test]
fn extra_arguments_are_ignored_by_the_parser() {
    // `/history 5` 的 `5` 由 `handle_command` 自己解析，
    // 分发层只关心第一个子命令。
    let (command, sub) = parse_command("/evolve run extra");
    assert_eq!(command, "/evolve");
    assert_eq!(sub.as_deref(), Some("run"));
}

#[test]
fn an_empty_input_yields_an_empty_command() {
    // 未知命令会走到 `unknown command:` 分支——空输入也一样。
    let (command, sub) = parse_command("");
    assert_eq!(command, "");
    assert_eq!(sub, None);
}

#[test]
fn leading_whitespace_is_tolerated() {
    let (command, sub) = parse_command("  /evolve-log 10");
    assert_eq!(command, "/evolve-log");
    assert_eq!(sub.as_deref(), Some("10"));
}
