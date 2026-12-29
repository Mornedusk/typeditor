# 07　AI 助手的协议与适配器

**设计状态**　面向未来的 `crates/ai`。当前只做离线演示，使用合成事件，既不启动后端，也不连接模型。交互见 [06 · AI 助手产品规格](06-ai-harness-product-spec.md)，编辑与预览版本规则沿用 [05 · 3,000 页架构](05-industrial-3000p-architecture.md)。下文的接口、限额、时限与性能数字均为设计约定或验收目标。

> 选中公式，去 AI 输入框键入“这个系数对吗？”并发送。用户在已发送消息中能看到实际附带的选区。后端只拿到本轮获准发送的内容，返回解释或候选改动。只有用户在编辑器里接受，文稿才会变化。

## 1　边界与证据

Typeditor 负责组织用户选定的上下文、转换协议、展示结果和审阅修改。外部 harness 自行处理模型与会话。编辑器不建代理循环、长期记忆、工具注册表或调度器，不替后端执行工具，也不把工具结果拼回下一轮。

| 层 | 允许持有 | 不得持有 |
| --- | --- | --- |
| `crates/app` 与 `crates/editor` | GPUI 焦点、选区、附件草稿、Rope、撤销栈、编辑事务 | 协议解析、等待子进程的前台任务 |
| 未来 `crates/ai` 的 `ai-core` 逻辑层 | 下述值类型、能力协商、事件归一、只读校验、假后端 | GPUI 依赖、可写 VFS、保存或执行工具的回调 |
| 同一 crate 的 transport 与 providers | 受限进程、管道、限额、版本化编解码器、短期关联表 | 项目目录句柄、编辑器实体、模型生成的可执行指令 |

证据分五类。**实测**仅表示这台 Windows 机器的命令解析、版本、帮助与目录查询结果。**文档**指所链官方规范或维护者源码，可能领先于已装版本。**拟议**是 Typeditor 的策略。**不支持**指本设计拒绝使用或缺乏相应版本的契约。**降级**要向用户说明损失，重新确认后才改用别的通道。任何一类发现都不能替代实际握手、权限验证和版本回归。

### 1.1　本机只读盘点 · 2026-12-29

用 PowerShell `Get-Command` 定位，PATH 无结果时核对桌面应用随附的 CLI。表中环境变量仅缩写本机路径。逐个运行 `--version`、`--help` 及表内子命令帮助，未执行推理、登录、读取密钥、导出配置或生成协议文件。

| 程序与版本 | 本机解析到的入口 | 额外核对与实测范围 |
| --- | --- | --- |
| Codex `0.180.0` | `%APPDATA%\npm\codex.ps1`，同目录另有 `codex.cmd` | `codex app-server --help` 标为 experimental，默认 `stdio://`，支持 `--stdio`。`codex exec --help` 列出 `--json`、`--ephemeral`、`--sandbox read-only`、`--output-schema` 和 stdin `-`。 |
| AGY `1.6.5` | `%USERPROFILE%\.local\bin\agy.exe` | `agy help acp` 明示 stdio JSON-RPC。顶层有 `--input-format stream-json`、`--output-format stream-json`。未解析到独立 `antigravity` 命令。 |
| DSH `0.4.0-rc.1` | `%LOCALAPPDATA%\Programs\DeepSeek Harness\resources\runtime\cli\bin\dsh.cmd` | PATH 未命中。`dsh --profile acp --help` 明示 ACP stdio，`dsh headless --help` 列出 `--json`、`-`、`--session-id` 与配置预设 `--permission-mode`。 |
| OpenCode `v2.6.7` | `%LOCALAPPDATA%\Programs\ai.opencode.desktop\opencode-cli.exe` | PATH 未命中。`opencode acp --help` 和 `opencode run --help` 分别确认 ACP 与 `--format json`，此处 `opencode` 为帮助中的命令名。 |
| Claude Code `2.1.358` | `%USERPROFILE%\.local\bin\claude.exe` | 顶层有 `-p`、`--verbose`、`--include-partial-messages`、`--input-format`、`--output-format`、`--tools`、`--strict-mcp-config`、`--no-session-persistence`。 |
| Orca `1.4.326` | `%LOCALAPPDATA%\Programs\orca\resources\bin\orca.exe` | 核对 `agent installed --help`、`agent models --help` 和下列两个只读列表。Orca 只用于盘点，产品无需依赖它。 |

`orca agent installed --json` 列出 `claude`、`codex`（默认）、`antigravity`、`dsh`。`orca agent models --environment local --json` 相应返回 7、9、8、4 项，含 `gpt-6.3-astra`。帮助提示首次列举可能开启临时发现会话。OpenCode 随桌面端存在，但不在该列表。**路径存在、Orca 检出、模型目录列出、能在隔离环境使用是四件事。** 不据此推断账户、配额、模型权限或当前运行状态，不自动探测用户目录或后台刷新模型。

### 1.2　拟议接入顺序

显示名仅供样稿。模型 ID 取用户选择与后端实时目录的交集，作为不透明值传递，缺失时提示选择，绝不按展示字符串拼接。首次启用展示程序真实路径、版本、目标后端、会话留存与发送范围。以下所有在线通道都要先通过第 2 节准入。

| 显示示例 | 首选通道 | 降级候选与不支持项 |
| --- | --- | --- |
| Codex · GPT-6.3-Astra | [Codex App-Server](https://developers.openai.com/codex/app-server/) v2，支持线程、增量、公开摘要与中断 | [exec JSONL](https://developers.openai.com/codex/noninteractive/) 单轮，按事件出字，不承诺逐 token。 |
| AGY · Gemini | [`agy acp`](https://antigravity.google/docs/ide/extensions/acp/) | [headless 流](https://antigravity.google/docs/cli/headless/)，专用解析器。`--sandbox` 的终端限制不能证明整个进程只读。 |
| DSH · DeepSeek | [`dsh --profile acp`](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/acp/acp/README.md) | [headless JSON 行](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/bundle/headless/README.md)。ACP 会持久化，文档列出 `session/resume`，不支持 `session/load`，默认不开恢复。 |
| OpenCode | [`opencode acp`](https://opencode.ai/docs/cli/acp/) | [`opencode run --format json`](https://opencode.ai/docs/cli/commands/) 有 NDJSON 输出。输入、终态与权限策略未在本机联调，暂不启用此降级。 |
| Claude Code | [`claude -p` 流](https://code.claude.com/docs/en/headless) | 仅完整结果时可在确认后用 `--output-format json`，不伪造流式、会话或取消 RPC。 |
| 自定义 ACP | 第 7 节清单绑定已信任的 ACP v1 程序 | 握手失败则禁用。不给任意 TUI 套 PTY、解析 ANSI 或猜测 `--json`。 |

本机 Codex 和 Claude 顶层帮助未列出原生 `acp` 子命令。[Codex ACP 桥](https://github.com/zed-industries/codex-acp)与 [Claude Agent ACP 桥](https://github.com/agentclientprotocol/claude-agent-acp)是独立程序，须另行审查并按自定义 ACP 注册，不隐式安装。

## 2　先限定数据和权限

### 2.1　选区从本地草稿到本轮快照

1. **零额外操作。** 编辑器产生非空选区就更新输入框上方的低强调引用标签 **自动附带当前选区 · 06-gauss.typ:L24-28**。选任意几个字或公式即可去输入框提问并发送。切焦点、输入问题、改变输入框选区、切换面板都保留源码选区。仅编辑器真实折叠选区时清除自动项。点 × 仅忽略本次选区代次，实际重选才重新出现。
2. **多处引用。** `Ctrl+L` 或「引用到 AI」用来跨位置、跨文件固定多项。按 `(project_epoch, FileId, FileRev, start, end)` 和精确原文去重，部分重叠分别计数。相同自动项与固定项合并发送一次。清空自动项不删除固定项。切换源文件时取新文件的真实选区，非连续选区逐项计算。「问 AI 修复」「润色此段」「解释此段」走同一入口，诊断只带用户可见且同版的相关内容。
3. **发送前全部留在本地。** 拖选只更新范围、行号和字节数，不把全文转成字符串。提交瞬间在编辑器的一致性快照上冻结问题、有效自动项、固定项与目的地，按去重后的集合核算。展示例 `06-gauss.typ : L24-28` 采用从 1 开始的行号，协议定位只用 UTF-8 字节。过期、越限或目标变化时保留草稿，要求重选、缩小或移除，不悄悄省略后发送。已发送气泡列出实际送出的引用和字节数，后续选区变化不会改写历史。
4. **同一份限额。** 默认每轮片段和文件引用合计最多 **8 项**，包含自动项。内联摘录每项最多 **4 KiB**，每轮总量硬上限 **16 KiB**（16,384 个 UTF-8 字节）。按原文算，换行照计，先检查再序列化，不截断、不自动分轮。文件引用仅带已展示的标签与本轮匿名 ID，计一项、正文零字节，不授权读文件。需要正文时由用户选取片段，重新计入预算。诊断卡的正文、提示和对应源码合计为一项。章节、书目和图片默认仅引用，当前契约不传图片二进制。未核实独立格式、上限与同意前禁用图片内容。3,000 页工程、依赖、预览、相邻行、未选诊断和历史记录都不自动内联。

问题、引用的身份字段和协议开销另计。所有限制取本地与后端已核实上限的较小值，包含整包编码后的帧长和模型输入限制。不得把超限摘录挪入标题、问题或历史。展示的字节数、授权清单与交给传输层的内容来自同一份快照，传输前再核对授权和目标。

### 2.2　只读提案模式的准入条件

- **同意范围。** 事先按后端和目标授权。常规发送即确认当前可见的附件，无第二次选区操作。首次外发、变更程序或目标、改走留存不同的通道须说明差异并重新获得同意。会话内外部后端可能保留此前已发送的内容，提供新会话与关闭入口，不承诺能撤回。未同意时仅本地演示或由用户主动复制已预览的文本。
- **隔离。** 在传入任何正文前，以受限身份启动独占进程树，`cwd` 为独立空目录。拒绝访问真实项目、用户文档、宿主配置及其符号链接、联接点和别名。只开放核准的运行时、后端自身所需认证通道与模型服务目的地。隔离可写的运行时状态，禁用项目指令、全局钩子、插件、MCP、共享守护进程和任意子命令。无项目句柄继承。Windows Job Object 用于回收，文件和网络权限须另由操作系统或受控宿主强制执行。
- **默认拒绝。** 不声明客户端文件、终端或工具执行能力。拒绝命令、写入、额外权限、读取真实路径及外部工具请求。当前适配器无受控读取回调，需补充材料时由作者选定并在新一轮发送。出现非预期副作用立即中断、隔离会话，废弃提案。只读参数、计划模式、空目录与提示词单独使用均无法保证隔离。无法验证隔离、留存策略或身份时禁止发送正文，不能借“仅聊天”绕过。
- **分离信任。** 后端输出为不可信数据，按纯文本或受限 Markdown 展示。禁脚本、远程图片、自动打开链接、命令、路径跳转和补丁执行。凭据由后端自身管理，遇到认证要求回到设置提示用户在外部完成，不接收密钥，不自动登录。

## 3　`crates/ai` 的 Rust 契约（拟议）

`ai-core` 只要求标准库和 `futures_core::Stream`。以下为同一模块中的公开类型草案。`SessionId` 与 `TurnId` 由宿主分配且在进程生命周期内不复用，`backend` 仅引用已审核的注册项。传输层收不到编辑器路径、完整 Rope 或写入函数。

```rust
use futures_core::Stream;
use std::{future::Future, ops::Range, pin::Pin, sync::Arc};

pub type SessionId = u64;
pub type TurnId = u64;
pub type Key = u32;
pub type Call<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, HarnessError>> + Send + 'a>>;
pub type Events = Pin<Box<dyn Stream<Item = Event> + Send + 'static>>;

pub enum Output { Final, CommittedSteps, Deltas }
pub enum Cancel { Protocol, ProcessTree }
pub enum Retention { Ephemeral, Persisted, Unknown }
pub struct Capabilities {
    pub output: Output, pub cancel: Cancel, pub retention: Retention,
    pub multi_turn: bool, pub model_select: bool, pub public_summary: bool,
    pub tool_status: bool, pub proposals: bool, pub isolated: bool,
}
pub struct SessionSpec {
    pub backend: String, pub model: Option<String>, pub consent_id: u64,
}
pub struct Session { pub id: SessionId, pub effective: Capabilities }
pub enum Attachment {
    Excerpt { key: Key, label: String, text: Arc<str> },
    Diagnostic { key: Key, label: String, message: String, excerpt: Arc<str> },
    Reference { key: Key, label: String },
}
pub enum Intent { Ask, Explain, Polish, Fix }
pub struct Turn {
    pub id: TurnId, pub intent: Intent, pub question: String,
    pub attachments: Vec<Attachment>, pub edit_target: Option<Key>,
}
pub struct Replacement {
    pub key: Key, pub bytes: Range<usize>, pub old: String, pub new: String,
}
pub struct Proposal { pub edits: Vec<Replacement> }

pub enum ToolState { Pending, Running, Succeeded, Failed, Denied, Cancelled }
pub enum Finish { Complete, Limit, Refused, Cancelled { confirmed: bool }, Failed(HarnessError) }
pub enum Body {
    Started,
    Submitted,
    TextDelta(String),
    PublicSummaryDelta(String),
    Tool { id: String, kind: String, state: ToolState },
    FinalText(String),
    Proposed(Proposal),
    Finished(Finish),
}
pub struct Event {
    pub session: SessionId, pub turn: TurnId, pub seq: u64, pub body: Body,
}
pub enum Code {
    Missing, Version, Unauthenticated, Unsupported, Consent, Isolation,
    InvalidInput, TooLarge, Busy, Closed, Timeout, RateLimited, Transport,
    Protocol, Overflow, Provider, InvalidProposal, StaleSnapshot,
}
pub enum Phase { Discover, Start, Submit, Receive, Cancel, Close, Review }
pub struct HarnessError {
    pub code: Code, pub phase: Phase, pub retryable: bool,
    pub safe_message: String, pub retry_after_ms: Option<u64>,
}

pub trait HarnessAdapter: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    fn start_session(&self, spec: SessionSpec) -> Call<'_, Session>;
    fn stream_events(&self, session: SessionId) -> Result<Events, HarnessError>;
    fn send_turn(&self, session: SessionId, turn: Turn) -> Call<'_, ()>;
    fn cancel(&self, session: SessionId, turn: TurnId) -> Call<'_, ()>;
    fn shutdown(&self, session: SessionId) -> Call<'_, ()>;
}

const _: fn(Arc<dyn HarnessAdapter>) = |_| {};
```

- 方法没有类型参数或返回 `Self`。装箱 future 可借用 `&self`，流拥有接收端，后台可用 `Arc<dyn HarnessAdapter>` 独立处理取消。`capabilities()` 是探测前的上限，`isolated` 初值为假。`start_session` 用注册项核对授权，返回握手能力、已验证的版本能力与本地策略的交集。隔离须有宿主证明，清单不能自证。未知能力按关闭处理，不能满足指定模型时不擅自改用默认模型。
- 每会话只取一次 `stream_events`，必须先订阅再提交。每会话单飞，同时提交返回 `Busy`。`send_turn` 成功表示已在本地受理，随后必有且仅有一条 `Started` 和一条 `Finished`，即使写管道失败也要收尾。受理前报错直接由方法返回，不生成伪事件。`seq` 在本地归一后按轮从 1 递增，合并展示仍保序。丢弃订阅触发取消和回收。
- 完整写入并刷新请求后发一次 `Submitted`，让已发送气泡显示实际附件。这只确认交给本地通道。部分写入后失败须标为“可能已发送”。`edit_target` 只允许指向一个明确授权的片段或诊断所附源码。同轮的其他引用只供参考，`None` 代表只读问答，后端不能扩大范围。
- `TextDelta` 追加，`FinalText` 若存在就替换该轮暂存正文，避免重复。`Proposed` 最多一次，仅完整成功的最终结果允许进入审阅，收到 `Finished(Complete)` 前禁用接受。结构化校验失败可保留安全解释并报告 `InvalidProposal`，没有可点的补丁。工具按 `(session, turn, id)` 幂等更新，只显示枚举类目、状态和本地计时，不透传命令、参数、路径、工具输出或任意标题。
- **思考只显示后端明确定义的公开摘要。** 当前白名单仅 Codex 的摘要事件。其余思考块、原始推理、签名、加密数据和 stderr 在解析边界丢弃，禁止进入 UI、提案、日志、缓存与测试录制。不支持摘要时只显示“正在生成”或真实工具状态，不生成替代推理。
- `HarnessError` 由本地模板生成安全文案，关联 ID 取自事件或调用上下文。认证、授权、超限、协议、版本和快照错误要用户处理，暂时限流、网络中断可显示手动重试及建议等待时间。`retryable` 从不触发自动重放。若不清楚远端是否已接收，注明可能已发送，废弃会话。空闲进程意外退出令流结束，后续调用返回 `Closed`。

## 4　线路协议与事件映射

### 4.1　stdio 共用层

[JSON-RPC 2.0](https://www.jsonrpc.org/specification)规定调用、响应与通知语义。[ACP stdio](https://agentclientprotocol.com/protocol/v1/transports)规定 UTF-8 编码和换行分帧。NDJSON 仅约定一行一个 JSON 值，不能据此推导 RPC 方法。为 ACP、Codex App-Server 和各 CLI 分别注册固定解码器，禁止靠首行内容猜协议。

异步读 stdout 字节，按 LF 取完整行，可去行尾一个 CR。字符串内换行必须 JSON 转义，处理跨包多字节、粘包和半行，按上限增量收集后严格解码。单写端按序写行并刷新。stderr 独立持续排空，只计字节与退出码。乱入的横幅、非法 UTF-8、重复键、超深结构、截断行或缺失必填字段均终止本轮。未知可选通知只计数，未知请求拒绝，未知终态报协议错误。请求 ID 在各自方向独立关联，双方可同时发起请求。通知无 ID，不回响应。响应必须匹配待处理请求且只有 `result` 或 `error` 之一。

### 4.2　ACP v1

依据[初始化](https://agentclientprotocol.com/protocol/v1/initialization)、[会话](https://agentclientprotocol.com/protocol/v1/session-setup)、[提示轮次](https://agentclientprotocol.com/protocol/v1/prompt-turn)和[工具与权限](https://agentclientprotocol.com/protocol/v1/tool-calls)。下列为合成的客户端发送帧，每行独立。须等待初始化结果版本为 1，再建会话；以响应的 `sessionId` 发送问题。示例路径代表隔离区，正文与附件在实际实现中编码为有明确定界的数据块。

```jsonl
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"typeditor","version":"0.1.0"}}}
{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"C:\\isolated\\empty","mcpServers":[]}}
{"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":"s1","prompt":[{"type":"text","text":"解释此段"},{"type":"text","text":"[片段 1] $a > 0$"}]}}
```

1. 不发送 Codex 的 `initialized`。不给 `fs`、`terminal` 或外部服务器。`auth_required` 映射到 `Unauthenticated`。默认仅用文本块，既不发真实文件 URI，也不随意调用厂商扩展。模型选择仅在协商出的可用选项内启用。
2. `session/update` 先核对 `params.sessionId`，再路由 `params.update.sessionUpdate`。`agent_message_chunk` 的 `content.type=text` 映射至 `TextDelta`，`agent_thought_chunk` 丢弃。`tool_call` 与 `tool_call_update` 按 `toolCallId` 合并部分字段，`pending / in_progress / completed / failed` 映射至待处理、运行、完成、失败。diff 只可用于提示存在改动请求，不能授权应用。
3. `session/request_permission` 是反向请求。优先选服务端给出的 `kind=reject_once`，按原请求 ID 回复 `{"outcome":{"outcome":"selected","optionId":"实际拒绝项 ID"}}` 作为 `result`。没有安全拒绝项则取消本轮。取消时所有待决权限请求回复 `{"outcome":{"outcome":"cancelled"}}`，不凭名称选择允许项。
4. 停止发送 `{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"s1"}}` 通知。应由原 `session/prompt` 的响应给出 `stopReason:"cancelled"`。正常 `end_turn`、`max_tokens` 或 `max_turn_requests`、`refusal` 分别归入 `Complete`、`Limit`、`Refused`。轮次归属靠单飞和原始请求，取消未确认前不接新轮。不能可靠归属迟到事件时销毁会话。

### 4.3　Codex App-Server v2

[官方协议与示例](https://developers.openai.com/codex/app-server/)明确省略线上的 `jsonrpc` 字段。拟用 `codex app-server --stdio`，只开本地管道。按[线程参数 schema](https://github.com/openai/codex/blob/main/codex-rs/app-server-protocol/schema/json/v2/ThreadStartParams.json)锁定对应版本，运行前复核本地版本是否匹配。以下同样是合成帧，按响应依次推进。

```jsonl
{"id":1,"method":"initialize","params":{"clientInfo":{"name":"typeditor","title":"Typeditor","version":"0.1.0"}}}
{"method":"initialized","params":{}}
{"id":2,"method":"thread/start","params":{"cwd":"C:\\isolated\\empty","sandbox":"read-only","approvalPolicy":"never","ephemeral":true}}
{"id":3,"method":"turn/start","params":{"threadId":"th1","input":[{"type":"text","text":"解释此段\n[片段 1] $a > 0$"}]}}
```

- `initialize` 成功后才通知 `initialized`。保存 `thread/start` 返回的 `thread.id` 和 `turn/start` 返回的 `turn.id`，早到的 `turn/started` 在同线程单飞窗口核对。只接收匹配本代的事件。`item/agentMessage/delta` → 正文增量，`item/reasoning/summaryTextDelta` → 按 `itemId`、`summaryIndex` 归组的公开摘要。`item/started`、`item/completed` 按条目 ID 更新，用完成态校正最终文本，不重复追加。屏蔽 `reasoning.content` 与非摘要增量。
- `item/commandExecution/requestApproval` 和 `item/fileChange/requestApproval` 在允许拒绝时答 `{"decision":"decline"}`，`item/permissions/requestApproval` 只返回空授权。无法安全答复就中断。`fileChange`、`turn/diff/updated` 和 MCP 请求都不能变成编辑指令。
- 取消为请求 `{"id":4,"method":"turn/interrupt","params":{"threadId":"th1","turnId":"t1"}}`。`{}` 只确认收到。等 `turn/completed` 的 `params.turn.status`，`completed / interrupted / failed` 分别对应完成、取消、失败。单个条目结束、暂时错误或进度通知都不能提交提案。

### 4.4　专用 CLI 编解码器

下表列出未来候选 argv，均未在本次运行。固定参数与正文分离，正文只进 stdin，单轮写完即关写端。批处理或 PowerShell 启动器的存在不赋予在产品里启动脚本的权限，须先绑定已审查的原生入口。单轮进程只有在**终态有效、stdout 完整排空且退出码为 0** 时才能成功，缺末帧不能靠 EOF 补全。

| 候选 | 解析与收尾 |
| --- | --- |
| `codex exec --json --sandbox read-only --ephemeral --no-read-memories --skip-git-repo-check -` | 空隔离目录不依赖 Git。按[非交互协议](https://developers.openai.com/codex/noninteractive/)识别 `thread.started`、`turn.started`、`item.*`。`item.completed` 中 `item.type=agent_message` 取 `item.text`，按 ID 去重，`turn.completed` 结束。`turn.failed` 或致命 `error` 失败。`--output-schema` 只有绑定本地只读 schema 时才使用。 |
| `agy --input-format stream-json --output-format stream-json` | [官方输入与输出](https://antigravity.google/docs/cli/headless/)使用 `event` 判别。发送一行 `{"event":"user","message":{"content":"解释此段"}}`。`init` 后只追加 `event=step_update` 且 `step_update.step_type=agent_response` 的 `text_delta`。工具按会话与 `step_index` 归组，只读状态。`event=result` 检查 `result.status=SUCCESS`，用 `result.response` 校正。即使支持连续输入，降级首版仍限一轮。 |
| `dsh --profile headless --json -` | 据[维护者投影实现](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/bundle/headless/src/json-stream.ts)，按 `type` 解码。`session.sessionId` 建关联，`status` 是阶段，`text` 按已提交步骤到达，丢弃 `thinking`。`tool_call / tool_result` 用 `callId` 合并。以 `final` 事件的 `reason` 和 `text` 结算，`error` 可无 `final`。截断的消息不生成提案。无证据表明任意安装都提供同名只读预设。 |
| `claude -p --output-format stream-json --verbose --include-partial-messages --tools "" --strict-mcp-config --no-session-persistence` | 依据[命令参考](https://code.claude.com/docs/en/cli-reference)与[结果类型](https://code.claude.com/docs/en/agent-sdk/typescript)。普通文本 stdin，`--tools` 后传真正的空字符串。仅解包 `type=stream_event` 中 `event.type=content_block_delta` 且 `event.delta.type=text_delta` 的文本。完整 `assistant` 消息与增量不相加。`type=result` 要求 `subtype=success` 且 `is_error=false`，再检查是否实际完成。`thinking` 与签名忽略。禁内置工具不保证禁用所有扩展。 |

不同渠道虽都能输出 JSON 行，判别字段、增量粒度与完成信号各异。只暴露最终文本的版本可使用 `Final`。若缺少可靠的结构化提案约定，仅允许解释与手动复制。切换后端、降级为单轮或由本机改走远程均从新会话开始，不转发旧上下文。

## 5　运行、取消与帧预算

`未连接 → 校验授权与隔离 → 协商 → 就绪 → 运行中 → 完成 / 取消 / 失败 → 就绪或关闭`。所有管道读写、解析、差异计算和进程等待在后台完成。一次性 CLI 的本地会话只表示通道，`multi_turn=false`，每轮新建进程且不补发历史。关闭面板只暂停绘制。删除会话、切换后端、关闭项目或停用 AI 时先提示受影响的请求，按选择停止并回收。

1. **并发与身份。** 每个连接有递增代次，路由键为 `(project_epoch, connection_generation, session, turn)`，另存线上的进程、请求、线程和条目 ID 映射。不同会话的回复各归原处。先到的有效终态通过一次原子状态转换胜出。重放、重复结束、旧连接数据和已撤销权限的回包均不得激活审阅。
2. **停止。** `cancel` 幂等，立即冻结正文，丢弃未绘制增量，禁用新提案，未完成工具标取消。优先走协议，未取得远端 ID 时记录停止意图，ID 到达就发送。单轮 CLI 关闭 stdin，终止自有进程树。协议取消暂给 2 s 宽限，仍无确认则走同样回收路径。`cancel` 返回表示已受理停止，最终看 `Finished`。只有正式取消终态可标 `confirmed=true`。本地强停显示“已在本地停止，远端状态未知”，销毁该连接，不假定远端停止计费。已先完成的轮次不被二次改写。
3. **关闭与超时。** `shutdown` 幂等，停止接单，取消在途，拒绝挂起权限，关写端、排空输出、限时等待并回收进程树和流。建议握手 10 s、无有效进展 60 s、整轮 5 min、正常退出宽限 2 s。超时释放等待并报 `Timeout`。不能靠无关日志续期。异常 EOF、崩溃、失联一律保留草稿，标注部分结果，禁止自动续传。
4. **背压。** 建议单帧上限 1 MiB、JSON 深度 32、每轮归一后正文与摘要共 2 MiB。每会话数据队列最多 128 项或 512 KiB，先到即满。大文本按字符边界拆块，相邻同类增量合并，工具进度按 ID 折叠。单独预留取消、权限拒绝与唯一终态槽，不能让数据占满。短时满载由异步读端限速，写端、stderr 与看门狗仍运行。持续 2 s 无法排空就主动终止并报 `Overflow`，标注未完成。终态在已接收数据之后交付，取消除外。禁止丢字后报告成功。
5. **240 Hz 目标，非实测。** 周期约 **4.16 ms**，输入分发至本帧提交前台总计 **P99 ≤ 3.5 ms**，其中 AI 事件与聊天更新预算 **0.25 ms**。后台按轮合并 token，至多一个待唤醒信号，前台每帧至多消费一批，不同步等锁。超预算延迟非关键更新，保留输入、IME 与停止。最终成功前刷完末批。消息列表按高度索引虚拟化，仅挂载视口及上下各一屏，超长回复分段，只重排可见变化段。先读布局再集中写入，不逐 token 重建树。离线样稿用 `requestAnimationFrame` 合批并限制消息 DOM 数量，隐藏后无轮询。

> 布局变化不重启会话。两侧面板各自「浮动 / 固定」。44 px 活动栏加编辑 400、预览 320、AI 320，达 1084 px 可三栏并列，达 1268 px 才能再固定最窄 184 px 的文件面板。低于 1084 px 时，右栏用浮动分段控件切换「预览 / AI 助手」，宽度达到 948 px 可恢复固定文件面板。低于 764 px 改为「编辑 / 预览 / AI 助手」。几何沿用 06 的 4 / 6 / 8 / 10 px 同心微圆角。切换时保留选区与草稿。

## 6　从不可信回复到一笔编辑

### 6.1　提案格式与基线

发送时由宿主建立仅本地可查的 `(session, turn, key) → { project_epoch, FileId, FileRev, range_utf8, original, anchors, syntax_kind }`，保留提交时的精确片段和映射所需版本。诊断从本代 `BuildPublication` 的源映射取范围，绝不用上次成功预览替代。未保存内容取编辑器快照。`key` 只在本轮有效，授权可改的范围必须是用户选定的正文或诊断对应源码，文件名引用本身不可改。

以下为 **Typeditor 拟议的最终 JSON**，不属于 ACP 或某厂商的原生写入 API。提案模式只接收一个完整对象。`v` 必须为 1，`answer` 是可见文字，`edits` 必须是替换数组。每项 `start/end` 为相对所发片段首字节的 UTF-8 半开范围，映射到 `Replacement.bytes`。按 06 第 1 节的协议测试样例（与 HTML 排版演示各自独立）取 L24–28 原文，从第 24 行首字符起算，不含示例行号，换行使用 LF。L27 的 `sqrt(pi / a)` 正好占 `[134,146)`。

```json
{
  "v": 1,
  "answer": "高斯核为偶函数。积分只覆盖正半轴，结果应为全轴积分的一半。",
  "edits": [
    {"key": 1, "start": 134, "end": 146, "old": "sqrt(pi / a)", "new": "1/2 sqrt(pi / a)"}
  ]
}
```

若编辑器保存的是 CRLF，必须依据那份实际发送的字节重新算，禁止自动正规化换行、Unicode 或空白。只发解释的轮次即使出现长得像上述 JSON 的代码也不进入审阅。未支持结构化输出、正文夹杂围栏、模型仅报行号、未完成或错误的结果都只能作为文字查看。

### 6.2　审阅和提交顺序

1. **入站验证。** 按封闭的字段集合解析，拒绝重复键、未知字段、浮点或负偏移、溢出、未知目标、路径指令、命令、空操作及超额输出。建议最多 64 块，新增文本合计不超过 64 KiB。逐块检查 `start ≤ end ≤ original.len()`、`original.get(start..end) == Some(old.as_str())`，用受检加法映射文件绝对范围。验证身份、项目内归属、只读状态与权限。所有块必须指向同一个 `edit_target`，拒绝跨文件或跨片段提案。按起点排序后拒绝重叠、重复起点和位置有歧义的插入，不切开 CRLF、组合字形或 IME 预编辑。
2. **类别由宿主判定。** 在同版 Typst 语法树校验公式归属和边界，候选替换后复查，混合正文或越出公式的块不能参与「仅接受公式」。不信模型自报类别。审阅列出该目标的原文、新文、位置与块数。「接受全部」仅覆盖这组剩余的待审块。「拒绝」只改建议状态。
3. **接受时再验证。** 在当前 Rope 上重查入口代次、文件身份、版本、原文字节、范围和语法归属。`FileRev` 有变时仅允许用完整连续的编辑记录平移未交叠范围及授权边界，复核两侧锚点和唯一性，标明“已重新定位”。断代、交叠、歧义或切换入口一律 `StaleSnapshot`，整组零写入。不给短字符串模糊匹配机会。
4. **一次接受恰好一个原子 `EditTxn`。** [现有定义](../../crates/core/src/contracts/document.rs)只表示单文件连续区间。后台取选中各块的最小包围区间，按字节起点倒序替换，间隙逐字节保留。用现版 `base_rev`、受检递增的 `new_rev`、`id`、`range_utf8`、`inserted` 和修改后 `rope_snapshot` 构造一笔事务。回到编辑器提交点重查基线和所有跨度，调用 `EditTxn::validate` 并走[正常 VFS 提交路径](../../crates/core/src/vfs/mod.rs)。竞态、资源不足或失败时不动原稿与历史，不用过期快照强行覆盖。空结果不记事务。
5. **提交后。** 成功才发布新版本、调整选区和滚动锚点、登记一次撤销。按真实子块的映射复核剩余建议，不能把包围区间的空隙误判为已改。仅接受 L27 后 L25 润色仍可待审。「撤销」走编辑器正常历史。接受与撤销都只触发常规 `BuildId` 更新、增量 `Source::edit`、comemo 编译与同代预览。编译失败保留标记过的上次成功画面，不自动保存、导出或追问后端。

## 7　自定义后端与薄适配器

首版只接受用户在设置中显式导入的声明式 TOML 或同构 JSON。示例只绑定已登记的程序，不能单靠文件启动进程。字段均为拟议的 Typeditor 配置，与后端自己的配置无关。

```toml
schema_version = 1
id = "my-acp"
display_name = "自定义 ACP"
protocol = "acp-v1"
transport = "stdio"
program_id = "approved-agy"
args = ["acp"]
mode = "proposal-only"
features = ["text", "tool-status", "cancel"]
startup_ms = 10000
```

```json
{
  "schema_version": 1, "id": "my-acp", "display_name": "自定义 ACP",
  "protocol": "acp-v1", "transport": "stdio", "program_id": "approved-agy",
  "args": ["acp"], "mode": "proposal-only",
  "features": ["text", "tool-status", "cancel"], "startup_ms": 10000
}
```

**校验在启动前完成。**

- 文件限 16 KiB、UTF-8、深度最多 4。严格反序列化，所有字段必填，拒绝未知字段、重复键、重复功能、控制字符和未识别版本。`id` 与 `program_id` 匹配 `^[a-z][a-z0-9-]{0,47}$`，不得覆盖内置或既有登记。展示名 1–64 字符，只作纯文本。`startup_ms` 限 1,000–30,000。协议、传输与模式限示例枚举，功能只可从 `text / tool-status / cancel / proposals` 中减选，`text` 必选。
- `program_id` 在用户级可信登记中绑定本地规范绝对路径、文件身份与摘要、已审核版本、固定 argv 向量、隔离模板及目标。示例绑定原生 `agy.exe` 和唯一参数 `acp`。`args` 最多 16 个，每个最多 128 字节，须与登记逐项相等。启动前复核并防止检查后替换，二进制、目标或参数改变立即失效。直接以可执行文件和参数数组启动。拒绝 shell、脚本包装器、相对或网络路径、路径搜索、插值、凭据、环境覆盖、工作目录、网络地址、钩子与权限绕过开关。仓库内配置不得自动注册、覆盖或执行。
- **能力只能收窄。** 握手、版本测试和隔离证明缺一不可。清单的 `proposals` 仅表示希望支持结构化审阅，绝不授予写权限。`cancel` 缺失或不可用时保留本地停止。测试连接只核对程序与协商，不附带文稿、不提交问题。未知线路需代码审核，清单不能嵌脚本、正则提取规则、动态库或任意 RPC 方法。

**扩展工作量目标。** 新的标准 ACP 程序优先仅加清单。已知线路的变体预计新增约 **100–200 行 Rust**（不含夹具与测试），约 20–40 行登记版本和 argv，20–40 行序列化请求，40–80 行映射事件和终态，20–40 行声明错误与取消差异。管道、限额、隔离、权限拒绝、生命周期和审阅校验继续共用。新协议若无法沿用这些保证，单独设计编解码器并审查，不为凑行数绕过准入。UI 只依赖 `HarnessAdapter` 与能力，不按品牌写分支。

## 8　离线验证与上线门槛

下表是未来实现要跑的测试，使用合成帧、虚拟时钟、匿名数据和受限假进程。本文未做在线回合、性能跑分或权限穿透测试。

| 场景 | 必须断言 |
| --- | --- |
| 接口与隔离 | 编译 `Arc<dyn HarnessAdapter>`，假后端走同样的订阅、发送、取消与关闭顺序。检查 `ai-core` 的依赖图不含 GPUI 和写入接口。隔离失败、无授权、程序变化时写给后端的正文字节为 0。 |
| 零操作和多选 | 任意选区 → 输入问题 → 发送，已发气泡与实际 payload 一致。失焦、输入框选区和 IME 不清除引用，× 仅排除当次，真折叠清空。跨两文件多次 `Ctrl+L`，相同项去重、部分重叠单列。选中后未发送，外发为 0。 |
| 边界与隐私 | 8 / 9 项、4,096 / 4,097 B、16,384 / 16,385 B、中文、emoji、CRLF、缺失文件、过期诊断和 3,000 页整书。超限保留草稿，绝不截断。注入的原始思考、stderr 与凭据哨兵不得出现在事件、日志或 UI。 |
| 协议回放 | 分片逐字节、一次多行、请求 ID 双向重号、错版本、拒绝权限、未知通知与请求、非法 JSON、终态前 EOF、非零退出、最终消息重复。验证 ACP 与 Codex 帧头差异，四种 CLI 各自解码，缺能力时正确禁用。 |
| 竞态与背压 | 启动中关闭、提交时取消、权限等待取消、完成与停止交错、远端无确认、进程树卡死、stderr 洪泛、慢消费者、旧轮迟到与连接重建。每个受理轮次只有一个终态，内存受限，无孤儿进程、重复发送或过期提案。 |
| 提案与撤销 | 用 06 的 LF 摘录回放 `[134,146)`，再用 CRLF 验证原偏移失效。测试半个汉字、错原文、路径逃逸、重复插入、同组冲突、前置加行安全平移、丢失日志、接受前并发输入。接受全部或仅公式各一笔事务、一步撤销，拒绝零事务，旧预览不回写新稿。 |
| 清单与负载 | TOML 和 JSON 解出同一结构。拒绝重名键、命令拼接、换程序、扩权和仓库自动加载。3,000 页并行键入、滚动、预览和高频流式输出，记录前台 P99、最长帧、积压字节、漏帧与停止时延。跨 1268 / 1084 / 764 px 切换，正文不重复，选区不丢失。 |

上线按**程序版本 × 线路 × 平台**单独放行。先通过离线契约、故障注入与宿主隔离验证，再经明确同意用非敏感样本核验真实握手、留存、事件和取消。未验证组合保持禁用或仅离线可用，不能将本文的帮助输出、目录快照或演示录屏当作接入成功的证据。

