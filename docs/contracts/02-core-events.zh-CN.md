# 契约二：核心事件类型

[契约导航](README.zh-CN.md) · [开发参考](../development/README.zh-CN.md)

核心自带的信纸分输入、模型、工具、控制四个家族，另有对外输出类。下表列主要事件与 payload 要点，机器可读的字段约束在 [schemas/payloads](../../schemas/payloads/)，当前 Rust 类型见 [core_events.rs](../../crates/lattice-core/src/contracts/core_events.rs)。

## 输入类

| 类型 | 含义 | payload 要点 |
|---|---|---|
| `core.input.user_message` | 用户说了话 | `text`、`images`（可选：随这句话附上的图片，每项 `{file, mediaType, bytes?, name?}`。**只记引用不记字节**——流水是每行一个 JSON、逐行读的，一张内联的图会把几兆 base64 摊在一行上，而每个读它的人都得走过去。`file` 是流水旁边那个文档目录里的裸文件名、按内容取名，永远不是路径。缺席即没有，这也是有这个字段之前的全部记录说的话） |
| `core.input.external` | 外部系统注入信息 | `channel`（来源标识）、`data` |

## 模型类

| 类型 | 含义 | payload 要点 |
|---|---|---|
| `core.model.call_started` | 一次模型调用开始 | `model`、`input`（**引用清单 + 指纹**：材料零件共三种——指针 `{"event": id}`（取原文翻译）、内联 `{"inline": 消息}`（原样插入，已是某方言的成品）、**摘要件** `{"digest": {"of": id, "text": 一行便条}}`（呈现便条而非原文，便条须含可回查的事件编号；由上下文关卡产出，各方言适配件自行渲染——取舍不懂方言、方言不懂取舍）。三种零件均按统一规则参与 sha256 指纹（指针哈希编号、摘要件哈希其内容、内联哈希消息；正本实现在 model_common）。指针避免重复抄原文，但每次请求仍记录完整材料清单，不能据此保证整本流水线性增长；审计解引用即还原"模型当时看到了什么"——摘要视图不落独立事件，随本事件入账）、`tools`（工具声明清单）、`toolChoice`（可选，目前只有 `"none"`：这次的回答不能调用工具，见下文“结束方式”）、`system`（可选：本次调用实际使用的系统提示词全文——由上下文关卡拼装填入，适配件优先采用、缺席时退回自身配置。它入账使"模型当时被告知了什么"完整可审计） |
| `core.model.call_completed` | 模型调用结束 | `status: ok/error/cancelled`（取消也是普通完成态）、`text`、`toolCalls`（工具调用请求，每项带供应商签发的 `id`）、`error`（**判断字段对象**，见下）、`usage`（服务商原样的用量，含缓存写入/命中统计；各格式对“输入”的算法不同：Anthropic 格式的 `input_tokens` 不含缓存读写，其余格式已经包含，读的时候统一换算成整个请求的输入）、**`reasoning`**（推理内容，见下）、`purpose`（可选：从请求原样带回，标明这次调用服务的是后台用途而非对话——让只拿到这一条事件、没有流水可回溯因果的观察者也能分辨） |

### 推理内容（`reasoning`）

思考型号在给出答案前先产出的思维链，以**有序零件清单**入账，一枚零件对应供应商的一个块。

| 字段 | 含义 |
|---|---|
| `kind: "text"` | 人和 agent 都读得懂的思考文字，放在 `text` 里 |
| `kind: "hidden"` | 供应商加密封存的块（如 Anthropic 的涂黑思考）：必须携带，读不了 |
| `opaque` | 可选。这一块里**只有产它的那家方言看得懂**的东西，原样保管、核心从不解释。Anthropic 的逐块签名放这儿 |

三条规矩：

1. **签名住在它所签的那一块里面**，不另开平行清单。否则回传时想把签名配回原文只能靠位置对齐，中间少一块就全错位。
2. **回传与否是方言的事，核心不参与**。核心只保存零件；适配件决定如何编码，并处理同一方言下不同端点的接受规则。当前策略在工具调用轮保留推理；没有可读正文时是否需要空推理占位，由端点策略决定。合法的空正文可能来自关闭思考、不提供思考的模型，或中途切换到只能读取封存推理的方言。

   OpenAI 兼容的 DeepSeek 工具轮使用 `reasoning_content`。原生 Anthropic、DeepSeek Anthropic 与既有自定义入口保留原有的工具轮空块策略：思考在内容前部，有原始签名时带回签名，非工具轮不因此强制附加推理。新支持的兼容 Messages 入口则回传真实存在的思考和签名，包括非工具轮，不凭空补空块。端点清单与验证范围见[服务商指南](../guides/model-providers.zh-CN.md)，不能把某个端点的接受规则当作所有服务的共同保证。

   **跨方言兼容性有边界**：可读正文可以迁移，目标方言没有对应位置的签名不迁移，也不伪造新签名。DeepSeek 的 Anthropic 格式端点与 Anthropic 官方端点不能视为同一实现；官方端点拒收没有签名的块（`thinking.signature: Field required`），适配件收到这种拒绝后，同一次调用去掉没有签名的块重发，之后一直这样发送；要求工具轮带思考块的端点不会这样拒绝，收到的请求不变。封存的 `redacted_thinking` 也不是所有兼容端点都支持。跨端点切换可能因此被拒，不能保证已有推理历史总能无损续接。

   **前文变过以后，旧推理可能被拒收**。部分 Claude 型号把每个思考块和它前面的系统提示、工具清单、消息绑在一起，其中任何一样变了，再送回这个块就报 400（[prefix check](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks)）。写纪要、用纪要替换旧消息、截短旧工具结果、换系统提示或工具清单，都会改变前文。Messages 适配件先照原样回传；端点以 `The block is bound to a different conversation` 拒绝时，同一次调用改用 `prefix_mismatch_behavior: "drop_block"` 重发，由端点丢掉对不上的块；会做这项校验的端点也查签名，所以重发时不带没有签名的块。思考关闭时不能带这个设置，代理也可能不接受或不转发它，这两种情况改为不送任何旧思考。成功的做法在这个适配件实例里一直沿用，重启后从头判断；适配件给出一次提示，流水里的推理零件不变。判断只看这一种拒绝，不看型号名或地址，没有这项校验的端点收到的请求不变。

   **有的型号关不掉思考**。写纪要的请求在设了思考档位时要求关闭思考，用户也可以自己关。多数较新的 Claude 型号一直思考，拒绝 `thinking: disabled`（[说明](https://platform.claude.com/docs/en/build-with-claude/thinking/turn-off/troubleshooting)）。适配件收到这种拒绝后，同一次调用去掉 `thinking`、改用 `low` 档重发，并把不足 8192 的输出上限提到 8192，因为思考也算在上限里；之后一直这样发送。用户自己关的思考会提示一次。Responses 格式、有预设的服务的 Chat 格式和部分服务的 Messages 格式（范围见 [`model-providers`](../guides/model-providers.zh-CN.md)）用档位表示关闭：型号的档位里有 `none` 就发它；声明了档位但没有 `none` 的，改用声明的最低一档，同样提示一次。写纪要的模型实例因此也带着型号的档位。
3. **推理与它那一轮的工具调用同生共死**。这条不需要额外执法：上下文关卡做取舍的单位是"指向某条事件的指针"，只能整条留下或整条换成摘要件，没有能力伸进事件里单独摘掉推理。

Chat Completions 适配件还可在完成事件中保留 `chatMessage`，携带原始 `reasoning_content`、`reasoning`、`reasoning_details` 或分块 `content`。这些字段用于同方言历史回传，不供核心解释；已经收到的原字段也可随非工具轮回传，以满足保留完整思考历史的服务。工具调用自身的附加字段放在该条 `toolCalls` 的 `opaque.chat` 中：`extra_content` 保留该调用的签名等资料，`arguments` 保留原始 JSON 字符串，回传前验证它与中立参数对象一致。签名不复制到其他调用，也不通过 Responses 的共用材料读取路径带入另一种协议。现有 Schema 允许这些扩展，不改变事件信封或工具执行参数。跨服务的签名是否仍可接受，仍属上述兼容边界。

Responses 适配件以 `responsesOutput` 保留原始输出项，以推理零件的 `opaque.responses` 保留对应原项。推理有明文 `content` 时优先呈现明文，否则读取 `summary`；没有可读文本才记为封存零件。兼容单个对象或数组形式的内容，只改变读取视图，不改写用于回传的原始项。

考卷只判形状不判内容：产不产推理不影响合格，但**可读零件必须真带文字、封存零件必须真带得回去的东西**。当前[信纸 Schema](../../schemas/payloads/model_call_completed.json)没有按 `kind` 分别声明 `text` 或 `opaque` 必填；不能只凭通过该 Schema 就认定这两条满足。

## 工具类

| 类型 | 含义 | payload 要点 |
|---|---|---|
| `core.tool.exec_started` | 工具执行开始 | `call`（源调用 id，随行全程）、`tool`、`arguments` |
| `core.tool.exec_completed` | 工具执行结束 | `call`（源调用 id）、`status: ok/error/cancelled`、`result`、`error`、可选 `modelText`、可选 `continuation` |

工具声明（`ToolDecl`）：`name`、`description`、`parameters`（JSON Schema）、`effects`（**作用面**：reads/writes/network/executes/reversible——policy 只依据它判断，从不硬编码工具名；未申报一律按最危险处理）。工具真正干活的代码不属于契约——执行体可以在任何地方，只要这三份数据能送到。

工具结果可显式提供 `result.latticeImages`：PNG 文档引用数组，每项为 `{file, mediaType: "image/png", bytes?}`，文件在流水旁、按内容命名。这是**选择加入的附件约定**，不是把任意业务字段 `images` 猜成图片。当前三条模型接口路径都读取这个字段，但载体不同：Responses 放进原 `function_call_output.output` 的内容数组；Anthropic 放进原 `tool_result.content` 的图片块；Chat Completions 保留文字工具回复，并在连续工具回复组之后追加用户图片消息。共同读取入口见 [media_document.rs](../../crates/lattice-core/src/components/media_document.rs)，三种发送形式分别见 [responses_media.rs](../../crates/lattice-core/src/components/responses_media.rs)、[anthropic_model.rs](../../crates/lattice-core/src/components/anthropic_model.rs) 和 [openai_model.rs](../../crates/lattice-core/src/components/openai_model.rs)。读取时核验文件身份、字节数及 PNG 内容，不跟随图片文件的符号链接。普通工具结果仍可以是任意 JSON。

工具还可在完成事件的 **payload 顶层**提供 `modelText`（非空字符串，最多 8192 个字符），作为给模型的简短回执。它不是业务结果里的同名字段。完整 `result` 仍照常入账、供界面和回查使用；只有 `status=ok` 才使用简短回执，错误和取消仍呈现原始结果。适配件明确标记“省略了详情”，并附上原事件编号，原文通过流水文件读取。未提供时完全沿用原渲染；图片附件仍从完整结果读取。提供者负责保留下一步判断所需的事实，不能把截断、部分完成或失败包装成完整成功。

成功的启动回执还可在 **payload 顶层**提供 `continuation: "wait"`，表示“目前只有启动信息，请等新的输入再继续”，不是业务 `result` 中的同名字段。这次工具调用已经答复，后续执行结果由提供者通过普通输入（通常是 `core.input.wake`）交付，不得再补第二份工具答复。提供者必须安排后续通知，不能借此隐藏错误或取消。

`core.input.wake` 可以带 `quiet: true`，表示“只是告诉模型一声”：它照常入账、照常派给主循环，但不开始新的一轮，也不算这一轮的工作来源；模型在下一次请求里读到它。界面不因为它显示正在干活。例如从别的流分出来的分支，用它说明哪些定时器、监听、后台命令和专家留在原来的流里。

随货主循环仅在整批工具答复都是这种成功等待回执、且没有尚未交给模型的新输入时暂停；普通结果、错误、取消均正常触发后续提问。暂停发出有原因、以该批回执为因果的 `loop.waiting` 决策事件，不冒充 `core.control.turn_completed`。等待期间不调用模型；用户消息或后台唤醒照现有输入规则恢复。先到的唤醒不能被后到的回执压住，重复回执不产生第二次暂停。这个约定不识别工具名、不改变内核派信，也不要求其他主循环采用同一策略；旧消费者可忽略该可选字段。

## 输出类

| 类型 | 含义 | payload 要点 |
|---|---|---|
| `core.output.reply` | agent 的对外回复——前端显示的正是它 | `text`、`cancelled`、`error`（判断字段对象）；货主循环配置了结束方式时另有 `finishedBy` 或 `finished`、`reason`，见下 |

### 随货主循环的结束方式

默认情况下，模型不再调用工具、直接用文字回答，这一轮就结束。循环实例的 `config.finish` 可以改变这一点。三个选项不写就不生效，只有 `require` 要求同时配置 `tools`：

```json
{"finish": {"tools": ["act"], "maxToolRounds": 8, "require": {"reminder": "请用 act 交出你的行动"}}}
```

| 选项 | 行为 |
|---|---|
| `tools` | 终结工具。一批工具调用全部有结局以后，只要其中有终结工具以 `status: ok` 返回，就结束这一轮，不再问模型。回复的 `text` 为 null，`finishedBy` 写明调用编号和工具名，回复和 `turn_completed` 的原因都是那条工具结果和发起它的模型回答。终结工具返回错误或取消不算结束，照常回去问模型。带 `continuation: "wait"` 的成功回执同样结束这一轮，不暂停 |
| `maxToolRounds` | 本轮已经发起这么多批工具调用以后，之后的请求只提供终结工具；没有配置终结工具时，工具清单不变，请求带 `toolChoice: "none"`，表示这次不能调用工具。它只管请求怎么发，不拦截执行，也不强行结束这一轮；上下文关卡若把终结工具列为延迟提供，模型看到的是通用调用入口 |
| `require` | 必须以终结工具结束，要求 `tools` 非空。模型第一次直接用文字回答时不结束，带上 `reminder` 再问一次；提醒是请求末尾的一条内联消息，只出现在那一次请求里。同一轮再次用文字回答就结束，回复带 `finished: false` 和 `reason: "finish_tool_missing"`。取消或出错的模型调用照常结束，不提醒 |

一轮从收到输入开始，到本循环发出 `turn_completed` 为止；等后台结果而暂停（`loop.waiting`）和进程重启都不算结束，批数和“是否提醒过”接着算，重启后从流水重新数出。

`toolChoice: "none"` 时工具照留，是因为工具清单在请求的最前面：少了它，提示缓存全部作废，部分 Claude 型号还会拒收前面的思考（见上文“推理内容”第 2 条）。随货的四个适配件各自译成服务的写法：Messages 是 `tool_choice: {"type": "none"}`，Chat 和 Responses 是 `tool_choice: "none"`，Interactions 放在 `generation_config` 里。只有已知认这个写法的服务才这样发，范围见 [`model-providers`](../guides/model-providers.zh-CN.md)，其余的不带工具。服务拒绝它（400、404、422），会把请求转给别家的服务连续两次报服务端错误，或者服务不理会、仍让模型调了工具，同一次调用都改为不带工具再问一次；不理会的那次回答丢掉，不入账，也不算进用量，只提示一句。所以带这个字段的事件里，`tools` 是循环给出的清单，服务实际收到的可能没有。自己写的模型适配件要是不能把“不能调用工具”告诉服务，就应当在看到这个字段时不带工具，否则到了上限模型还会继续调用。

收窄工具清单和只出现一次的提醒都会改变后续请求的前文。部分模型服务要求带签名的思考原样接在不变的前文之后，否则拒绝请求；循环不处理这种差异，由方言适配件负责，Messages 适配件的做法见上文“推理内容”第 2 条。

选项写错（类型不对、有不认识的字段、工具名或提醒为空、`maxToolRounds` 为 0、`require` 没有配 `tools`）时，循环在启动时记 `core.component_failed` 并停用，不回退到默认值。

## 错误的判断字段（ErrorInfo，所有 error 字段共用）

不建分类树，直接把"读错误的人要做的决定"写成字段：`code`（命名空间机器码，如 `provider.rate_limit`、`tool.unknown`、`core.undeclared_emission`）、`message`（一句人话）、`blame`（谁的锅：request/provider/environment）、`retryable`（+可选 `retryAfterMs`）、`transient`（是否暂时）。核心自记的 `core.control.error` 带 `code`+`message`+`detail`。

## 控制类

| 类型 | 含义 | payload 要点 |
|---|---|---|
| `core.control.interrupted` | 被打断 | `by`（谁发起）；上下文闸（`by: context`）因为没压成而结束扣住的请求时，另带 `cause`，见下 |
| `core.control.error` | 没有部件接住的错误 | `message`、`detail` |
| `core.control.turn_started` / `turn_completed` | 一轮工作的边界（**纯边界，不携带内容**——内容走输出类） | — |
| `core.control.component_crashed` | 部件崩溃，由核心代记 | `component`、`processing`（崩溃时正在处理的事件 id，保证因果链不断；空闲时退出的进程部件是 `null`） |
| `core.control.deadline_exceeded` | 部件处理一次投递超过了自己声明的时限，核心已叫它停下；`causes` 指向那次投递。**不是结局** | `component`、`timeoutMs` |

**超时的调用只有一个结局。**到时限时核心先记 `deadline_exceeded`、再取消，然后最多等一个宽限期（默认 5 秒）：部件在这段时间里回答了，这条回答就是结局，内容和 `causes` 都是部件自己写的，核心不改；部件返回了却没有回答，或者宽限期过了、部件崩溃了，核心补一条 `by: deadline` 的 `interrupted`（在这期间被卸载或替换的，照旧记 `removed`、`replaced`）。旁观的部件超时，不影响别人的调用。读的一方要知道一条 `cancelled` 的回答是不是因为超时，就在它回答的请求和它之间找 `causes` 指向同一个请求、`component` 是回答者的 `deadline_exceeded`。0.3.0 及更早的流水没有这种事件：超时直接记 `by: deadline`，部件随后的回答也可能留在后面，成为第二个结局。

`cause` 的取值：`failed`，压缩失败，或者因为之前的失败暂停着；`too_few`，已经超出预算，但可以压缩的旧内容太少；`ended`，压缩没有给出摘要就结束了，例如压缩部件中途退出。人停止了这一轮，或者换了模型，不带 `cause`。旧流水没有这个字段，读的一方按普通打断处理。

## 扩展规则

部件自带的新信纸类型（如未来调度层的 `sched.task.*`）在部件自述中注册，装进同一种信封、汇入同一条流水。核心永远不需要因为新事件类型而改动。
