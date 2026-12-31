- **Scope**: AI 本地适配器、双向会话、信任边界、聊天工作台与行内审阅。
- **Authoritative Code**: `8213347` · `crates/ai/src/lib.rs`、`crates/ai/src/adapters/mod.rs`、`crates/app/src/shell/assistant.rs`、`crates/app/src/shell/chat.rs`。
- **Supersedes**: 原设计文档 06、07、15。

# 04 · AI 会话与审阅

## 分层及所有权

`crates/ai/Cargo.toml` 仅依赖 `serde` 与 `serde_json`。纯 Rust 层拥有协议、进程与有界通道，不依赖 GPUI。工作台拥有草稿、会话投影、渲染及编辑器快照。

`HarnessAdapter: Send + Sync` 的入口为 `open_session(&self, profile: &HarnessProfile, project_root: PathBuf) -> Result<LiveSession, String>`。成功返回会话端口，连接就绪以 `SessionEvent::Connected` 为准。`crates/ai/src/adapters/protocol/mod.rs` 的 `open` 校验启用状态、协议、可执行文件与目录，再启动 `harness-session` 线程。

| `LiveSession` 字段 | 类型与容量 | 调用约束 |
|---|---|---|
| `commands` | `SyncSender<SessionCommand>`，32 | 私有。`send` 使用 `try_send`，队满或断开立即返回错误。 |
| `events` | `Receiver<SessionEvent>`，128 | 公开，单接收端。事件队满时工作线程仍轮询控制命令，最多暂存 32 条，超限停止。取消时可舍弃阻塞中的文字、思考、工具与用量增量。 |
| `cancel_flag` | `Arc<AtomicBool>` | 私有。`cancel_turn` 先以 `SeqCst` 置位，再尝试发送 `CancelTurn`。`Drop` 同样置位并尝试发送 `Shutdown`，队满也不阻塞。 |

`crates/ai/src/adapters/process.rs` 的 `Process` 独占直接子进程和进程组。`crates/ai/src/adapters/process/windows.rs` 挂起启动，分配启用 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 的 Job Object 后恢复执行。`crates/ai/src/adapters/process/unix.rs` 以 `process_group(0)` 建组，释放时向整组发 `SIGKILL`。`Process::drop` 先释放组，再终止并等待直接子进程，覆盖启动失败及启动器提前退出的路径。

## 注册、配置及启动

`crates/app/src/shell/settings/mod.rs` 与 `crates/app/src/shell/settings/harnesses.rs` 从 `typeditor/settings.json` 管理 `HarnessProfile`。`id` 标识配置，`adapter_id` 选择适配器，`display_name`、`icon_id` 供展示。`protocol`、`executable_path`、`working_dir`、`extra_args` 定义启动参数。`default_model`、`effort`、`fast_mode` 存偏好，`enabled`、`builtin` 控制启用和内建身份。`HarnessRegistry::with_builtins` 注册下列四种适配器。`HarnessRegistry::reconcile_profiles` 按 ID 去重，恢复内建图标与协议，补齐缺失的内建配置。提供方标识的双主题用色见[图形资源](05-design-system-tokens-and-motion.md#图形资源)。

| 适配器（`crates/ai/src/adapters/`） | 启动命令 | `ProtocolKind` 与传输 |
|---|---|---|
| `codex.rs` · `CodexHarness` | `codex app-server` | `AppServerJsonl`，Codex v2，逐行 JSON，省略 `jsonrpc` |
| `dsh.rs` · `DshHarness` | `dsh --profile acp` | `Acp`，JSON-RPC 2.0 |
| `agy.rs` · `AgyHarness` | `agy acp` | `Acp`，JSON-RPC 2.0 |
| `custom.rs` · `CustomHarness` | 用户指定程序，无固定参数 | 默认 `Cli`，也可选 `Acp`、`AppServerJsonl`。注册适配器，按需新建配置。 |

固定参数后逐项追加 `extra_args`。项目根转为绝对路径 `root`。子进程 `current_dir` 取 `profile.working_dir.as_ref().unwrap_or(&root)`，两个目录均须存在。协议内 `cwd` 仍为 UTF-8 项目根。进程使用管道 stdin/stdout，stderr 接空设备。工作目录本身不提供权限隔离。

## 消息协议与状态转移

下表文件均位于 `crates/ai/src/adapters/protocol/`。ACP 和 Codex 在同一连接的各轮间复用进程与会话标识。

| 实现 | 握手、会话管理与轮次 |
|---|---|
| `jsonrpc.rs` | 每帧以 LF 结束，跳过纯空白行。入站行含换行上限 16 MiB，超限或无效 JSON 终止协议处理。客户端最多 128 个未决 RPC。先按 `method` 分流请求与通知，再用本地递增 `u64` 匹配响应。服务端字符串和整数 ID 独立保存，对 UI 发独立的 `request-N` 句柄，回复时还原原始 ID。未知请求可返回 `-32601`。 |
| `acp.rs` | `initialize` 协商 `protocolVersion = 1`，客户端文件读写与终端能力均为 false。`session/new` 创建，按能力使用 `session/list`、`session/load` 或 `session/resume`。打开期间 `EarlyUpdates` 按会话分组，累计上限 16 MiB，仅回放确认 ID 的更新。`session/prompt` 发送文本，`session/update` 推送增量，`session/cancel` 取消并清理待审批请求。正常轮次为 `Idle → Awaiting → Streaming → Idle`，等待或流式阶段均可转入 `Cancelling`。 |
| `codex_app_server.rs` | `initialize` 后通知 `initialized`，查询 `model/list`（分页）、`skills/list`、`configRequirements/read`。`thread/start`、`thread/list`、`thread/resume` 管理会话。`turn/start` 提交，`turn/started` 确认，`turn/interrupt` 中断，`turn/completed` 结算。仅当服务端允许且能映射所选模式时发送 `sandboxPolicy`，否则继承受管策略。 |
| `raw_cli.rs` | 仅用于 Custom。每轮新建进程，写入组合文本后关闭 stdin，按 UTF-8 字符边界转发 stdout，保留原始文本。仅声明可取消，不解析协议消息。 |

### 双向消息

`SessionCapabilities` 记录列举、恢复、图片和取消能力。`crates/app/src/shell/chat/live.rs` 的 `attach_transport` 通过容量 128 的异步通道将事件转交 UI，每批最多 64 个，按 `epoch` 拒绝旧连接。`consume` 收到 `Connected` 时递增 `generation` 并重建会话快照。模型、模式、思考级别、快速模式和命令以本次连接发布的有效选项为准，未公布的选项与命令不生成占位项。

| 来源与事件 | UI 投影与返回命令 |
|---|---|
| `Connected`、`SessionsListed(Vec<SessionSummary>)` | 会话头显示助手连接状态、历史、新建与关闭入口。支持列举时打开历史才发 `ListSessions`，`NewSession` 或 `ResumeSession` 仅在就绪且空闲时切换。切换期间隔离旧事件，`SessionSwitchFailed` 解除切换状态并保留原会话。 |
| `ConfigOptionsUpdated(Vec<ConfigOption>)` | 显示类别、当前值与可选项。`SetConfigOption` 提交 ID 和值，回报前保留待确认项。ACP 使用 `session/set_config_option` 或相应的 `session/set_model`、`session/set_mode`。Codex 将已选参数随下一次 `turn/start` 发送。`CommandError` 清除对应待确认项并显示错误。 |
| `CommandsUpdated(Vec<SlashCommand>)` | ACP 从 `available_commands_update` 保留触发字符，无符号的字母数字名称默认用 `/`。Codex 将可用命令映射到 `/`，启用的技能映射到 `$`，`skills/changed` 触发刷新。 |
| `UsageUpdated(ContextUsage)` | `crates/app/src/shell/settings/composer.rs` 的 `usage_pill` 优先使用有效百分比，否则在上限为正时计算 `100 × used_tokens / max_tokens`。百分比向下取整，未知时显示已用量。未收到用量时隐藏。 |
| `TurnStarted`、`ThinkingDelta`、`TextDelta`、`ToolActivity` | 分别维护轮次、思考摘要、回复与工具步骤。按 `call_id` 合并工具更新，保留名称、详情、状态、输入、输出、退出码和完成标记。 |
| `ApprovalRequested` → `RespondApproval` | ACP `session/request_permission` 按对端选项 ID 回复。Codex 的命令、文件变更和权限请求分别映射到 `Command`、`FileChange`、`Permission`，权限授权范围为当前轮次。两适配器各最多 64 个未决审批。 |
| `QuestionRequested` → `RespondQuestion` | Codex `item/tool/requestUserInput` 按问题拆分 UI 句柄，支持选项、多选标志及自定义回答。收齐同组答案后按原问题 ID 一次回复。最多 64 组，拒绝秘密问题、空组及无效或重复的问题 ID。 |
| `TurnCompleted`、`TurnCancelled`、`Error`、`Disconnected` | 收束本轮并使请求卡失效。取消保留可复用连接。未被接受的提交优先恢复草稿，无法恢复时标记 `unaccepted`。仅成功完成才解析积累的修改提案。 |

## 输入及隐私边界

`SendPrompt` 将 `prompt`、`prior_context`、`contexts: Vec<ChatContextItem>`、`quotes: Vec<QuoteAnchor>` 分开传递。`compose` 依次组合历史、当前文本、文件或选区、引用及批注。以下边界在组合前生效。

1. **自动交接**。`crates/app/src/shell/chat/handoff.rs` 的 `prior_context` 只取已接受轮次的用户纯文本、助手冻结正文与用户批注，排除工具、推理、临时状态及先前的交接封装。先脱敏多行私钥、凭证赋值和已知密钥前缀，再从最近内容向前按 UTF-8 字符边界截取，恢复时间顺序。含 `<prior_conversation_context>` 首尾标记与角色行共 ≤ 24,576 B。当前显式输入和本地记录保持原文。入队不等于接受，收到实际响应或成功完成后解除交接待发送状态。
2. **技能触发**。`crates/ai/src/adapters/protocol/codex_app_server.rs` 的 `skill_inputs` 只扫描当前 `prompt`。去除前导空白后，`/` 仅在开头匹配，`$` 可在多个合法词边界匹配。排除路径成分，要求名称对应已公布且路径非空的技能，去重后生成技能输入。历史、上下文和引文不参与扫描。ACP 与 CLI 传递组合文本，对端自行解释。
3. **工具展示**。`crates/ai/src/adapters/protocol/tools.rs` 以 `credential_key` 识别敏感键，以 `credential_flag` 处理参数及相邻值，识别 URL 用户信息、授权头、PEM 头、凭证赋值与密钥前缀。递归序列化跳过 `_meta`，流式输出保留跨片段检测状态。展示片段上限 16 KiB，按 UTF-8 边界截断。该限制独立于协议帧上限。

## 聊天工作台

以下路径相对 `crates/app/src/shell/`。

| 入口 | 行为 |
|---|---|
| `assistant.rs`、`chat/prompt.rs` | 会话头、历史菜单和输入区随连接更新。`@file` 补全、拖入文件、选区与引用以原子 `InlineToken` 插入，发送时冻结为有序消息节点与可读文本。隐式选区仅在发送时捕获。 |
| `assistant/slash.rs` | 光标前当前词按已公布触发符筛选，名称及描述模糊匹配，前缀优先。更新后按触发符、类型与名称保持选中项。输入法预编辑、会话切换、引用令牌内部及路径式斜线输入均抑制弹层。同一位置只显示一个补全菜单。↑ / ↓ 循环选择，Enter / Tab 替换当前词，Esc 关闭。 |
| `chat.rs`、`chat/cards.rs` | `TextViewStyle::from_theme` 驱动流式 Markdown。工具卡展开后显示脱敏快照。审批与问答卡按连接代次和请求句柄关联。 |
| `chat/highlight.rs`、`chat/math.rs` | Syntect 5.3.0 的 `SyntaxSet::load_defaults_newlines` 提供 75 种内置语法，Typst 围栏另用 `typst_syntax`。按可见轮次解析 Markdown，排除代码区域，仅编译可见公式，`$…$`、`\(…\)` 用于行内公式，`$$…$$`、`\[…\]` 用于块级公式。美元符号内可用 `typst:` 显式指定 Typst。 |

## 修改提案与行内审阅

| 阶段 | 不变量与失败处理 |
|---|---|
| 规范化 · `crates/ai/src/adapters/protocol/edits.rs` | `applied`、`isApplied`、`alreadyApplied` 或 `truncated` 为真则忽略。状态仅接受无字符串状态或 `pending`、`in_progress`、`inProgress`、`proposed`、`unapplied`、`awaitingApproval`。须有非空 `path` 或 `file`。 |
| 建立 `ProposedEdit` | `newText` 可附 `oldText` 及成对有序的 `startUtf8/endUtf8`。统一差异 `diff/patch` 按块核对新旧行数并保留上下文与 CRLF/LF。拒绝残缺块，行号不充当字节偏移。 |
| 收集 · `crates/app/src/shell/chat/live.rs` | 发送时冻结目标编辑器弱引用、`FileRev`、路径与 Rope 快照。仅收集 `root.join(file) == target.path` 的提案。取消或失败时不安装。 |
| 后台匹配 · `crates/app/src/shell/chat/proposals.rs` | `Proposal::resolve` 对同一快照校验 UTF-8 半开区间与可选原文。无坐标时要求整篇相等或非空原文唯一命中。整篇替换按字符剥离共同前后缀，过滤无变化项。 |
| 发布与决策 · `crates/editor/src/view/diff.rs`、`crates/app/src/shell/chat/review.rs` | `resolve_proposals` 回到 UI 后复核连接代次、编辑器身份与版本，仅在无现存差异且有有效块时调用 `set_inline_diff`。编辑器按源区间排序，过滤越界、同起点、重叠、无变化或 ID 重复的块。安装数量与预期不符显示 `SkippedProposal`。原文与替换内容行内对照，可逐块或整批接受、拒绝。批注再次校验版本和块 ID。 |

回归入口为 `crates/ai/src/adapters/tests.rs` 的本地对端测试（进程复用、取消、切换拒绝、凭证过滤与技能触发），以及 `crates/app/src/shell/chat/tests.rs`、`crates/app/src/shell/chat/handoff.rs`、`crates/app/src/shell/chat/proposals.rs` 中的交互和快照测试。
