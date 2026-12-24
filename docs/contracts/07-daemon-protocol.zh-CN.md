# 契约七：后台服务协议

[契约导航](README.zh-CN.md) · [开发参考](../development/README.zh-CN.md)

`lattice serve` 和它的客户端之间的约定。**这份契约面向写客户端的人**：任何语言，只要会连 Unix socket、会解析 JSON，就能做一个 Lattice 前端。

每种消息都有一条固定样例，在 [`tests/fixtures/daemon-wire.jsonl`](../../tests/fixtures/daemon-wire.jsonl)；Rust 类型在 [`src/daemon/protocol.rs`](../../src/daemon/protocol.rs)。最小的客户端见 [`scripts/daemon-client/`](../../scripts/daemon-client/)，只用 Node 自带模块，CI 用它对着真实服务跑一轮对话。

## 传输

- Unix socket，默认 `~/.lattice/daemon.sock`，可用 `LATTICE_SOCKET` 改。
- 每行一个 JSON 对象，UTF-8，两个方向都一样。每条消息只有一个键，键名就是消息种类，例如 `{"interrupt":{"stream":"main"}}`。
- 服务端跳过空行。解析不了的行回一条 `stream` 为 null 的 `error`，连接不断开。
- 协议里没有登录：能连上这个 socket 的程序，就能读对话、发消息、回答授权。
- 目前没有协议版本号。客户端用 `attach` 里的能力声明说明自己会什么，服务端用回复的种类说明自己支持什么。

一条连接可以同时附着多条流（对话）。同一条连接再次附着同一条流，会替换原来的附着，不会收到双份。

## 客户端发出的消息

| 消息 | 字段 | 作用 |
|---|---|---|
| `attach` | `stream`、`template`、`derive_from`、`capabilities` | 附着一条流，没有就新建。见[附着](#附着) |
| `history` | `stream`、`cursor` | 取更早的一页。见[历史分页](#历史分页) |
| `send_text` | `stream`、`text` | 发一句用户输入 |
| `interrupt` | `stream` | 打断正在进行的工作，立即送达，不排队。能停下什么见[打断](#打断) |
| `authorize_operation` | `stream`、`attachment`、`request`、`approve`、`scope` | 回答一个授权问题。见[授权](#授权) |
| `set_permission` | `stream`、`attachment`、`enabled` | 开关这次附着的临时权限 |
| `revoke_grant` | `stream`、`attachment`、`grant` | 撤销一项本流授权 |
| `authorize` | `stream`、`request`、`approve` | 旧的批准方式，不分范围。批准 `trust.authorization_requested` 会留下**永久信任** |
| `manage_experts` | `stream`、`request`、`operation`、`arguments` | 管理专家，见[专家管理](#专家管理) |
| `detach` | `stream` | 不再看这条流。流留在服务端继续运行，没有回复 |

控制类消息没有单独的成功回复：是否生效，看后面到达的事件。服务端拒绝时回 `error`；但 `request` 不存在或已经回答过、`grant` 不存在时，通常什么都不回。

`send_text`、`interrupt`、`authorize`、`manage_experts` 只要求流已在服务端打开，不要求本连接正附着着它。流没打开时：`interrupt` 和 `detach` 没有回复，`history` 回 `history_error`，其余回 `error`。

## 服务端发出的消息

| 消息 | 字段 | 含义 |
|---|---|---|
| `attached` | `stream`、`replay`、`warnings`、`history` | 附着成功 |
| `attached_v2` | 同上，另有 `authorization` | 声明了 `operation-permissions-v1` 时，代替 `attached` |
| `appended` | `stream`、`event` | 流水里新增了一条事件 |
| `notice` | `stream`、`source`、`payload` | 临时片段，例如正在生成的文字。不落账，重连后不会再收到 |
| `quiescent` | `stream` | 流空闲下来了。见[判断一轮结束](#判断一轮结束) |
| `history_page` | `stream`、`cursor`、`replay`、`older` | 请求的那一页 |
| `history_error` | `stream`、`cursor`、`message` | 那一页没取到，位置不变 |
| `error` | `stream`、`message` | 出错。`stream` 为 null 表示和具体的流无关 |

`attached` 里，`warnings` 为空、没有 `history` 时，字段整个省略。`attached_v2` 里两者都会出现，没有历史信息时 `history` 为 null。

事件是标准[信封](01-envelope.zh-CN.md)，事件种类见[契约二](02-core-events.zh-CN.md)。模型 `notice` 的字段见[契约六](06-process-bridge.zh-CN.md#模型进度通知约定)。

## 附着

```json
{"attach":{"stream":"main","template":null,"derive_from":null,"capabilities":["authorize","history-pages","operation-permissions-v1"]}}
```

- `template`、`derive_from`、`capabilities` 都可省略。`lattice serve` 只提供 `chat` 模板，也是默认值。
- 流名由英文字母、数字、`-`、`_` 组成且不超过 128 个字符时，记录保存在 `~/.lattice/streams/`。其他名字的流能用，但只在内存里，服务停止就没了。
- `derive_from` 给出父流的名字，新流能只读地看到父流的历史，不影响父流。父流必须已在这个服务里打开。
- 流已经打开时，`template` 和 `derive_from` 不起作用。
- **附着和翻页要排队。** 流正在干活时，要等它停下来才有回复：这一轮答完，或者停下来等授权、等后台结果。中间可能有很多次模型和工具调用；在等一条 shell 命令时，命令跑多久就等多久，没有上限。等上几分钟也正常，不要当作失败。不想等就发 `interrupt`，它不用先附着，会停掉命令。流空闲时马上回复。

| 能力 | 声明后 | 不声明 |
|---|---|---|
| `authorize` | 表示会显示并回答授权问题 | 这条流可能要授权时，`warnings` 里说明没人能回答；附着照样成功 |
| `history-pages` | 回复带 `history`，可以往前翻页 | 历史超过一页就附着失败，`error` 说明原因 |
| `operation-permissions-v1` | 回复换成 `attached_v2`，可以用按范围授权的三种消息 | 这三种消息被拒绝 |

服务端实际支持什么，以收到的回复为准，不能只凭自己声明过。

`replay` 是最近的一页事件，之后的新事件从 `appended` 来。事件的 `seq` 在一条流里递增，可以用来去重。

## 历史分页

`history` 的内容：

- `through`：这次附着时流水的最后一个 `seq`。
- `older`：取更早一页要用的游标，没有更早的内容时为 null。
- `state`：截至 `through` 的[当前状态](#当前状态)。

取前一页时把 `older` 原样放进 `history` 消息的 `cursor`，成功后换用回复里的新 `older`。游标只属于这一次附着，只能按顺序用；重新附着后旧游标作废。

一页最多 128 条事件，原始记录合计约 128 KiB；单条超过这个大小的事件自己占一页。

## 当前状态

`history.state` 给出附着那一刻的状态，由全部历史算出，不只看 `replay` 那一页。之后按 `appended` 里的事件自己更新。翻出来的旧页只用来显示，不要拿它改当前状态。

| 看到的事件 | `busy`（正在干活） | `waiting`（在等后台结果） |
|---|---|---|
| `core.input.user_message`（`causes` 为空）、没有 `quiet: true` 的 `core.input.wake`、没有 `purpose` 的 `core.model.call_started` | true | false |
| `loop.waiting` | false | true |
| `core.control.turn_completed`、`core.stream.resumed` | false | false |

`skills` 是技能清单，看到 `skill.listing` 就整份换成它的 `skills`。

`pending_auth` 是还没回答的授权：

- 出现授权问题时加一项。`request` 是问题事件的编号；`held` 是被拦下的调用，取自问题的 `payload.held`，没有就取它的第一个 `causes`。
- 出现授权决定、`core.control.interrupted` 或 `core.tool.exec_completed` 时，如果它的 `causes` 或 `payload.held` 里有某一项的 `held`，就去掉那一项。只等授权决定不够：打断时可能只有 `core.control.interrupted`，没有决定。

授权问题和授权决定各有哪几种事件，见[授权](#授权)。

## 判断一轮结束

`quiescent` 只表示服务端刚处理完一批事情，**不表示你发的那句话已经答完**。附着本身就可能引起一次 `quiescent`，它可能比你的输入先到；停下来等授权或等后台结果时也会发。

要知道某句输入的结果，跟着因果走：

1. 找到自己的输入：`core.input.user_message`，`causes` 为空，文字一致。
2. 等一条沿 `causes` 能追到它的 `core.control.turn_completed`。中途出现授权问题或 `loop.waiting` 时，这一轮还没结束，要等人回答或等后台结果回来。
3. 回复是和它有同一个原因的 `core.output.reply`。

`scripts/daemon-client/turn.mjs` 是这个判断的完整写法。

## 打断

发出 `interrupt` 后先会看到 `core.control.interrupted`。这一轮有没有结束，仍以 `core.control.turn_completed` 为准，因为各处的反应不同：

- 正在调用模型：调用被取消，这一轮以 `cancelled` 的回复结束。
- 停在操作授权（`operation.authorization_requested`）上，或者正在操作浏览器、桌面、等着确认删除专家：那次调用被取消，模型可能接着做别的。
- 正在等 shell 命令：命令被停掉，还没开始的不再开始，调用以 `status: cancelled` 结束，模型可能接着做别的。已经在后台的命令不受影响，照常跑完。
- 停在信任问题（`trust.authorization_requested`）上：**不要打断，用拒绝来结束。** 现在打断后这个问题收不掉，之后的回答也不起作用，这条流会一直停在这里，直到服务重启。

## 显示

- **`core.input.user_message` 的 `causes` 不为空时不要显示**：那是展开技能后的转发，用户打的原文是 `causes` 为空的那条。
- `core.output.reply` 有三种：`text` 是回复；`cancelled` 为 true 是被打断；`error.message` 是失败原因。它只在一轮的最后出现。模型在调用工具之前说的话，在 `core.model.call_completed` 的 `text` 里。只在它的 `toolCalls` 不为空、也没有 `purpose` 时才显示这段文字，否则最后的回复会显示两遍。
- 同一次工具调用会出现好几条 `core.tool.exec_started`：主循环发出一条，之后每道关卡放行时转发一条，标准装配里共 4 条。它们的 `call` 相同，按 `call` 合并成一次显示。不要按内容合并，连续两次相同的调用是正常的。
- 正在生成的文字来自 `notice` 的 `payload.chunk`。带 `purpose` 的属于后台调用，带 `phase` 的是思考过程，两种都不要拼进回复。完整文字以随后的 `core.model.call_completed` 或 `core.output.reply` 为准。

Rust 侧最简单的对应写法是 `src/session.rs` 的 `render_line`。

## 授权

授权问题是四种事件：`operation.authorization_requested`、`trust.authorization_requested`、`browser.authorization_requested`、`experts.authorization_requested`。问题的 `payload.summary` 是给人看的说明。回答时 `request` 填**问题事件自己的编号**，不是被拦下的调用编号。

`attached_v2` 的 `authorization`：

| 字段 | 含义 |
|---|---|
| `attachment` | 这次附着的令牌。下面三种消息都要带上，重新附着后换新 |
| `interface` | 这次附着的界面编号，没有界面权限服务时为 null |
| `interface_service`、`operation_service` | 提供临时权限、操作授权的部件名。为 null 表示这份装配没有，对应的消息会被拒绝 |
| `through` | 以下内容截至哪个 `seq` |
| `grants` | 已保存的本流授权。编号是 `grants.grants` 的键，撤销时填进 `grant` |
| `pending_authorizations` | 还没回答的问题，完整事件，包括不在 `replay` 那一页里的 |

```json
{"authorize_operation":{"stream":"main","attachment":"<attachment>","request":"<问题事件编号>","approve":true,"scope":"once"}}
{"set_permission":{"stream":"main","attachment":"<attachment>","enabled":true}}
{"revoke_grant":{"stream":"main","attachment":"<attachment>","grant":"<授权编号>"}}
```

- `scope` 是 `once`（只这一次）或 `flow`（这条流里以后也允许）。`operation.authorization_requested` 的 `grants` 为空时，不提供 `flow`。
- 令牌过期、没声明能力或没附着时，回 `error`，不会退回旧的批准方式。
- 结果看事件：`operation.authorization_decided`、`trust.gate.decision`、`browser.authorization_decided`、`experts.authorization_decided`；授权清单变化看 `operation.authorization.state`，它的 `payload.grants` 是最新的整份清单；临时权限看 `interface.permission.state` 里 `payload.interfaces[<interface>].enabled`。收到之前不要显示成已生效。
- 问题不一定以授权决定收尾，什么时候该收起来，见[当前状态](#当前状态)。
- 断开、`detach`、重新附着都会结束临时权限。已保存的本流授权和永久信任不受影响。

授权各层的职责和范围限制见[操作授权设计](../development/design-action-authorization.zh-CN.md)。

## 专家管理

后台服务能管理专家的定义，但不运行专家，所以不向模型提供派专家的工具。

`manage_experts` 的 `request` 由客户端自定，1 到 128 字节。结果是一条 `experts.ui.result` 事件，带同一个 `request`。`status` 是 `ok` 时内容在 `result`；其他情况是没有全部做成，原因在 `error.message`，重试前先 `inspect` 看看改到了哪一步。

| `operation` | `arguments` |
|---|---|
| `list` | `{}` |
| `inspect` | `{"expert":"project:<编号>"}`，也可以是 `personal:<编号>` 或 `builtin:<编号>` |
| `save` | `operation` 为 `put`，另有 `target`、`fileVersion`、`expectedActivation`、`definition`、`reason` |
| `activate` | 同上，`operation` 为 `activate`，`definition` 用 `inspect` 得到的原样 |
| `delete` | 同上，`operation` 为 `delete`，但不能带 `definition` |

后三种要先 `inspect`，把结果里的 `target`、`fileVersion` 原样带回，`activation` 填进 `expectedActivation`；`reason` 不能为空，也不要多带别的字段。内容在这期间变过，请求会被拒绝，需要重新 `inspect`。保存、启用和删除可能先要授权。

## 流出错以后

流水写不进去时，那条流停下，附着的客户端收到 `error`；之后发给它的输入都回同一个原因，直到服务重启。其他流不受影响。

## 现在没有的

后台任务、压缩、用量和上下文占用没有专门的消息，客户端只能从事件里自己算。
