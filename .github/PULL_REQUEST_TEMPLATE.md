## 变更说明

<!-- 一两句话说明改了什么、为什么。 -->

## 变更类型

- [ ] Bug 修复
- [ ] 重构 / 文档 / 测试
- [ ] 新功能或设计变更

> 新功能或设计变更请先走 RFC：`docs/rfcs/NNNN-*.md`（见 [RFC 流程](../docs/rfcs/README.md)）。
> 实现完成后，把结论沉淀到 `docs/design/`；不要在 `docs/design/` 里放未实现的提案。

关联 RFC：<!-- docs/rfcs/NNNN-xxx.md，没有则填「无」 -->

## 验证

- [ ] `cargo fmt --check`
- [ ] `cargo clippy --all-targets -- -D warnings`
- [ ] `cargo test --all-targets -- --skip search::embedding --skip search::vector_search`
- [ ] 文档中的相对链接与锚点可解析
- [ ] 涉及外部行为时，已说明失败降级与安全边界

## 文档影响

- [ ] 已更新 `docs/design/`（仅已实现功能）
- [ ] 已更新 `docs/rfcs/` 状态与索引（如适用）
- [ ] 不需要更新文档
