# 04 · AI 会话与审阅

## 分层及所有权

`typeditor-ai` 拥有协议、进程与有界通道，依赖 `typeditor-process`、`crossbeam-channel`、`serde` 和 `serde_json`，不依赖 GPUI 或 Typst。工作台拥有草稿、会话投影、渲染及编辑器快照。

`HarnessAdapter::open_session` 校验启用状态、协议、可执行文件与目录，启动 `harness-session` 线程并返回 `Result<LiveSession, AiError>`。连接就绪以 `SessionEvent::Connected` 为准。构造签名为 `LiveSession::new(commands: Sender<SessionCommand>, events: Receiver<SessionEvent>, cancel: Sender<()>)`。

| `LiveSession` 字段 | 类型与容量 | 调用约束 |
|---|---|---|
| `commands` | `Sender<SessionCommand>`，32 | 私有。`send` 使用 `try_send`，队满返回 `AiError::QueueFull`，断开返回 `AiError::Disconnected`。 |
| `events` | `Option<Receiver<SessionEvent>>`，事件队列容量 128 | 私有。`take_events(&mut self)` 一次性转移接收端。事件队满时工作线程仍处理取消和关闭，暂存的普通命令有独立上限。取消时可舍弃阻塞的正文、工具、用量和计划更新。暂存的思考增量与对应的结束事件一并保留。 |
| `cancel` | `Sender<()>`，1 | 私有。`cancel_turn` 优先将 `CancelTurn` 加入命令 FIFO。命令队列满时改用该通道唤醒工作线程，多次待处理唤醒合并成一次。 |

`LiveSession::drop` 尝试发送 `Shutdown`。发送端关闭也能让等待事件队列腾出容量的工作线程退出并释放进程树。`typeditor_process::ProcessTree` 管理直接子进程和进程树。Windows 挂起启动，将进程纳入启用 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 的 Job Object 后恢复执行。Unix 以 `process_group(0)` 建组，释放时向整组发 `SIGKILL`。释放进程树会等待直接子进程退出，覆盖启动失败和启动器先退出的路径。

会话线程用 crossbeam 有界通道接收命令、取消唤醒和子进程输出，通过 `select_biased!` 等待。仅在有待输出批次时设置合并截止时间，其他情况下使用 `never()`。空闲时等待输出 EOF。启动器退出后，若后代仍持有继承的 stdout，须等句柄关闭才能收到 EOF。活跃轮次主动检查启动器退出状态并清理持有继承管道的后代，确认前的提交也计入活跃轮次。收到 EOF 后在有限时间内收集退出状态，超时产生 `AiError::OutputClosed`。进程清理后按队列顺序发送终止事件，队满时等待接收方腾出容量，端口关闭时退出等待。

## 注册、配置及启动

`crates/app/src/shell/settings/mod.rs` 与 `crates/app/src/shell/settings/harnesses.rs` 从 `typeditor/settings.json` 管理 `HarnessProfile`。`id` 标识配置，`adapter_id` 选择适配器，`display_name`、`icon_id` 供展示。`protocol`、`executable_path`、`working_dir`、`extra_args` 定义启动参数。`default_model`、`effort`、`fast_mode` 存偏好，`enabled`、`builtin` 控制启用和内建身份。`HarnessRegistry::with_builtins` 注册下列四种适配器。`HarnessRegistry::reconcile_profiles` 按 ID 去重，恢复内建图标与协议，补齐缺失的内建配置。提供方标识的双主题用色见[图形资源](05-design-system-tokens-and-motion.md#图形资源)。

| 适配器（`crates/ai/src/adapters/`） | 启动命令 | `ProtocolKind` 与传输 |
|---|---|---|
| `codex.rs` · `CodexHarness` | `codex app-server` | `AppServerJsonl`，Codex v2，逐行 JSON，省略 `jsonrpc` |
| `dsh.rs` · `DshHarness` | `dsh --profile acp` | `Acp`，JSON-RPC 2.0 |
| `agy.rs` · `AgyHarness` | `agy acp` | `Acp`，JSON-RPC 2.0 |
| `custom.rs` · `CustomHarness` | 用户指定程序，无固定参数 | 默认 `Cli`，也可选 `Acp`、`AppServerJsonl`。注册适配器，按需新建配置。 |

固定参数后逐项追加 `extra_args`。项目根转为绝对路径 `root`。子进程 `current_dir` 取 `profile.working_dir.as_ref().unwrap_or(&root)`，两个目录均须存在。协议内 `cwd` 仍为 UTF-8 项目根。进程使用管道 stdin/stdout，stderr 接空设备。工作目录本身不提供权限隔离。

ACP 配置可在 `settings.json` 的对应 profile 中设置 `mcp_servers`，支持 stdio、HTTP 和 SSE。打开 ACP 会话时以协议字段 `mcpServers` 传递配置，省略设置时传空列表。

探测结果以 `ProbeReport.code: ProbeCode` 区分路径、超时、退出码与可用状态，`DetectedInstallation.source` 以 `InstallationSource::{Path, CommonLocation}` 标注来源。

在设置中搜索 `权限` 或 `approval` 可打开「AI → 权限模式」。该选项全局生效，默认「完全权限」，也可选「每次询问」。ACP 在完全权限下优先选取对端提供的 `allow_always`，其次为 `allow_once`，使用选项 ID 原样回复。每次询问将后续审批请求送入工作台。`allow_always` 的保存、作用范围和有效期由对端决定，切换到每次询问无法撤销已保存的选择。[ACP 权限选项](https://agentclientprotocol.com/protocol/v1/tool-calls#permission-options)

Codex 在 `configRequirements/read` 确认托管条件允许 `never` 和 `danger-full-access` 时，完全权限模式在 `turn/start` 发出相应的审批及沙箱策略。生效后，命令和文件变更审批优先回复对端提供的 `accept`，其次回复 `decline`，缺少选项列表时沿用默认 `accept`，没有支持的选项时返回 RPC 错误。旧版对端返回 `-32601` 时，视为不支持该查询且无托管限制。查询未返回时，当前轮次继承对端策略，随后收到的权限结果从下一轮开始生效。受管权限配置、网络限制或自动审核继续由对端执行。每次询问沿用对端审批策略并呈现收到的请求。Raw CLI 的权限由进程本身配置。

## 消息协议与状态转移

下表文件均位于 `crates/ai/src/adapters/protocol/`。ACP 和 Codex 在同一连接的各轮间复用进程与会话标识。

| 实现 | 握手、会话管理与轮次 |
|---|---|
| `jsonrpc.rs` | 每帧以 LF 结束，跳过纯空白行。普通入站帧含换行上限 16 MiB。仅带请求 ID 的 ACP `fs/write_text_file` 可使用更大的序列化帧上限 `MAX_FILE_WRITE_FRAME_BYTES`，用于容纳 JSON 转义与封装开销。超限或无效 JSON 终止协议处理。客户端最多 128 个未决 RPC。先按 `method` 分流请求与通知，再用本地递增 `u64` 匹配响应。服务端字符串和整数 ID 独立保存，对 UI 发独立的 `request-N` 句柄，回复时还原原始 ID。未知请求可返回 `-32601`。 |
| `acp.rs` | `initialize` 协商 `protocolVersion = 1`，客户端声明 `fs.readTextFile` 和 `fs.writeTextFile` 为 true，`terminal` 为 false。`session/new` 创建，按能力使用 `session/list`、`session/load` 或 `session/resume`。打开期间 `EarlyUpdates` 按会话分组，以参数序列化后的实际 JSON 字节数计入 16 MiB 总限额，仅回放确认 ID 的更新。`session/prompt` 发送内容块，`session/update` 推送增量，`session/cancel` 取消并清理待审批请求。正常轮次为 `Idle → Awaiting → Streaming → Idle`，等待或流式阶段均可转入 `Cancelling`。 |
| `codex_app_server.rs` | `initialize` 后通知 `initialized`，查询 `model/list`（分页）、`skills/list`、`configRequirements/read`。`thread/start`、`thread/list`、`thread/resume` 管理会话。`CodexTurn` 依次经历 `Idle`、`Starting`、`Active`。确认前登记取消，首次确认轮次 ID 时仅发一次 `turn/interrupt`，按轮次与代次忽略迟到的事件及响应。 |
| `raw_cli.rs` | 仅用于 Custom。每轮新建进程，写入组合文本后关闭 stdin，按 UTF-8 字符边界转发 stdout，保留原始文本。仅声明可取消，不解析协议消息。 |

### 双向消息

`SessionCapabilities` 记录列举、恢复、图片、取消和追加输入能力。只有 Codex v2 的 `supports_steer` 为 true。`supports_images` 是连接建立时的快照，Codex 每次提交或追加输入时重新检查当前模型。输入区的模型、思考级别、快速模式取自当前连接，命令补全合并本地和对端条目。权限模式统一在 AI 设置中调整。

`Error`、`SessionSwitchFailed`、`InterruptRejected`、`CommandError.message` 和 `Disconnected` 的可选原因使用 `AiError`。配置名称、选项标签、审批标题和操作分别使用 `ConfigName`、`ChoiceLabel`、`ApprovalTitle` 和 `ApprovalAction`。内建变体供界面本地化，对端显示文本保留在 `Peer(String)` 中。

`PeerStatus` 携带脱敏详情及 `rate_limited`、`will_retry` 标志。`will_retry` 为 true 时以临时横幅显示限流或重试状态，保留当前轮次，收到新的流式内容或本轮结束时清除横幅。`will_retry` 为 false 时清除横幅，保留可用详情供后续终止错误显示。

| 来源与事件 | UI 投影与返回命令 |
|---|---|
| `Connected`、`SessionsListed(Vec<SessionSummary>)` | 会话头显示助手连接状态、历史、新建与关闭入口。支持列举时打开历史才发 `ListSessions`，显式 `NewSession` 或 `ResumeSession` 仅在就绪且空闲时切换。切换期间隔离旧事件，`SessionSwitchFailed` 解除切换状态并保留原会话。 |
| `ConfigOptionsUpdated(Vec<ConfigOption>)` | 显示类别、当前值与可选项。`SetConfigOption` 提交 ID 和值，回报前保留待确认项。ACP 使用 `session/set_config_option` 或相应的 `session/set_model`、`session/set_mode`。Codex 将已选参数随下一次 `turn/start` 发送。`CommandError` 清除对应待确认项并显示错误。 |
| `CommandsUpdated(Vec<SlashCommand>)` | ACP 从 `available_commands_update` 保留触发字符，无符号的字母数字名称默认用 `/`。Codex 将可用命令映射到 `/`，启用的技能映射到 `$`，`skills/changed` 触发刷新。 |
| `UsageUpdated(ContextUsage)` | `crates/app/src/shell/settings/composer.rs` 的 `usage_pill` 优先使用有效百分比，否则在上限为正时计算 `100 × used_tokens / max_tokens`。百分比向下取整，未知时显示已用量。未收到用量时隐藏。 |
| `TurnStarted`、`ThinkingDelta`、`TextDelta`、`ToolActivity` | 分别维护轮次、思考摘要、回复与工具步骤。工作台按 `call_id` 更新工具卡。 |
| `Compaction { in_progress, summary }`、`CompactionInterrupted` | 保留首次压缩事件的时间线位置，合并重复通知并补齐摘要。Codex 优先绑定 `thread/compact/start` 回执中的轮次 ID。收到 `{}` 时，先从保留的 `contextCompaction` 或 `thread/compacted` 中选取本线程首个非空且未列入有界已结束记录的轮次 ID，再按序回放。回执前的 `turn/started` 不绑定，排队的取消在回放结束后仅向仍在运行的已绑定轮次发送 `turn/interrupt`。若仍未绑定，后续 `turn/started` 可临时绑定，`contextCompaction` 可直接正式绑定，两者均在绑定时立即发送排队的中断。异 ID 的 `contextCompaction` 替换临时绑定并将旧 ID 记入已结束记录。若取消仍有效，即使旧中断已获回执，仍向新 ID 发送中断。异 ID 的 `thread/compacted` 同样替换并退役旧 ID，随后直接结算，无需再次中断。实时收到带轮次 ID 的 `thread/compacted` 若首次绑定且已有排队取消，则先中断再结算。回放中收到同类完成通知时直接结算。无回执或已结束轮次的取消拒绝自动解除占用。独立压缩成功时保留完成标记，失败、取消或轮次结束时清理未结算的提示。 |
| `ApprovalRequested` → `RespondApproval` | ACP `session/request_permission` 按对端选项 ID 回复。Codex 的命令、文件变更和权限请求分别映射到 `Command`、`FileChange`、`Permission`，权限授权范围为当前轮次。两适配器各最多 64 个未决审批。 |
| `ApprovalResolved { request_id }` | Codex `serverRequest/resolved` 结束相应的未决审批并使卡片失去交互，无需用户操作。 |
| `QuestionRequested` → `RespondQuestion` | Codex `item/tool/requestUserInput` 按问题拆分 UI 句柄，支持选项及自定义回答。根据对端 `multiSelect` 或 `isMultiSelect` 标志显示多选控件，收齐同组答案后按原问题 ID 一次回复。最多 64 组，拒绝秘密问题、空组及无效或重复的问题 ID。 |
| `InterruptRejected(AiError)` | 点击停止后进入 `Cancelling`，暂时禁用待处理请求卡的交互，保留卡片与已填内容。只有当前取消请求被拒绝才恢复 `Streaming`，重新启用卡片并显示本地化错误。普通 `CommandError` 不改变轮次状态。 |
| `TurnCompleted`、`TurnCancelled`、`Error`、`Disconnected` | 收束本轮并使请求卡失效。取消保留可复用连接。未被接受的提交优先恢复草稿，无法恢复时标记 `unaccepted`。轮次终止时请求后台更新已知路径的审阅状态。 |

### 协议层事件

- 成功打开会话并发布连接、配置和命令等元数据后，适配器通过一次 `HistoryLoaded(Vec<HistoryTurn>)` 交付非空历史快照。ACP 的 `session/load` 接收打开期间的历史更新；若对端在 `session/resume` 或新建期间也提供历史更新，同样只采纳确认会话 ID 的数据。Codex 从打开响应的 `thread.turns` 按轮次和条目顺序提取历史，同一轮的追加用户输入以换行拼入提示。空历史或打开失败时不发布快照。
- 每个历史轮次包含提示和按首次出现顺序排列的思考、工具、计划及正文段。ACP 拼接同一消息的文本块，若历史从助手内容开始则生成一个空提示轮次。工具段按调用 ID 合并部分更新并保留原位置。Codex 可读取结构化计划，也可将计划文字存为一个待处理步骤。快照仅用于展示。历史回放不产生 `FileEdited`、审批请求、实时增量或轮次事件。
- 展示字段脱敏并按 UTF-8 边界限制为 16 KiB。每轮草稿上限为 2 MiB，最多跟踪 128 个工具调用 ID。已整理的快照保留最近至多 128 轮，总上限为 4 MiB。历史预算与传输层帧上限分别计算。
- `ToolActivity` 按 `call_id` 合并部分更新，缺省字段沿用已有值。名称、详情、状态、输入、输出、退出码和完成标记之外，单独传递 `kind: ToolKind`（`Read`、`Edit`、`Execute`、`Search`、`Mcp`、`Web`、`Agent`、`Image`、`Other`）、`cwd: Option<String>`、`locations: Vec<ToolLocation>`（`path: String`、`line: Option<u32>`）及 `diff: Option<String>`。工具差异只用于展示，脱敏后按 UTF-8 字符边界截断，上限 16 KiB。
- 工具快照优先从结构化命令、路径、内容和结果字段提取信息。同一调用的输出增量与最终快照在同一卡片归并，重复文本只展示一次。ACP 的 `compaction_update`、`compaction_summary_chunk` 以及 Codex 的 `contextCompaction` 条目和 `thread/compacted` 通知投影为压缩事件。
- `PlanUpdated(Vec<PlanStep>)` 发布本轮计划快照。ACP 在当前会话的轮次等待或流式阶段读取 `sessionUpdate: "plan"` 的 `entries`，步骤文本取 `content`，进行中状态为 `in_progress`。Codex 从匹配当前活跃轮次 ID 的 `turn/plan/updated` 读取 `plan`，步骤文本取 `step`，进行中状态为 `inProgress`。每步映射为 `content: String` 和 `status: PlanStepStatus`（`Pending`、`InProgress`、`Completed`）。空数组清除计划，畸形快照整批丢弃。
- 无载荷的 `ThinkingCompleted` 在工具事件、正文、审批、问答或轮次终止前结束当前思考段，可供界面用本地时间计算持续时长。

### 文件读写与变更记录

ACP 处理带请求 ID 的 `fs/read_text_file` 和 `fs/write_text_file`，要求 `sessionId` 匹配当前会话，取消阶段拒绝。路径必须位于规范化的工作区根内。根下任何路径组件为符号链接或重解析点时均拒绝，即使目标仍在根内。拒绝越界路径、`..` 组件、含 NUL 的路径或文本、非普通文件及无效 UTF-8。文本上限 16 MiB。读取仅访问磁盘，支持从 1 开始的可选 `line` 和可选行数 `limit`，保留原换行符。写入支持创建缺失的父目录，在同目录写入临时文件并同步后原子替换目标，成功回复 `{}`。

公开事件 `SessionEvent::FileEdited(Box<FileEditRecord>)` 记录实时文件变更。字段为 `path: String`、`old_text: Option<String>`、`new_text: Option<String>`、`unified_diff: Option<String>` 和 `created: bool`。可用时分别保留变更前后的完整原文及对端 `diff` 字段的原值。缺失字段留空，不补造基线。源记录可能包含敏感信息，不用于诊断或历史。工具卡和历史仍使用限长、脱敏的展示快照。

- ACP 文件写入成功后记录规范化路径，已有目标时保留写入前的磁盘原文 `old_text`，`new_text` 为写入原文，目标原先不存在时 `created` 为 true，`unified_diff` 为 `None`。活跃轮次的 `tool_call` 和 `tool_call_update` 从 diff 内容提取记录并保留对端路径，包括已应用或已完成的更新。`path`、`oldText` 和 `newText` 各限 4 MiB。在有界去重记录内，同一调用、同一路径的内容与上次相同时跳过，变化后可再次发布。缺失 `oldText` 表示新建。
- Codex 要求条目携带与当前活跃轮次匹配的 `threadId` 和 `turnId`，按完成的 `fileChange` 条目逐文件发布记录。保留对端路径和 `diff` 原值，两者各限 4 MiB。`diff` 存入 `unified_diff`，增删文件时也可为原始文本。`old_text` 和 `new_text` 均为 `None`。`kind.type = "add"` 或字符串形式的 `kind = "add"` 表示新建。优先使用完成条目的变更列表，仅在列表缺失或为空时使用开始条目的列表。失败或拒绝的变更、审批请求和历史回放均不发布文件记录。

AI crate 仅处理请求指定的路径及协议携带的变更，不扫描目录，工作量与项目文件总数无关。工作台的磁盘检查点及重扫见下文。

## 输入及隐私边界

`SendPrompt` 将 `prompt`、`prior_context`、`contexts: Vec<ChatContextItem>`、`quotes: Vec<QuoteAnchor>` 和 `images: Vec<ImageAttachment>` 分开传递。`compose` 依次组合历史、当前文本、文件或选区、引用及批注。文本附件以 Markdown 标签 **Context**、**Quote**、**Comment** 标记，正文保留原始 Unicode。以下边界在组合前生效。

1. **自动交接**。`crates/app/src/shell/chat/handoff.rs` 的 `prior_context` 只取已接受轮次的用户纯文本、助手冻结正文与用户批注，排除工具、推理、临时状态及先前的交接封装。先脱敏多行私钥、凭证赋值和已知密钥前缀，再从最近内容向前按 UTF-8 字符边界截取，恢复时间顺序。含 `<prior_conversation_context>` 首尾标记与角色行共 ≤ 24,576 B。当前显式输入和本地记录保持原文。入队不等于接受，收到实际响应或成功完成后解除交接待发送状态。
2. **技能触发**。`crates/ai/src/adapters/protocol/codex_app_server.rs` 的 `skill_inputs` 只扫描当前 `prompt`。去除前导空白后，`/` 仅在开头匹配，`$` 可在多个合法词边界匹配。排除路径成分，要求名称对应已公布且路径非空的技能，去重后生成技能输入。历史、上下文和引文不参与扫描。ACP 与 CLI 传递组合文本，对端自行解释。
3. **工具展示**。`crates/ai/src/adapters/protocol/tools.rs` 以 `credential_key` 识别敏感键，以 `credential_flag` 处理参数及相邻值，识别 URL 用户信息、授权头、PEM 头、凭证赋值与密钥前缀。递归序列化跳过 `_meta`，流式输出保留跨片段检测状态。展示片段上限 16 KiB，按 UTF-8 边界截断。该限制独立于协议帧上限。

### 图片附件

`ImageAttachment` 包含 `mime_type: String`、`bytes: Vec<u8>`、`name: Option<String>` 和 `local_path: Option<PathBuf>`。`validate()` 要求每张图的字节非空、大小 ≤ 10 MiB，MIME 类型精确为 `image/png`、`image/jpeg`、`image/webp` 或 `image/gif`。普通提交在发出 RPC 或启动单轮进程前以 `Error(AiError::ImagesUnsupported)` 或 `Error(AiError::InvalidImage)` 拒绝不受支持或无效的图片。序列化后释放原始字节缓冲。`Debug` 只显示字节数，省略原始字节、名称、路径及用户提供的 MIME 值。

| 传输 | 图片条件与编码 |
|---|---|
| ACP | `promptCapabilities.image` 为 true 时发送图片内容块，携带 `mimeType` 和采用标准带填充 Base64 的 `data`。 |
| Codex v2 | 所选模型的 `inputModalities` 含 `image` 时，`turn/start` 和 `turn/steer` 均优先对可用的现有文件路径发送 `localImage`，否则发送携带数据 URL 的 `image`。 |
| Raw CLI | 拒绝带图提交。 |

### 向活跃轮次追加输入

`SessionCommand::SteerTurn { prompt, contexts, quotes, images }` 沿用显式输入的组合、技能触发和图片校验边界，字段中省去 `prior_context`。只有确认轮次 ID 且尚未进入取消状态的 Codex 轮次可发出 `turn/steer`，参数为 `{ threadId, expectedTurnId, input }`。

`SteerAccepted { turn_id }` 确认追加输入。拒绝以 `SteerRejected(AiError)` 返回，错误包括 `TurnNotActive`、`UnsupportedCommand`、`RequestFailed`、`ImagesUnsupported` 和 `InvalidImage`。Codex 为 `turn/interrupt` 保留一个未决 RPC 名额，追加输入触及此上限时返回 `SteerRejected(AiError::TooManyRequests)`。当前轮次的审批、问答与流式响应继续处理。

## 聊天工作台

以下为工作台行为。表中路径相对 `crates/app/src/shell/`。

设置中的 `last_ai_sessions` 保存最多 64 个 `(工作区与传输配置的范围哈希, 最近会话 ID)`。连接先建立新会话并收到 `Connected`，随后在对端支持恢复且记录的 ID 不同时尝试恢复一次。恢复不可用或失败时沿用已建立的新会话。ACP 的 `session_info_update` 与 Codex 的 `thread/name/updated` 更新当前会话标题。

连接失败或断开时可在聊天内重连。重试纯文本提示时复用原消息，保留输入框中的新草稿。为限制附件占用，每个会话最多缓存四条带图片、上下文或引用的失败请求供原样重试。向上滚动离开末尾后，可用悬浮按钮返回最新消息并恢复贴底。

| 入口 | 行为 |
|---|---|
| `assistant.rs`、`chat/prompt.rs` | 会话头、历史菜单和输入区随连接更新。`@file` 补全、拖入的非图片文件、选区与引用以原子 `InlineToken` 插入，发送时冻结为有序消息节点与可读文本。非图片拖入项须解析为规范化工作区根内的普通文件，大小至多 16 MiB，并以工作区相对路径插入。隐式选区仅在发送时捕获。 |
| `chat/images.rs`、`chat/live.rs` | 图片预检通过后可随输入发送。支持追加输入的已确认轮次可提交追加请求，其他进行中的轮次将输入存入可编辑的后续队列。 |
| `assistant/slash.rs` | 补全按触发符筛选，名称及描述模糊匹配，前缀优先。整条输入处的本地命令覆盖同名对端条目。更新后按触发符、类型与名称保持选中项。输入法预编辑、会话切换、引用令牌内部及路径式斜线输入均抑制弹层。↑ / ↓ 循环选择，Enter / Tab 补全当前词，Esc 关闭。整条输入去除首尾空白后若精确匹配本地命令，Enter 直接提交命令。 |
| 本地斜杠命令 | `/new` 和 `/clear` 均开启新会话。`/compact` 在 Codex 调用 `thread/compact/start`，在 ACP 通过 `session/prompt` 发送字面文本 `/compact`。对端支持取消时，可在输入区停止手动压缩。压缩完成、取消或失败后，提交期间暂存的配置变更。 |
| `assistant.rs` | 可用的发送、追加及排队按钮使用主题主蓝色，停止按钮使用红色。禁用时统一使用中性底色。 |
| `chat.rs`、`chat/cards.rs`、`chat/tools.rs` | 工具以扁平卡片显示本地化状态和规范化的路径，展开后查看脱敏的命令、输出及差异。同一工作段以「工作了 X 秒 · N 步」折叠，思考标题为「已思考」。压缩进行中显示内联提示，经 140 ms 渐入后停止请求帧，减少动效时立即显示。完成后以两侧细线标记「上下文已压缩」，可悬停查看摘要。审批与问答卡按连接代次和请求句柄关联。 |
| `HistoryLoaded` · `chat/live.rs`、`chat/timeline.rs` | 会话空闲时，快照可填充空时间线，或在本地已结束且获接受的轮次少于快照时替换时间线。历史提示冻结为已发送内容，助手的工作段与正文按快照顺序显示为已结束的记录。输入草稿保留，接纳快照后视图定位到末尾并保持贴底。 |
| `chat/review.rs` | 编辑器差异块的 💬 将批注框锚定在编辑器视口内，无需打开 AI 抽屉。保存或取消后焦点回到编辑器。保存将批注加入待发送队列，差异摘录与批注随发送以 `QuoteRole::Diff` 提交。文件行的批注框留在 AI 抽屉内。 |
| `chat/highlight.rs`、`chat/math.rs` | Syntect 5.3.0 的 `SyntaxSet::load_defaults_newlines` 提供 75 种内置语法，Typst 围栏另用 `typst_syntax`。流式 Markdown 按已闭合块边界增量缓存前缀，追加内容仅稳定并重解析尾部活跃块，保留原始文本供收束、复制和交接。新增文字使用 140 ms 渐入，减少动效时立即显示。按可见轮次解析 Markdown，排除代码区域，仅编译可见公式，`$…$`、`\(…\)` 用于行内公式，`$$…$$`、`\[…\]` 用于块级公式；货币 `$`（如 `$20`）遵循标准定界规则不误开行内公式，美元符号内可用 `typst:` 显式指定 Typst。 |

## 磁盘变更与行内审阅

| 阶段 | 不变量与失败处理 |
|---|---|
| 提交 · `chat/live.rs`、`closing.rs` | 提交提示时尝试保存符合条件的脏标签页。保存失败、文档编辑器的输入法预编辑、标签页的干净或脏状态及缓冲区与磁盘的短暂不一致均不阻止派发 `SendPrompt`。聊天输入框仍在预编辑时暂缓提交草稿。派发时仍复核连接和项目代次，准备期间点击「停止」会取消派发。 |
| 基线 · `ai_review/checkpoint.rs` | 轮次开始前捕获内存中的 VFS 版本化文本句柄，涵盖已加载的 Typst 主文件、被包含的章节和 `.bib` 等文本，同时保留已打开标签页的 Rope 快照，包括未保存内容。VFS 不为基线重新加载已从缓存淘汰的资源内容。以工作区内规范化的绝对路径标识文件。 |
| 更新 · `chat/live.rs`、`ai_review/` | 活跃轮次的 `FileEdited` 触发已打开的干净标签页重载及后台审阅更新。其他路径来自基线、当前轮次工具的位置或差异路径提示，以及 VFS 有界的原生文件创建通知。通知也可发现未报告路径的 Custom CLI 新建文件。审阅全程不枚举目录。基线和更新跳过根目录外、不可读、二进制及超限文件，单文件上限为 4 MiB，快照总预算为 256 MiB。磁盘变化无法确认写入者。用户保存成功后，以收到确认的保存快照识别该次写入，之后继续输入的文本仍单独跟踪。待审阅差异可跨轮次保留。 |
| 协议变更基线 · `ai_review/` | 已有基线优先保留。对尚无基线的路径，采用首个可用的 `old_text`，新建文件以 `None` 表示原先不存在。Codex 缺少原文时，后台尝试把有界的单文件 unified diff 精确逆向应用到当前磁盘文本。格式不受支持或上下文不匹配时跳过重建，继续处理其他文件。 |
| 外部变更 · `session.rs`、`crates/editor/src/view/buffer/sparse.rs` | 干净标签页在原编辑器应用增量更新，保留滚动锚点，更新可撤销。提交前复核磁盘和编辑器版本，过期结果跳过。脏标签页遇到磁盘变化时显示冲突。在原标签页重新加载磁盘版本后，清除旧的本地审阅快照，后续编辑以重载后的文本为基准，重新定位未触及的差异块。关闭脏标签时选择「放弃更改」会移除未保存的本地覆盖，恢复基于磁盘内容的审阅。 |
| 本地编辑 · `ai_review/model.rs` | 待审阅文件以原有基线比较已提交的编辑器文本。输入和保存不会把改动写入审阅基线。新建文件始终以缺失为基线，直到明确保留。编辑器按增量更新现有差异块，后台合并待处理的文本快照并计算行差异和块内 UTF-8 强调区间。文本恢复到基线时取消该差异。撤销编辑使缓冲区与磁盘内容完全一致时，清理本地快照并恢复原有的磁盘审阅投影。 |
| 审阅 · `ai_review/actions.rs`、`ai_review/ui.rs` | 可逐块、逐文件或整批保留或还原。保留将选定变化纳入基线。逐块保留以操作时的编辑器快照为准。若块的身份发生合并或无法确认，拒绝保留并刷新投影。还原对打开文件应用可撤销的增量编辑，原本干净的标签页自动保存。未打开的文件按整文件还原。暂存前校验项目内路径及磁盘内容，目标应不存在时也核对其缺失状态。有基线时，在同目录暂存完整基线文本。发布时复核审阅状态、路径、磁盘内容及现存文件身份，再用暂存文件替换现存文件，或以不覆盖的方式恢复已删除文件。基线不存在时删除 AI 新建的文件。AI 新建的文件已有打开的标签页时，整文件还原要求无未保存的编辑，删除后关闭该标签页。新建空文件可按文件保留或还原（删除）。块批注从 AI 差异块提取旧文和新文，连同用户说明作为 `QuoteRole::Diff` 发回助手。 |

回归入口为 `crates/ai/src/adapters/tests.rs` 的本地对端测试（空闲 EOF、活跃轮次退出、满队列终止事件、确认前取消、进程复用、切换拒绝、类型化诊断、凭证过滤与技能触发），同目录下 `tests/file_system.rs` 和 `tests/file_edits.rs` 的文件读写与文件记录对端测试，以及 `crates/app/src/shell/chat/tests.rs` 的实盘重载、Custom 子进程、批注回传和审阅流程。
