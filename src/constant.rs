//! 易漂移配置常量：模型名、端点、工具名、路径、环境变量名。
//!
//! # 为什么要集中
//!
//! 这些字符串有三个共同特征：
//!
//! 1. **易漂移**——环境变量名、端口、路径会随部署环境变化；
//! 2. **必须一致**——同一个工具名散落在「工具自己的 `name()`」、
//!    「Agent 装配」、「控制流判断」三处，改名时漏改就会静默失效；
//! 3. **不在业务代码里硬编码**——业务代码只引用常量名。
//!
//! # 子模块
//!
//! ```text
//!   constant.rs        ── 模块门面：文档 + 全量 re-export
//!   constant/
//!   ├── llm.rs         ── 模型名、端点、LLM / 成本相关的环境变量
//!   ├── tools.rs       ── 内置工具名与控制流工具名
//!   ├── a2a.rs         ── A2A 协议配置（端口、peer、发现路径）
//!   ├── otel.rs        ── OTel GenAI 语义约定与 Langfuse 契约
//!   ├── storage.rs     ── 本地状态目录与各类数据库 / 轨迹路径
//!   ├── evolution.rs   ── RSI 进化层的开关与用例文件
//!   └── prompts.rs     ── 内置系统提示词（示例用）
//! ```
//!
//! 门面做**全量 `pub use` re-export**，所以 `constant::CALCULATOR_TOOL_NAME`
//! 这类调用点**零改动**——搬文件不影响引用。

pub mod a2a;
pub mod evolution;
pub mod llm;
pub mod otel;
pub mod prompts;
pub mod storage;
pub mod tools;

pub use a2a::*;
pub use evolution::*;
pub use llm::*;
pub use otel::*;
pub use prompts::*;
pub use storage::*;
pub use tools::*;
