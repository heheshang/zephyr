# 开发约定

> 完整编码规范（七大设计原则、整洁代码、注释、目录划分、数据库设计）见
> [`AGENTS.md`](../../AGENTS.md)。

- **配置集中**：模型名、端点、工具名一律放 `src/constant.rs`，业务代码不写魔法字符串
- **注释与文档**：中文注释 + 模块职责说明 + ASCII 流程图
- **注释类改动保持纯增量**：不改动既有代码逻辑
- **分层习惯**：共享内核（`src/conversation.rs` / `execution.rs` / `observation.rs` / `session/`）→ 能力层（`tool` / `llm` / `eval` / `knowledge` / `memory`）→ 编排层（`agent` / `evolution` / `a2a` / `multi_agent`）→ 应用层（`app`）。下层不得 `use` 上层；`tests/layer_boundaries.rs` 会在 CI 中检查
- **大文件拆子模块**：过大的单文件按概念拆成子目录（如 `src/a2a/card/`、`src/a2a/task_store/`、`src/app/`），import 集中在文件顶部
- **里程碑 tag**：本仓库的 `ep04`~`ep19`、`interactive-terminal`、`refactor-after-ep10` 等 tag **指向本项目自己的提交**，见[技术演进流程](evolution/README.md)的阶段总览表
- **安全边界**：文件路径必须过 `Workspace` 策略；外部工具输出必须包 `<tool_output>`；遥测内容导出前脱敏；新增危险工具必须覆写 `requires_confirmation()`
- **测试**：模块内 `#[cfg(test)]` 单元测试，内存库（`:memory:`）跑存储层测试，不依赖外部服务；分层边界与关键安全不变量有专门测试

### 常用命令

```bash
cargo build                        # 编译
cargo test                         # 单元测试
cargo test --all-targets -- --skip search::embedding --skip search::vector_search  # CI 同款（跳过网络用例）
cargo fmt                          # 格式化
cargo clippy --all-targets -- -D warnings  # lint（CI 门禁）
cargo run                          # 终端交互式 Agent（默认流式输出）
ZEPHYR_STREAMING=0 cargo run       # 关闭流式，使用完整 Markdown 渲染
cargo run -- 你的问题               # 单次问答
cargo run --example multi_agent -- parallel   # 多智能体演示
cargo run --example memory_demo                # 记忆闭环演示
cargo run --example knowledge_demo             # 文档知识库（RAG）演示
cargo run --example a2a_demo                   # A2A 协议端到端演示
cargo run --bin gaia               # GAIA 评测
```
