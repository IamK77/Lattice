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
| `interrupt` | `stream` | 打断正在进行的一轮，立即生效，不排队 |
| `authorize_operation` | `stream`、`attachment`、`request`、`approve`、`scope` | 回答一个授权问题。见[授权](#授权) |
| `set_permission` | `stream`、`attachment`、`enabled` | 开关这次附着的临时权限 |
| `revoke_grant` | `stream`、`attachment`、`grant` | 撤销一项本流授权 |
| `authorize` | `stream`、`request`、`approve` | 旧的批准方式，不分范围。批准 `trust.authorization_requested` 会留下**永久信任** |
| `manage_experts` | `stream`、`request`、`operation`、`arguments` | 管理专家。`operation` 是 `list`、`inspect`、`save`、`activate` 或 `delete`；`request` 由客户端自定，1 到 128 字节。结果以 `experts.ui.result` 事件返回，带同一个 `request` |
| `detach` | `stream` | 不再看这条流。流留在服务端继续运行，没有回复 |

控制类消息没有单独的成功回复：是否生效，看后面到达的事件。请求被拒绝时回 `error`。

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

`warnings` 为空、`history` 没有时，字段整个省略；`attached_v2` 里两者都会出现。

事件是标准[信封](01-envelope.zh-CN.md)，事件种类见[契约二](02-core-events.zh-CN.md)。模型 `notice` 的字段见[契约六](06-process-bridge.zh-CN.md#模型进度通知约定)。

## 附着

```json
{"attach":{"stream":"main","template":null,"derive_from":null,"capabilities":["authorize","history-pages","operation-permissions-v1"]}}
```

- `template`、`derive_from`、`capabilities` 都可省略。`lattice serve` 只提供 `chat` 模板，也是默认值。
- 流名由字母、数字、`-`、`_` 组成且不超过 128 个字符时，记录保存在 `~/.lattice/streams/`。其他名字的流能用，但只在内存里，服务停止就没了。
- `derive_from` 给出父流的名字，新流能只读地看到父流的历史，不影响父流。父流必须已在这个服务里打开。
- 流已经打开时，`template` 和 `derive_from` 不起作用。

| 能力 | 声明后 | 不声明 |
|---|---|---|
| `authorize` | 表示会显示并回答授权问题 | 这条流可能要授权时，`warnings` 里说明没人能回答；附着照样成功 |
| `history-pages` | 回复带 `history`，可以往前翻页 | 历史超过一页就附着失败，`error` 说明原因 |
| `operation-permissions-v1` | 回复换成 `attached_v2`，可以用按范围授权的三种消息 | 这三种消息被拒绝 |

收到哪种回复才算支持哪些功能，不要因为自己声明过就假定服务端支持。

`replay` 是最近的一页事件，之后的新事件从 `appended` 来。事件的 `seq` 在一条流里递增，可以用来去重。

## 历史分页

`history` 的内容：

- `through`：这次附着时流水的最后一个 `seq`。
- `older`：取更早一页要用的游标，没有更早的内容时为 null。
- `state`：截至 `through` 的当前状态：`busy`（正在干活）、`waiting`（在等后台结果）、`pending_auth`（还没回答的授权，`request` 是问题事件编号，`held` 是被拦下的调用）、`skills`（技能清单）。

取前一页时把 `older` 原样放进 `history` 消息的 `cursor`，成功后换用回复里的新 `older`。游标只属于这一次附着，只能按顺序用；重新附着后旧游标作废。

`state` 是从全部历史算出来的，不只看 `replay` 那一页。旧页只用来显示，不要拿旧页里的事件去改当前状态。

一页最多 128 条事件，原始记录合计约 128 KiB；单条超过这个大小的事件自己占一页。

## 判断一轮结束

`quiescent` 只表示服务端刚处理完一批事情，**不表示你发的那句话已经答完**。附着本身就可能引起一次 `quiescent`，它可能比你的输入先到。

要知道某句输入的结果，跟着因果走：

1. 找到自己的输入：`core.input.user_message`，`causes` 为空，文字一致。
2. 等一条沿 `causes` 能追到它的 `core.control.turn_completed`。
3. 回复是和它有同一个原因的 `core.output.reply`。

`scripts/daemon-client/turn.mjs` 是这个判断的完整写法。

## 显示

- **`core.input.user_message` 的 `causes` 不为空时不要显示**：那是展开技能后的转发，用户打的原文是 `causes` 为空的那条。
- `core.output.reply` 有三种：`text` 是回复；`cancelled` 为 true 是被打断；`error.message` 是失败原因。
- 同一次工具调用会出现好几条 `core.tool.exec_started`：主循环发出一条，之后每道关卡放行时转发一条，标准装配里共 4 条。它们的 `call` 相同，按 `call` 合并成一次显示。不要按内容合并，连续两次相同的调用是正常的。
- 正在生成的文字来自 `notice` 的 `payload.chunk`。带 `purpose` 的属于后台调用，带 `phase` 的是思考过程，两种都不要拼进回复。完整回复以随后的 `core.output.reply` 为准。

Rust 侧最简单的对应写法是 `src/session.rs` 的 `render_line`。

## 授权

授权问题是四种事件：`operation.authorization_requested`、`trust.authorization_requested`、`browser.authorization_requested`、`experts.authorization_requested`。回答时 `request` 填**问题事件自己的编号**，不是被拦下的调用编号。

`attached_v2` 的 `authorization`：

| 字段 | 含义 |
|---|---|
| `attachment` | 这次附着的令牌。下面三种消息都要带上，重新附着后换新 |
| `interface` | 这次附着的界面编号，没有界面权限服务时为 null |
| `interface_service`、`operation_service` | 提供临时权限、操作授权的部件名。为 null 表示这份装配没有，对应的消息会被拒绝 |
| `through` | 以下内容截至哪个 `seq` |
| `grants` | 已保存的本流授权 |
| `pending_authorizations` | 还没回答的问题，完整事件，包括不在 `replay` 那一页里的 |

```json
{"authorize_operation":{"stream":"main","attachment":"<attachment>","request":"<问题事件编号>","approve":true,"scope":"once"}}
{"set_permission":{"stream":"main","attachment":"<attachment>","enabled":true}}
{"revoke_grant":{"stream":"main","attachment":"<attachment>","grant":"<授权编号>"}}
```

- `scope` 是 `once`（只这一次）或 `flow`（这条流里以后也允许）。`operation.authorization_requested` 的 `grants` 为空时，不提供 `flow`。
- 令牌过期、没声明能力或没附着时，回 `error`，不会退回旧的批准方式。
- 结果看事件：`operation.authorization_decided`、`trust.gate.decision`、`browser.authorization_decided`、`experts.authorization_decided`；授权清单变化看 `operation.authorization.state`，临时权限看 `interface.permission.state`。收到之前不要显示成已生效。
- 断开、`detach`、重新附着都会结束临时权限。已保存的本流授权和永久信任不受影响。

授权各层的职责和范围限制见[操作授权设计](../development/design-action-authorization.zh-CN.md)。

## 流出错以后

流水写不进去时，那条流停下，附着的客户端收到 `error`；之后发给它的输入都回同一个原因，直到服务重启。其他流不受影响。

## 现在没有的

后台任务、压缩、用量和上下文占用没有专门的消息，客户端只能从事件里自己算。
