# 配置向导中的模型服务商

[文档导航](../README.zh-CN.md) · [English](model-providers.md)

向导提供的是连接预设，不是账号或随软件赠送的模型目录。先选服务商，再选与你的 API 账号对应的服务或地区。通过**修改连接**可以选择另一种已支持的格式、修改地址。切换格式时，预设地址会跟着切换；你自己填写的地址则保留。切换服务或地区会清掉凭据和依赖它的模型资料。不会自动回退到别的服务商或地区。

## 格式与默认选择

**Chat** 指 OpenAI Chat Completions，**Messages** 指 Anthropic Messages，**Responses** 指 OpenAI Responses，**Interactions** 指 Google Interactions API。格式同名，不代表鉴权、选填参数和计费方式相同。下表排在第一位的是**新建条目时的 Lattice 默认项**，不冒充每家服务商的官方推荐。已有条目不会自动迁移。

本表记录 #95 之后、#98 中逐家核对官方资料的结果。**没有使用真实账号或发起付费推理验证。**“只确认此格式”仅指 Lattice 的适配件之内，不代表服务商没有其他接口。Google Interactions 一行是之后单独核对加上的，见下文。

| 服务商 | 服务或地区 | 可选格式，默认在前 | 默认依据与官方资料 |
|---|---|---|---|
| OpenAI | 标准 API | **Responses**、Chat | [官方迁移建议](https://developers.openai.com/api/docs/guides/migrate-to-responses) |
| Anthropic | 标准 API | **Messages**、Chat | 原生接口；[Chat 兼容指南](https://platform.claude.com/docs/en/api/openai-sdk)建议生产环境使用原生接口，并列明兼容限制 |
| DeepSeek | 标准 API | **Chat**、Messages、Responses | Lattice 保留原默认项；官方的 [Messages](https://api-docs.deepseek.com/guides/anthropic_api/) 和 [Responses](https://api-docs.deepseek.com/guides/responses_api/) 文档证明可选格式，不证明全局优先顺序 |
| 阿里云百炼／通义千问 | 北京、新加坡、弗吉尼亚 | **Chat**、Messages、Responses | Lattice 保留 Chat。[地址](https://www.alibabacloud.com/help/en/model-studio/base-url)、[Messages](https://www.alibabacloud.com/help/en/model-studio/anthropic-api-messages)、[Responses](https://www.alibabacloud.com/help/en/model-studio/qwen-api-via-openai-responses) |
| 月之暗面／Kimi | 中国站、全球站 | **Chat**、Messages、Responses | Lattice 保留 Chat；官方总览列明各格式，没有给出统一优先项：[中国站](https://platform.kimi.com/docs/api/overview)、[全球站](https://platform.kimi.ai/docs/api/overview) |
| 智谱／Z.AI／GLM | 智谱中国站、Z.AI 全球站 | 中国站：**Chat**、Responses；全球站：**Chat** | 标准账号默认仍用 Chat。[中国站 Responses](https://docs.bigmodel.cn/cn/guide/develop/responses/introduction)、[Messages 的账号计费限制](https://zcode.z.ai/en/docs/configuration)，限制详见下文 |
| MiniMax | 中国站、全球站 | **Messages**、Chat、Responses | [官方推荐 Messages](https://platform.minimax.io/docs/guides/text-generation)；[中国站 Messages](https://platform.minimax.cn/docs/api-reference/text-anthropic-api)、[Responses](https://platform.minimax.io/docs/api-reference/responses-create) |
| 火山方舟 | 北京标准 API | **Responses**、Chat、Messages | [官方推荐 Responses](https://docs.volcengine.com/docs/ark/responses-api-text-generation?lang=zh)；[Messages](https://docs.volcengine.com/docs/ark/messages-api?lang=zh)、[Responses 请求类型](https://github.com/volcengine/ark-runtime-python/tree/main/src/arkruntime/types/responses) |
| 硅基流动／SiliconFlow | 中国站、全球站 | **Chat**、Messages | [官方推荐 Chat，并说明地区等价入口](https://github.com/siliconflow/siliconflow-open-source-tasks)；[Messages](https://docs.siliconflow.cn/docs/api/messages-post) |
| OpenRouter | 标准 API | **Chat**、Messages、Responses | Lattice 保留 Chat；[Messages 文档](https://openrouter.ai/docs/api/api-reference/anthropic-messages/create-a-message)、[Responses 文档](https://openrouter.ai/docs/api/api-reference/responses/create-a-response)没有确立统一首选格式 |
| xAI | 全球入口、美国区域入口 | 全球：**Responses**、Chat；美国区域：**Responses** | [官方推荐 Responses](https://docs.x.ai/developers/model-capabilities/text/comparison)、[地区说明](https://docs.x.ai/developers/advanced-api-usage/regions)；不提供已弃用的 Messages，也没有把未经单独确认的美国区域 Chat 加进去 |
| Google Gemini | 开发者 API | **Interactions**、Chat | [Google 推荐新项目使用 Interactions](https://aistudio.google.com/docs/interactions-overview)；[Chat 兼容入口](https://ai.google.dev/gemini-api/docs/openai)仍可选 |
| Mistral | 标准、欧盟、美国区域入口 | **Chat** | 这些适配件中只确认此格式；[地区说明](https://docs.mistral.ai/inference/regional-inference)。Mistral Conversations 不是 OpenAI Responses |
| Groq | 标准 API | **Chat**、Responses | Lattice 保留 Chat；[Responses 文档标为测试版](https://console.groq.com/docs/responses-api) |
| Together AI | 标准 API | **Chat** | [这些适配件中只确认此格式](https://docs.together.ai/docs/inference/openai-compatibility) |

百炼预设保留官方仍支持的共享 `dashscope` 地址。阿里云建议生产环境使用工作空间专属域名；请在**修改连接**中填写你自己的工作空间地址，不猜工作空间编号。各地区的密钥和模型仍然独立。

GLM Messages 故意**不作为普通标准账号预设**。其 `/api/anthropic` 路由受编程套餐、白名单和账号历史计费规则影响，套餐过期也不意味着恢复普通余额计费。请根据账号对应的官方说明使用自定义配置。中国站 Responses 使用 `/api/v1`，不是 Chat 的 `/api/paas/v4`。本轮没有确认相应的全球站 Responses 地址，不通过换域名猜一个出来。

## 地址、鉴权与模型列表

保存或测试前，总览显示准确地址。换格式不只是换标签：MiniMax、Kimi 的 Messages 基址带 `/anthropic`，百炼带 `/apps/anthropic`，方舟带 `/api/compatible`，OpenRouter 带 `/api`。适配件随后拼接 `/v1/messages`。硅基流动 Messages 从域名根开始，不能再预先带一个 `/v1`。

已识别的 MiniMax、Kimi、硅基流动和 OpenRouter Messages 使用 Bearer 鉴权；百炼和方舟使用 `x-api-key`。原生 Anthropic 和既有的 DeepSeek Messages 保持 `x-api-key`。向导的连接测试和运行时共用这一判断。Chat、Responses 使用 Bearer。模型列表按它自己的已确认路径和鉴权获取，不从生成接口格式猜路径：例如 Anthropic 的 Chat 选项仍使用原生、分页的模型目录。

获取模型列表仍须明确选择。OpenAI、Anthropic、DeepSeek、Gemini、Kimi、MiniMax、硅基流动、OpenRouter、xAI、Mistral、Groq、Together 已接入列表，也始终可以手填。MiniMax 使用其已记录的 [OpenAI 格式目录](https://platform.minimax.io/docs/api-reference/models/openai/list-models)。百炼、GLM、方舟尚未接入并验证适用的列表路线，仍然手填。Together 的顶层数组与常见的 `data` 数组分别处理。出现在列表中，不证明模型支持图片、工具或思考。

## Lattice 认识的模型

下面这些模型，Lattice 自带上限、能否看图和思考档位。设置向导会自动填好，手写的条目按 `model` 取用。你在条目里写的值始终优先。数字来自各厂商 2026-12-23 的官方文档，[`profiles/`](../../profiles) 里每份文件写明了出处。没有为此向真实服务发过请求。

| 厂商 | 模型 | 窗口 | 单次输出 | 思考档位 |
|---|---|---|---|---|
| Anthropic | `claude-fable-5-2`、`claude-opus-5-6`、`claude-sonnet-5-6`、`claude-haiku-5-5`、`claude-opus-5-5`、`claude-sonnet-5-5` | 1,000,000 | 128,000 | low、medium、high、xhigh、max |
| OpenAI | `gpt-6.3-astra`、`gpt-6.2-sol` | 1,050,000 | 128,000 | low、medium、high、xhigh、max |
| OpenAI | `gpt-6.1-terra`、`gpt-6-luna` | 1,050,000 | 128,000 | none、low、medium、high、xhigh、max |
| Google | `gemini-4-neon` | 1,048,576 | 65,536 | low、medium、high、xhigh |
| Google | `gemini-4-carbon` | 1,048,576 | 65,536 | low、medium、high |
| Google | `gemini-3.8-flash` | 1,114,112 | 65,536 | low、medium、high |
| DeepSeek | `deepseek-flash`、`deepseek-v4-flash`、`deepseek-v4-pro` | 1,048,576 | 393,216 | none、low、high、max |
| Moonshot | `kimi-k3.1-pro` | 1,048,576 | 131,072 | low、high、max |
| 智谱 | `glm-5.4`、`glm-5.3-flash` | 1,000,000 | 131,072 | low、high、max |
| 阿里云 | `qwen4-max` | 800,000 | 131,072 | none、low、high、xhigh |
| MiniMax | `MiniMax-M4` | 1,000,000 | 128,000 | low、medium、high、xhigh、max |
| xAI | `grok-4.7` | 500,000 | 128,000 | low、medium、high、xhigh |

`claude-sonnet-5` 也认识，窗口是 1,000,000。除 `deepseek-v4-pro` 外都能看图。档位里有 `none` 的，可以关掉思考。有几个数字特意和厂商写的不同：

- 官方只写“1M”的，窗口按 1,000,000 写。
- Kimi 和 MiniMax 允许更长的回答，Grok 不设上限。其中 Kimi 的上限等于整个窗口，照抄就没有位置放对话了。这里写的是它们的默认值。
- Gemini 4 有一种专门的模式（long decode）能写得更长，Lattice 不用它。
- Google 给 `gemini-3.8-flash` 的输入和输出各定了上限，分别是 1,048,576 和 65,536。这里的窗口是两者之和。
- 通义的输出上限，开着思考时是 262,144，关掉时是 131,072。写小的那个，两种情况都适用。
- 通义走 Responses 格式时，输入超过窗口（1,000,000）的八成左右会被直接截掉，不报错。写成 800,000，Lattice 会在那之前先压缩对话。

这里的 OpenAI 模型只有在 Responses 格式下才能一边思考一边用工具，请选它，不要选 Chat。

### 输入很长时可能更贵

一次请求占满窗口的 85% 时，Lattice 才压缩对话。所以窗口越大，记得越多，每次请求也越贵。其中六个模型在输入很长时，整次请求按更高的价格算：

| 模型 | 输入超过 | 这次请求的价格 | 想在那之前压缩，窗口写成 |
|---|---|---|---|
| [`claude-haiku-5-5`](https://platform.claude.com/docs/en/about-claude/pricing#long-context-pricing) | 100,000 | 5 倍，缓存也算 | `117000` |
| [`gpt-6.3-astra`](https://developers.openai.com/api/docs/models/gpt-6.3-astra)、`gpt-6.2-sol`、`gpt-6.1-terra`、`gpt-6-luna` | 272,000 | 输入 2 倍，输出 1.5 倍 | `319000` |
| [`grok-4.7`](https://docs.grok.com/developers/models/grok-4.7) | 200,000 | 按更高的单价 | `235000` |

想早点压缩，就在 `~/.lattice/models.json` 自己的条目里写上小一点的数字，再重新启动 Lattice：

```json
"profile": {"contextWindow": 319000}
```

输出上限在调小后的窗口里放不下时，Lattice 改为最多要窗口的一半。偶尔仍会有一次请求超过加价线，因为 Lattice 看的是上一次请求的大小。

## 兼容边界

- 不把 OpenAI 的选填字段整包照搬。例如 Groq 不接受获取加密推理的 include 或提示缓存键。OpenRouter、方舟保留文档已确认的加密 include 和缓存键；百炼、GLM 不发送未经确认的加密 include。Kimi 保留已支持的网页搜索 include，只去掉加密推理这一项。
- MiniMax、Kimi 的 Responses 请求结构没有声明 `store`，所以运行时和连接测试都不发送它。回复示例里的 `store:false` **不等于数据保留承诺**。其他已配置的 Responses 路线仍显式请求 `store:false`。本地携带完整历史，也不证明服务端不保留数据。
- 思考控制取决于**入口和型号配置中的档位**。在 Lattice 有预设的多数服务上，型号没有档位列表时，所选的档位和关闭思考的要求都不会发出去：会提示一声，按服务默认行为处理，后台生成纪要时也可能继续思考。Anthropic 的 Messages、DeepSeek 的 Chat 和 Messages、OpenAI 的 Responses，以及 Lattice 不认识的入口，仍会收到所选的设置；走 Responses 格式时，关闭发的是 `none`。硅基流动 Messages 的 token 预算接口，不会被悄悄替换成不支持的 effort 字段，也不会凭空猜一个预算。自定义代理保持原有映射，需要另行验证。
- Responses 格式下，发给 OpenAI 的系统提示放在输入最前面的一条 `developer` 消息里。从 GPT-6.2 起，OpenAI [不缓存 `instructions` 这一栏](https://developers.openai.com/api/docs/guides/prompt-caching#how-prefix-matching-works)，每次请求都按全价收。别的地址上，型号名以 `gpt-` 开头的也这样发，前面带 `openai/` 之类的也算，`gpt-oss` 除外。OpenAI 自己的地址只用这种写法。中转用 400 或 422 拒收第一次请求时，Lattice 改用 `instructions` 重发，行得通就一直这样，到重启或换模型为止；每个对话和它的纪要各自试一次。有的中转会把这种拒绝报成服务端错误，所以新写法还没成功过时，遇到服务端错误后的重试里有一次用 `instructions`；连续两次都只有它能通，就一直用它。其他型号一律用 `instructions`：没有哪家的文档说这样的请求换过去有好处，而有的服务会[不报错就把这条消息丢掉](https://github.com/ollama/ollama/issues/18305)。中转给 OpenAI 的型号另起了名字的话，那里的系统提示不进缓存。新 Skill 或新工具会改动系统提示的，等到有一次请求完全没读到缓存才采用，因为改了以后整段对话要重新付费。测试用按文档行事的本地服务端覆盖了这些，没有用真实接口验证。
- `--max-tool-rounds` 的轮数用完以后，请求里工具照留，用 [`tool_choice: none`](https://platform.claude.com/docs/en/agents-and-tools/tool-use/define-tools#tool-choice-options) 让模型不能调用。去掉工具的话，Anthropic 和 OpenAI 这次请求完全读不到提示缓存，较新的 Claude 型号还会拒收前面的思考。Claude 这时能从缓存读到工具和系统提示，对话部分读不到。这样发的有：Anthropic、OpenAI、DeepSeek、阿里云、OpenRouter、xAI、Mistral（`api.mistral.ai`）、Groq，Moonshot 的 Chat 和 Messages，智谱的 Responses，Google 的 Interactions，以及别的地址上名字含 `claude-` 或以 `gpt-` 开头的型号（`gpt-oss` 除外）。Moonshot 的 Responses、智谱的 Chat，以及 Z.AI、MiniMax，文档里只有 `auto`；[Ollama](https://docs.ollama.com/api/openai-compatibility) 说不支持这一栏。它们和其余的服务，这一次请求不带工具。服务用 400、404 或 422 拒收时，Lattice 不带工具重发一次；OpenRouter、阿里云，以及只凭型号名认出来的中转，连续两次报服务端错误时，也这样做。下一次到上限时仍会先试这种写法。服务照样让模型调了工具的，那次调用不执行，不带工具再问一次；以后再到上限，都直接不带工具，到重启或换模型为止。这种情况会提示一句：模型在那之前写的字已经显示出来了，那次回答也要付费，但 Lattice 的用量里没有它。`none` 同时也不让 OpenAI 自己做网页搜索。测试用按文档行事的本地服务端覆盖了这些，没有用真实接口验证。
- 已识别的兼容 Responses 服务使用 Lattice 的普通文字纪要，不套用 Codex 专用的触发式原生压缩。支持 `/responses` 本身不证明支持该扩展。
- 新支持的兼容 Messages 入口会保留真实思考和签名，不凭空补一个空思考块。Responses 保留原始输出项用于回传，并把明文思考呈现出来，包括 GLM 使用单个对象表示内容的形式。这些本地性质不等于每家托管的每个型号都能接收所有历史项。
- 较新的 Claude 型号会[把思考和它前面的对话绑在一起](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks)，写过纪要、截短过工具结果、改过系统提示或工具以后，就拒收旧思考。Messages 路线遇到这种拒绝时，Lattice 会重发一次，不带过时的思考，提示一次，之后这个对话都这样发送。被拒的请求多花一次往返：通常对话本身一次，写纪要的调用一次，重启或换模型后再各有一次；代理不转发所用的设置时再多一次。型号看不到那些旧思考，可能会多想一些。测试用的是按官方文档规则写的本地服务器，没有用真实接口验证。
- 设了思考档位时，Lattice 写纪要的请求会要求[关闭思考](https://platform.claude.com/docs/en/build-with-claude/thinking/turn-off)；你自己关掉思考时，普通回复也一样。较新的 Claude 型号大多一直思考，会拒绝这种请求，上一条说的型号里只有 Haiku 5.5 接受。被拒后 Lattice 用 `low` 档重发，输出上限不到 8192 的提到 8192（思考也算在上限里），之后一直这样发送，到重启或换模型为止。如果是你自己关的思考，会提示一次。
- 在别处，“关闭思考”是型号档案里档位（`effort`）中的一档：列表里有 `none` 就发 `none`；没有就当作这个型号一直思考，改用最低的一档，如果是你自己关的思考，会提示一次。Responses 格式、Lattice 有预设的服务的 Chat 格式，以及阿里云、MiniMax、Moonshot、OpenRouter、火山方舟的 Messages 格式都是这样。你自己的条目给能关思考的型号列档位时，要把 `none` 写进去。DeepSeek 的 Chat 和 Messages 有单独的开关。走 Chat 格式时，关了思考而列表里没有 `none`，Lattice 对 OpenAI 不提思考，因为它在那里带工具时不接受别的档；Anthropic 在 Chat 格式里什么档都不接受。
- 纪要最多给 8192 个输出 token，因为思考也算在里面。Interactions 总是给这么多；其他格式不超过普通回复的上限，也不超过窗口的 15%，但至少给 1024。OpenAI 自己的 Responses 接口由它自己压缩。如果你设了 `LATTICE_THINKING=`，要求完全不提思考，写纪要时也不会提，默认思考很多的型号可能把这些空间用完。
- DeepSeek 把请求的输出上限和输入加在一起，超过窗口就拒绝；这是[用户报告的](https://github.com/can1357/oh-my-pi/issues/13135)，文档没有写。Chat 格式下遇到这种拒绝时，Lattice 把输出上限降到剩余空间的一半重发。之后每次请求都这样定上限，到重启或换模型为止；写过纪要以后，空间又变大。别的服务用同样的话拒绝时，也这样处理。
- 工具轮没有思考时，回传会带一个空的思考块，因为 DeepSeek 需要它。Claude 拒收没有签名的思考块。被拒后 Lattice 去掉这些块重发，之后一直这样发送。同一个对话里以前由别的服务产生、没有签名的思考，也会这样去掉。别的服务产生、带着签名的思考（例如 DeepSeek 的 Anthropic 格式入口）仍会发送，Claude 可能拒收，这时请新开对话。
- 上一次请求占满型号上下文窗口的 85% 时开始压缩。窗口大小取自型号档案或你的目录条目；两者都没有时，启动时按 100 万 token 算，中途换过去的沿用上一个型号的大小。想早点压缩，就在 `~/.lattice/models.json` 里把该条目的 `profile.contextWindow` 填小，下次用该条目启动时生效。用 `/model` 选过型号的对话，以及之前打开的支线对话，沿用原来的大小，要在里面换到别的型号再换回来才更新。Anthropic 格式把来自提示缓存的输入记在 `input_tokens` 之外，OpenAI 格式记在输入数之内；压缩判断和界面显示的数字都按这个区别计算。[Anthropic](https://platform.claude.com/docs/en/build-with-claude/prompt-caching#tracking-cache-performance)、[DeepSeek](https://api-docs.deepseek.com/guides/anthropic_api)、[MiniMax](https://platform.minimax.io/docs/api-reference/text-prompt-caching) 和[阿里云百炼](https://help.aliyun.com/zh/model-studio/anthropic-api-messages)的文档都写明它们的 Anthropic 格式入口是这样计数的，其他服务没有核对。
- Messages 路线上，Lattice 请服务把整段对话放进[提示缓存](https://platform.claude.com/docs/en/build-with-claude/prompt-caching)，不只是系统提示和工具。Anthropic 对请求从缓存读到的部分收输入价的十分之一或更少，对写进去的部分（也就是新内容）收 1.25 倍。缓存在最后一次用到它的请求开始 5 分钟后过期。超过这个时间，包括一次回复或一条命令就用了这么久，下一次请求会把整段对话重写一遍，比没有缓存贵四分之一；换思考档位或换型号后也一样。会改变系统提示或工具清单的新 Skill、新工具，要到上一次请求开始 5 分钟后才加进去，因为加进去以后整段对话要重新付费；DeepSeek 这类缓存留得更久的服务也按 5 分钟算。写纪要的请求不缓存对话。[DeepSeek](https://api-docs.deepseek.com/guides/anthropic_api) 和 [Kimi](https://platform.kimi.ai/docs/api/messages) 忽略这些标记，自己缓存；[阿里云](https://help.aliyun.com/zh/model-studio/anthropic-api-messages)按标记缓存。OpenRouter 上的 Gemini 型号不加标记，因为那里[每写一次都比输入价贵](https://openrouter.ai/docs/guides/best-practices/prompt-caching)。服务拒收标记时，Lattice 去掉标记重发一次，之后都不带。测试用的是按 Anthropic 文档规则写的本地服务器，没有用真实接口验证。

MiniMax Responses 文档还有一个明确缺口：输出思考使用 `content`，输入结构却描述 `summary`。Lattice 不把两者悄悄改写成同一种东西。其完整思考回传和准确的流式结束行为仍需真实端点验证；不能接受这一不确定性时，使用官方推荐的 Messages 路线。

## Google Interactions

Lattice 以无状态方式使用 Interactions API：每次请求都发送 `store: false` 和本地账本里的完整历史，不发送 `previous_interaction_id`，也不依赖 Google 保存的对话。请求发往 `{base}/interactions`，密钥放在 `x-goog-api-key` 请求头。预设基址是 `https://generativelanguage.googleapis.com/v1beta`。依据 2026-12-21 读的官方资料：[总览](https://aistudio.google.com/docs/interactions-overview)、[函数调用](https://aistudio.google.com/docs/function-calling)、[思考](https://aistudio.google.com/docs/thinking)、[流式](https://aistudio.google.com/docs/streaming)和[破坏性变更](https://aistudio.google.com/docs/interactions-breaking-changes-may-2026)（2026 年 5 月 `outputs` 改为 `steps`）。

- 步骤由 `step.start`、`step.delta`、`step.stop` 事件拼成。调用以 `interaction.completed` 中的状态结束；`failed`、`cancelled`、流内的 `error` 事件或提前断开的流都按失败处理，不当作部分结果。函数调用的参数要等这一步结束才解析，不是完整 JSON 对象的参数不会执行。
- 思考步骤连同签名一起保存，下一轮按原位置原样发回，这是思考文档对无状态用法的要求。可读的思考摘要通过 `thinking_summaries: "auto"` 请求。思考档位对应 `thinking_level`。Interactions 文档没有关闭思考的取值，要求关闭时使用型号配置中最低的档位，没有配置档位时采用服务默认，并给出提示。思考占用输出上限，所以这个格式写纪要时总是给 8192 个输出 token。
- 模型列表使用 Google 的 OpenAI 格式目录，用同一个密钥；因为 Interactions 的示例使用不带前缀的编号（例如 `gemini-3.8-flash`），列表里开头的 `models/` 会被去掉。该目录实际返回的编号形式没有用真实账号核对。自定义的 Interactions 地址需要手填模型。
- 工具截图作为内嵌 PNG 图片随函数结果发送。
- 不支持：Google 托管的工具（搜索、代码执行、网址上下文等）、图片或音频输出、Lattice 的原生压缩、后台模式和 Vertex AI 入口。已有对话切换到 Interactions 时，其他格式留下的思考没有 Google 签名，不会发回；Google 是否接受这样的历史工具调用，没有用真实账号验证。

## 订阅账号与验证

这些预设针对标准 API。聊天会员不等于 API 凭据。Kimi Code、百炼编程套餐、GLM 编程套餐和 MiniMax 订阅可能使用不同凭据、地址或允许的客户端。请按服务商当前说明使用**自定义配置**，不要猜域名、把密钥挪到另一套服务。

本地测试固定了各地区的格式和默认项、替代格式的 POST 路径；逐个选项在中英文向导中完成不发请求的保存；检查地区凭据隔离，并用合成回复跑带鉴权的 HTTP 工具往返。新增 Messages 测试检查各入口的请求头与签名回传；Responses 测试检查选填字段、明文思考、调用编号和工具返回。Interactions 测试检查密钥请求头、`store: false`、流式步骤拼装、带签名思考的回传、调用编号和函数结果，以及拒绝被截断的参数。既有 Chat 测试覆盖 [Gemini 签名](https://ai.google.dev/gemini-api/docs/generate-content/thought-signatures)、[OpenRouter 推理](https://openrouter.ai/docs/guides/best-practices/reasoning-tokens)、[Mistral 分块内容](https://docs.mistral.ai/studio/conversations/reasoning)、[Together 思考](https://docs.together.ai/docs/inference/chat/reasoning)和 [MiniMax 内联思考](https://platform.minimax.io/docs/api-reference/text-openai-api)。

合成回复只证明测试实际覆盖的行为。短连接测试不等于完整兼容性考试。#98 分别记录官方资料证据与本地验证，真实型号、真实账号的验收仍未完成。本页不意味着取得了凭据、发起付费请求、安装程序或发布版本。

参见[模型配置](model-configuration.zh-CN.md)和[首次使用](getting-started.zh-CN.md)。
