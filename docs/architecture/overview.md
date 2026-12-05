# 架构总览

本文件汇总项目的图集、全景脑图与分层架构；逐模块说明见
[模块详解](modules.md) 与 [模块文档](../modules/)。
启动装配顺序、一次回合的模块协作与集成点清单见 [系统集成总览](integration.md)。

---

## 图解总览

全篇用 50+ 张图串起整个项目。建议按下表顺序阅读：

| #   | 图                            | 所在小节                                  | 类型            | 回答什么问题                        |
| --- | ----------------------------- | ----------------------------------------- | --------------- | ----------------------------------- |
| 1   | 演进主线时间线                | [技术演进流程](../guides/evolution/README.md)             | timeline        | 26 个阶段怎么走过来的？             |
| 2   | 项目全景脑图                  | [项目全景脑图](#项目全景脑图)             | mindmap         | 这个项目有哪些部分？                |
| 3   | 模块依赖关系图                | [分层架构图](#分层架构图)                 | flowchart       | 模块之间怎么依赖？                  |
| 4   | 层级职责速览                  | [分层架构图](#分层架构图)                 | flowchart       | 五层职责怎么划？                    |
| 5   | Agent 主流程（入口 + 主循环） | [Agent 运行主流程](runtime-flow.md)     | flowchart       | `run()` 前后做了什么？              |
| 6   | Agent 状态机                  | [Agent 运行主流程](runtime-flow.md)     | stateDiagram    | `run()` 可能返回哪些状态？          |
| 7   | 单步决策树                    | [Agent 运行主流程](runtime-flow.md)     | flowchart       | LLM 响应三种分支分别怎么走？        |
| 8   | 工具执行细节                  | [Agent 运行主流程](runtime-flow.md)     | flowchart       | `act.rs` 里发生了什么？             |
| 9   | 工具确认时序图                | [Agent 运行主流程](runtime-flow.md)     | sequenceDiagram | 人工审批如何跨两次 `run()`？        |
| 10  | 回调三个扩展点                | [回调机制](../modules/callback.md)             | flowchart       | 回调能改写什么？                    |
| 11  | 回调顺序对比                  | [回调机制](../modules/callback.md)             | flowchart       | 为什么记忆注入要在优化前？          |
| 12  | `Tool` trait 装配             | [工具系统](../modules/tools.md)                     | flowchart       | schema 怎么变成 LLM 的 tools？      |
| 13  | 工具来源分类                  | [工具系统](../modules/tools.md)                     | flowchart       | 内置/沙箱/MCP/Agent 工具怎么统一？  |
| 14  | `final_answer` 终局判定       | [工具系统](../modules/tools.md)                     | flowchart       | 什么时候算"答完了"？                |
| 15  | `build_toolbox()` 组装        | [工具系统](../modules/tools.md)                     | flowchart       | 工具从哪来？                        |
| 16  | MCP 动态工具时序              | [工具系统](../modules/tools.md)                     | sequenceDiagram | 子进程 MCP 怎么跑？                 |
| 17  | 记忆写入 / 读取流程           | [长期记忆系统](../modules/memory.md)             | flowchart       | 记忆怎么存、怎么查？                |
| 18  | 记忆闭环时序                  | [长期记忆系统](../modules/memory.md)             | sequenceDiagram | 写入→检索→注入完整链路？            |
| 19  | 上下文优化四种手段            | [上下文优化器](../modules/context-optimizer.md)             | flowchart       | token 超了怎么办？                  |
| 20  | 核心类型关系图                | [会话与事件模型](../modules/session.md)         | classDiagram    | 类型之间什么关系？                  |
| 21  | GAIA 评测流程                 | [GAIA 基准评测](../modules/gaia.md)           | flowchart       | 有/无工具如何对照？                 |
| 22  | RAG 检索管线                  | [模块详解](modules.md)                     | flowchart       | 切片→向量化→排序怎么做？            |
| 23  | 沙箱宿主桥接时序              | [模块详解](modules.md)                     | sequenceDiagram | 沙箱里的代码怎么回调宿主工具？      |
| 24  | 三种工作流上下文语义          | [模块详解](modules.md)                     | flowchart       | 串行/并行/循环怎么共享上下文？      |
| 25  | 终端组装顺序                  | [终端应用组装层](../modules/terminal-app.md)         | flowchart       | 为什么 peer 发现要早于 agent 构造？ |
| 26  | 一个回合的状态机              | [终端应用组装层](../modules/terminal-app.md)         | flowchart       | 审批挂起后怎么恢复？                |
| 27  | A2A 与终端应用的集成          | [A2A 协议](../modules/a2a.md)          | flowchart       | 两个方向怎么接进来的？              |
| 28  | 采集层双投影流向              | [评估与可观测性架构](../modules/evaluation.md) | flowchart       | 一份事实怎么变成两种投影？          |
| 29  | RSI 进化循环                  | [模块详解](modules.md)                    | flowchart       | 证据如何驱动基因组变更？            |
| 30  | 启动装配 / 回合协作时序       | [系统集成总览](integration.md)            | sequenceDiagram | 模块之间怎么接起来？                |

> **图例约定**：
> 🟦 蓝 = 入口/数据流　🟧 橙 = Agent 编排　🟪 紫 = 扩展点/回调　🟩 绿 = 能力模块　🟥 红 = 错误/失败路径


---

## 项目全景脑图

```mermaid
mindmap
  root((Zephyr<br/>Rust AI Agent))
    入口层
      main.rs
        终端交互式 Agent
        行式 REPL
        只管进程生命周期
      app/
        builder 依赖装配
        a2a 服务端 + peer 发现
        turn 回合执行
        commands 斜杠命令
        render 终端渲染
      bin/gaia.rs
        GAIA 基准评测
        有工具 vs 无工具
      bin/wikipedia_mcp_server.rs
        本地 MCP Server
      examples/web_rag.rs
        端到端 RAG
      examples/planning.rs
        规划式研究助手
      examples/multi_agent.rs
        transfer / sequential
        parallel / loop
        agent-tool
      examples/memory_demo.rs
        记忆闭环
      examples/sandbox.rs
        沙箱代码执行
      examples/a2a_demo.rs
        A2A 协议端到端
      examples/a2a_serve.rs
        A2A 服务端
      examples/a2a_client.rs
        A2A 外部客户端
      examples/a2a_auth.rs
        A2A 鉴权测试
    Agent 编排层
      model.rs
        Agent 结构体
        builder 式回调注册
        prepare_llm_request
        process_confirmations
        Agent 树 set_sub_agents
      runtime.rs
        主循环
        max_steps 保护
        转移交接
      runtime/step.rs
        单步编排
        终局判定
      runtime/think.rs
        LLM 请求组装
        tools / tool_choice
        超时 / 重试
        SSE 流式聚合
      runtime/act.rs
        工具执行
        确认挂起
        转移拦截
        取消检查
        前后置回调
      tree.rs
        set_sub_agents 组树校验
        转移目标 = 子 + 父 + 兄弟
    共享内核
      conversation.rs
        AgentEvent
        ContentItem
          Message
          ToolCall
          ToolResult
      execution.rs
        ExecutionContext
        Cancellation
        ObserverContext
        token / step / transfer 状态
      observation.rs
        AgentObserver 契约
        AgentScope / ChatScope / ToolScope
      session/tool_confirmation.rs
        PendingToolCall
        ToolConfirmation
    回调层
      before_llm
        StrategyInjectionCallback
          策略规则注入 instructions
          按 agent 分桶 + 60s 缓存
        MemoryInjectionCallback
          历史经验自动注入
          查询词缓存
        ContextOptimizer
          token 计数
          compaction 压缩
          summarization 摘要
      after_tool
        SearchCompressor
          web_search 结果压缩
    工具层
      Tool trait
        name / description
        parameters schemars
        execute
        requires_confirmation
      build_toolbox
        build_basic_toolbox
      内置工具
        calculator
        web_search Tavily
        read_file
        list_files
        delete_file
        unzip_file
        read_media
        create_tasks
        reflection
        final_answer 需显式插入
        recall_memory
        github_stars
      沙箱工具
        execute_python
        bash_tool
        upload_file
      Agent 化工具
        transfer_to_agent
        AgentTool 包装器
      MCP 动态工具
        McpClient 子进程
        McpTool 适配
    多智能体层
      AgentNode trait
      workflow
        sequential
        parallel
        loop
    A2A 协议层
      Agent Card
        skills 自描述能力
        securitySchemes
      jsonrpc
        PascalCase 方法名
        HTTP 头服务参数
      error
        A2A 错误 → JSON-RPC 码
      server
        /.well-known/agent-card.json
        POST /rpc
        SSE 流式
      client
        discover / send_text
        多轮自动续用 contextId
      client_tool
        A2ATool 跨进程委派
      task_store
        SQLite / InMemory / Session 桥接
        任务状态机 + 后台执行/取消
      auth
        Bearer Token
        常量时间比较
    沙箱层
      config 环境变量开关
      podman 容器执行器
        网络默认关闭
        根文件系统只读
      runner.py stdio 协议
      bridge 宿主工具回调
    记忆层
      TaskMemoryManager
        save 写入
        search 检索
        LLM 查重
      TaskMemoryStore
        SQLite
        全表余弦排序
      prompt.rs
        抽取提示词
        查重提示词
      StrategyRuleManager
        distill 提取规则
        Add / Skip / Update / Delete
        TTL 90 天 + 上限 50 条
      StrategyRuleStore
        SQLite（.zephyr/strategy.db）
        毫秒时间戳淘汰最旧
    LLM 接入层
      ask::&lt;T&gt;
        JSON Schema 严格模式
        指数退避重试
      LlmRequest
        build_message
      TextAnswer
      semaphore
        并发上限 3
    检索层
      embedding
      chunking
        固定长度 + 重叠
      similarity
        余弦相似度
      vector_search
    会话层
      Session
        events
        state
        pending_tool_calls
      SessionManager
        SQLite 默认 / InMemory 回退
    规划层
      Task
      TaskStatus
        Pending
        InProgress
        Completed
      技能层
      skill.rs
        SKILL.md frontmatter 解析
        只注入 name / description
    评估采集层
      genai.rs
        GenAI 语义约定属性
        span 树构造
      transcript.rs
        完整轨迹
      outcome.rs
        环境终态快照
      jsonl.rs
        JSONL 轨迹落盘
        token / steps / transfer_history
      cost.rs
        token → 成本估算
      redact.rs
        遥测内容脱敏
      telemetry.rs
        OTLP HTTP 导出
        幂等关闭
      app/evaluation.rs
        /eval 状态命令
    自我进化层
      src/evolution/
        genome 基因组捕获 / 整树派生
        metrics 工具 / 链路 / 延迟 / token
        candidate 7 类候选 + 工具归属
        experiment 回放 + 固定温度
        gate 目标守卫 + 多目标门槛 + holdout
        isolation 评估期工具白名单
        curriculum 课程排序
        budget 单轮 token 上限
        pricing 内置可核实单价
        forgetting 淘汰已证伪规则
        proposal / meta LLM 提案与元改进
        live 热替换 / 回滚
        store evolution.db + 诊断
      /evolve
        status / run / rollback / log
    基础设施
      constant.rs
        模型名 / 工具名
        SYSTEM_INSTRUCTION（仅示例用）
      LLM 网关
        DashScope 兼容模式
      SQLite 文件
      MCP stdio
      Podman / Docker 容器
      Tavily / HF / GitHub
```


---

## 分层架构图

### 模块依赖关系

```mermaid
flowchart TB
    subgraph ENTRY["入口层 src/ · src/bin/ · examples/"]
        MAIN["main.rs<br/>终端交互式 Agent"]
        APP["app/<br/>builder / turn / commands / render"]
        GAIA["bin/gaia.rs<br/>GAIA 评测"]
        MCPBIN["bin/wikipedia_mcp_server.rs"]
        EX1["examples/web_rag.rs"]
        EX2["examples/planning.rs"]
        EX3["examples/multi_agent.rs"]
        EX4["examples/memory_demo.rs"]
        EX5["examples/sandbox.rs"]
        EX6["examples/knowledge_demo.rs<br/>examples/hybrid_search_demo.rs"]
        EX7["examples/a2a_demo.rs<br/>a2a_serve / a2a_client / a2a_auth"]
    end

    subgraph AGENT["Agent 编排层 src/agent/"]
        MODEL["model.rs<br/>Agent / 回调注册"]
        TREE["tree.rs<br/>Agent 树 / 转移目标"]
        RUNTIME["runtime.rs<br/>主循环 + 转移交接"]
        STEP["runtime/step.rs<br/>单步编排"]
        THINK["runtime/think.rs"]
        ACT["runtime/act.rs"]
    end

    subgraph KERNEL["共享内核 src/conversation.rs · execution.rs · observation.rs · session/"]
        CTX["execution.rs<br/>ExecutionContext / Cancellation"]
        EVENT["conversation.rs<br/>AgentEvent / ContentItem"]
        OBS["observation.rs<br/>AgentObserver / scope"]
        CONF["session/tool_confirmation.rs<br/>PendingToolCall"]
    end

    subgraph MULTI["多智能体层 src/multi_agent/"]
        MA["node.rs<br/>AgentNode trait"]
        MWF["workflow/<br/>sequential / parallel / loop"]
    end

    subgraph A2A["A2A 协议层 src/a2a/"]
        ATYPES["types/<br/>Task / Message / Part"]
        ACARD["card/<br/>Agent Card / Skill"]
        ARPC["jsonrpc.rs + error.rs"]
        ASRV["server/<br/>handlers / dispatch / task<br/>executor / streaming"]
        ACLI["client/<br/>discovery / messaging / tasks"]
        ASTORE["task_store/<br/>存储 + 状态机"]
        AAUTH["auth.rs<br/>Bearer Token"]
    end

    subgraph CALLBACK["回调层 src/agent/callback/"]
        MEM["before_llm<br/>MemoryInjectionCallback"]
        STR["before_llm<br/>StrategyInjectionCallback"]
        OPT["before_llm<br/>ContextOptimizer"]
        COMP["after_tool<br/>SearchCompressor"]
    end

    subgraph TOOLS["工具层 src/tool/"]
        TOOL["tool.rs<br/>Tool trait + build_toolbox"]
        BUILTIN["calculator / web_search<br/>file/* / recall_memory / planning<br/>reflection / github_stars"]
        KTOOL["knowledge_tool.rs<br/>search_knowledge / add_knowledge"]
        CODET["code/<br/>execute_python / bash / upload"]
        AGTT["agent_tool.rs<br/>Agent-as-Tool"]
        A2ATOOL["a2a/client_tool.rs<br/>A2A 远端 Agent 工具"]
        TRF["transfer.rs<br/>transfer_to_agent"]
        MCPC["mcp/client.rs<br/>mcp/mcp_tool.rs"]
    end

    subgraph SANDBOX["沙箱层 src/sandbox/"]
        SBOX["podman.rs<br/>容器执行器"]
        SBRIDGE["bridge.rs<br/>宿主工具回调"]
        SCFG["config.rs<br/>环境变量开关"]
    end

    subgraph MEMORY["记忆层 src/memory/"]
        MGR["memory_manager.rs<br/>TaskMemoryManager"]
        STORE["store.rs<br/>TaskMemoryStore (SQLite)"]
        SREG["strategy_manager.rs<br/>StrategyRuleManager"]
        SRSTORE["strategy_store.rs<br/>StrategyRuleStore (SQLite)"]
        MEMPROMPT["prompt.rs"]
    end

    subgraph LLM["LLM 接入层 src/llm/"]
        ASK["ask.rs<br/>ask::&lt;T&gt;"]
        REQ["llm_request.rs<br/>LlmRequest"]
        ANS["llm_answer.rs<br/>TextAnswer"]
        SEM["semaphore.rs"]
    end

    subgraph SEARCH["检索层 src/search/"]
        EMB["embedding.rs"]
        CHUNK["chunking.rs"]
        SIM["similarity.rs"]
        VEC["vector_search.rs"]
    end

    subgraph KNOW["知识库层 src/knowledge/"]
        KBMGR["knowledge_base.rs<br/>KnowledgeBaseManager"]
        KBSTORE["store.rs<br/>KnowledgeStore (SQLite)"]
        KBIDX["index.rs<br/>vec0 + FTS5 索引"]
        KBTOK["tokenizer.rs<br/>中英混合分词"]
        KBHYB["hybrid.rs<br/>RRF 融合"]
        KBMODEL["model.rs<br/>Document / Chunk"]
        KBEMB["embedder.rs<br/>Embedder trait"]
    end

    subgraph SESSION["会话层 src/session/"]
        SM["session_manager.rs<br/>SessionManager"]
        SMODEL["model.rs<br/>Session"]
    end

    subgraph PLAN["规划层 src/planning/"]
        TASK["task.rs<br/>Task / TaskStatus"]
    end

    subgraph CONST["基础设施"]
        CONSTANT["constant.rs<br/>模型名 / 工具名 / 提示词"]
    end

    subgraph EVAL["评估采集层 src/eval/"]
        EGENAI["genai.rs<br/>GenAI 属性构造"]
        ETRANS["transcript.rs<br/>完整轨迹"]
        EOUT["outcome.rs<br/>环境终态"]
        EJSONL["jsonl.rs<br/>JSONL 落盘"]
        ETELE["telemetry.rs<br/>OTLP HTTP 导出"]
    end

    subgraph EVOLUTION["自我进化层 src/evolution/"]
        EVO["genome / metrics / candidate<br/>experiment / gate / live / store<br/>holdout / isolation / budget / pricing"]
    end

    subgraph EXT["外部服务"]
        GATEWAY["DashScope<br/>OpenAI 兼容网关"]
        MCPSRV["MCP Server<br/>(子进程 stdio)"]
        TAVILY["Tavily Search"]
        HF["HuggingFace Dataset"]
        DB[("SQLite 文件")]
        PODMAN["Podman / Docker 容器"]
        GH["GitHub API"]
        LANGFUSE["Langfuse<br/>Judge / 观测"]
    end

    MAIN --> APP
    APP --> AGENT
    APP --> MEMORY
    APP --> TOOLS
    APP --> SANDBOX
    APP --> MULTI
    APP --> A2A
    MAIN --> AGENT
    MAIN --> MEMORY
    MAIN --> TOOLS
    MAIN --> SANDBOX
    MAIN --> MULTI
    GAIA --> AGENT
    GAIA --> TOOLS
    GAIA --> HF
    EX1 --> SEARCH
    EX1 --> TOOLS
    EX2 --> AGENT
    EX2 --> TOOLS
    EX3 --> MULTI
    EX4 --> MEMORY
    EX5 --> SANDBOX
    EX6 --> KNOW
    EX7 --> A2A
    EX7 --> AGENT
    MCPBIN -.stdio.-> MCPC

    AGENT --> CALLBACK
    AGENT --> TOOLS
    AGENT --> LLM
    AGENT --> SESSION
    AGENT --> MULTI
    MODEL --> TREE

    MODEL --> TOOL
    RUNTIME --> STEP
    STEP --> THINK
    STEP --> ACT
    ACT --> TOOL
    THINK --> REQ
    THINK --> TOOL

    MEM --> MGR
    OPT --> REQ
    COMP -.-> ACT

    TOOL --> BUILTIN
    TOOL --> MCPC
    TOOL --> CODET
    TOOL --> AGTT
    TOOL --> KTOOL
    TOOL --> A2ATOOL
    MODEL --> TRF
    BUILTIN --> TAVILY
    BUILTIN --> GH
    MCPC --> MCPSRV
    AGTT --> AGENT
    KTOOL --> KBMGR

    A2A --> AGENT
    A2A --> SESSION
    ACARD --> ATYPES
    ARPC --> ATYPES
    ASRV --> ARPC
    ASRV --> ACARD
    ASRV --> ASTORE
    ASRV --> AGENT
    ASRV --> AAUTH
    ACLI --> ARPC
    ACLI --> ACARD
    ASTORE --> ATYPES
    ACLI -.-> A2ATOOL
    A2ATOOL -.-> ASRV

    CODET --> SANDBOX
    SANDBOX --> PODMAN
    SBRIDGE -.-> BUILTIN
    SCFG -.-> SANDBOX

    MULTI --> AGENT

    MGR --> STORE
    MGR --> MEMPROMPT
    MGR --> EMB
    MGR --> ASK
    STORE --> DB

    EMB --> GATEWAY
    ASK --> GATEWAY
    THINK --> GATEWAY
    VEC --> EMB
    VEC --> SIM
    VEC --> CHUNK

    KBMGR --> KBSTORE
    KBMGR --> KBMODEL
    KBMGR --> KBEMB
    KBMGR --> CHUNK
    KBEMB --> EMB
    KBSTORE --> DB
    KBSTORE --> KBIDX
    KBIDX --> KBTOK
    KBSTORE --> KBHYB
    KBHYB --> KBIDX

    SM --> SMODEL
    TOOL --> PLAN
    AGENT -.-> CONST
    SEM -.-> GAIA

    AGENT --> EVAL
    EVAL --> ETRANS
    EVAL --> EOUT
    EJSONL --> ETRANS
    ETELE --> EGENAI
    ETELE --> LANGFUSE

    APP --> EVOLUTION
    EVOLUTION --> EVAL
    EVOLUTION --> AGENT
    EVOLUTION --> DB
    STR --> SRSTORE
    SREG --> SRSTORE

    classDef entry fill:#e8f4ff,stroke:#4a90d9
    classDef agent fill:#fff4e6,stroke:#e8912d
    classDef cb fill:#f0e8ff,stroke:#8b5cf6
    classDef tool fill:#e8f8f0,stroke:#22a06b
    classDef mem fill:#ffe8ec,stroke:#d6405f
    classDef llm fill:#e6f7f7,stroke:#17a2b8
    classDef ext fill:#f5f5f5,stroke:#888
    classDef a2a fill:#e8f4ff,stroke:#4a90d9,stroke-width:2px
    classDef eval fill:#eef7ee,stroke:#5a9e5a
    classDef evolution fill:#fdf0e6,stroke:#d97706
    classDef kernel fill:#eef2ff,stroke:#4f46e5

    class MAIN,APP,GAIA,MCPBIN,EX1,EX2,EX3,EX4,EX5,EX6,EX7 entry
    class MODEL,TREE,RUNTIME,STEP,THINK,ACT,MA,MWF agent
    class CTX,EVENT,OBS,CONF kernel
    class MEM,STR,OPT,COMP cb
    class TOOL,BUILTIN,MCPC,CODET,AGTT,A2ATOOL,TRF,SBOX,SBRIDGE,SCFG,KTOOL tool
    class MGR,STORE,SREG,SRSTORE,MEMPROMPT mem
    class KBMGR,KBSTORE,KBMODEL,KBEMB,KBIDX,KBTOK,KBHYB tool
    class ASK,REQ,ANS,SEM llm
    class ATYPES,ACARD,ARPC,ASRV,ACLI,ASTORE,AAUTH a2a
    class EGENAI,ETRANS,EOUT,EJSONL,ETELE eval
    class EVO evolution
    class GATEWAY,MCPSRV,TAVILY,HF,DB,PODMAN,GH,LANGFUSE ext
```

### 层级职责速览

```mermaid
flowchart LR
    L1["入口层<br/>main / app / gaia / examples"]
    L2["编排层<br/>agent / evolution / a2a / multi_agent"]
    L3["能力层<br/>tool / memory / llm / knowledge / eval / search"]
    L4["共享内核<br/>conversation / execution / observation / session"]
    L5["基础设施<br/>constant / SQLite / 外部服务"]

    L1 --> L2 --> L3 --> L4 --> L5

    style L1 fill:#e8f4ff
    style L2 fill:#fff4e6
    style L3 fill:#e8f8f0
    style L4 fill:#eef2ff
    style L5 fill:#f5f5f5
```

| 层       | 位置                                                                                                                                  | 职责                           | 关键规则                                       |
| -------- | ------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------ | ---------------------------------------------- |
| 入口层   | `src/main.rs`、`src/app/`、`src/bin/`、`examples/`                                                                                    | 装配依赖、驱动场景             | 不写业务逻辑，只做装配                         |
| 编排层   | `src/agent/`、`src/evolution/`、`src/a2a/`、`src/multi_agent/`、`src/gaia/`                                                           | 控制循环、跨进程/多 agent      | 只依赖能力层与共享内核                         |
| 能力层   | `src/tool/`、`src/memory/`、`src/llm/`、`src/knowledge/`、`src/search/`、`src/eval/`、`src/sandbox/`、`src/planning/`、`src/skill.rs` | 提供具体能力                   | 相互之间尽量不横向依赖                         |
| 共享内核 | `src/conversation.rs`、`src/execution.rs`、`src/observation.rs`、`src/session/`                                                       | 共享模型、执行上下文、观测契约 | 不得依赖上层；`tests/layer_boundaries.rs` 守护 |
| 基础设施 | `src/constant.rs`、`src/env.rs`、SQLite、外部服务                                                                                     | 配置与 IO                      | 配置不硬编码在业务代码                         |

