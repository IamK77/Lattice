# Model providers in setup

[Documentation](../README.md) · [简体中文](model-providers.zh-CN.md)

Setup offers connection presets, not accounts or a bundled model catalog. Choose a provider and the service/region belonging to your API account. **Edit connection** lets you choose another supported format and edit its address. Switching formats follows the matching preset address unless you have entered a custom address; a custom address is preserved. Switching service or region clears credentials and dependent model information. There is no automatic provider or regional fallback.

## Formats and defaults

**Chat** means OpenAI Chat Completions, **Messages** means Anthropic Messages, **Responses** means OpenAI Responses, and **Interactions** means the Google Interactions API. A shared format name does not imply identical authentication, optional parameters or billing. The first format below is the **Lattice default for a new entry**, not a claim that every provider recommends it. Existing saved entries are not migrated.

The matrix records the official-documentation audit in #98, following #95. **No live-account or paid inference verification was performed.** “Only confirmed format” means only among Lattice's adapters, not that the provider has no other API. The Google Interactions row was added later in its own audit, described below.

| Provider | Service / region | Formats offered, default first | Default rationale and official sources |
|---|---|---|---|
| OpenAI | Standard API | **Responses**, Chat | [Official migration recommendation](https://developers.openai.com/api/docs/guides/migrate-to-responses) |
| Anthropic | Standard API | **Messages**, Chat | Native API; the [Chat compatibility guide](https://platform.claude.com/docs/en/api/openai-sdk) recommends native integration for production and documents limitations |
| DeepSeek | Standard API | **Chat**, Messages, Responses | Lattice retains its existing default; [Messages](https://api-docs.deepseek.com/guides/anthropic_api/) and [Responses](https://api-docs.deepseek.com/guides/responses_api/) are alternatives, not evidence of an overall recommended default |
| Alibaba Cloud Model Studio / Qwen | Beijing, Singapore, Virginia | **Chat**, Messages, Responses | Lattice retains Chat. [Addresses](https://www.alibabacloud.com/help/en/model-studio/base-url), [Messages](https://www.alibabacloud.com/help/en/model-studio/anthropic-api-messages), [Responses](https://www.alibabacloud.com/help/en/model-studio/qwen-api-via-openai-responses) |
| Moonshot / Kimi | China, global | **Chat**, Messages, Responses | Lattice retains Chat; the official overviews list the alternatives without an overall preference: [China](https://platform.kimi.com/docs/api/overview), [global](https://platform.kimi.ai/docs/api/overview) |
| Zhipu / Z.AI / GLM | BigModel China; Z.AI global | China: **Chat**, Responses; global: **Chat** | Chat remains the standard-account default. [China Responses](https://docs.bigmodel.cn/cn/guide/develop/responses/introduction), [account-dependent Messages billing](https://zcode.z.ai/en/docs/configuration); see restrictions below |
| MiniMax | China, global | **Messages**, Chat, Responses | [Official Messages recommendation](https://platform.minimax.io/docs/guides/text-generation); [China Messages](https://platform.minimax.cn/docs/api-reference/text-anthropic-api), [Responses](https://platform.minimax.io/docs/api-reference/responses-create) |
| Volcengine Ark | Beijing standard API | **Responses**, Chat, Messages | [Official Responses recommendation](https://docs.volcengine.com/docs/ark/responses-api-text-generation?lang=zh); [Messages](https://docs.volcengine.com/docs/ark/messages-api?lang=zh), [Responses request types](https://github.com/volcengine/ark-runtime-python/tree/main/src/arkruntime/types/responses) |
| SiliconFlow | China, global | **Chat**, Messages | [Official Chat recommendation and regional equivalents](https://github.com/siliconflow/siliconflow-open-source-tasks); [Messages](https://docs.siliconflow.cn/docs/api/messages-post) |
| OpenRouter | Standard API | **Chat**, Messages, Responses | Lattice retains Chat; [Messages reference](https://openrouter.ai/docs/api/api-reference/anthropic-messages/create-a-message), [Responses reference](https://openrouter.ai/docs/api/api-reference/responses/create-a-response) do not establish an overall preferred format |
| xAI | Global; US regional | Global: **Responses**, Chat; US: **Responses** | [Official Responses recommendation](https://docs.x.ai/developers/model-capabilities/text/comparison), [regions](https://docs.x.ai/developers/advanced-api-usage/regions); deprecated Messages is not offered, and US Chat was not independently confirmed |
| Google Gemini | Developer API | **Interactions**, Chat | [Google recommends Interactions for new projects](https://aistudio.google.com/docs/interactions-overview); the [Chat compatibility route](https://ai.google.dev/gemini-api/docs/openai) remains available |
| Mistral | Standard, EU, US regional | **Chat** | Only confirmed format among these adapters; [regions](https://docs.mistral.ai/inference/regional-inference). Mistral Conversations is not OpenAI Responses |
| Groq | Standard API | **Chat**, Responses | Lattice retains Chat; [Responses is documented as beta](https://console.groq.com/docs/responses-api) |
| Together AI | Standard API | **Chat** | [Only confirmed format among these adapters](https://docs.together.ai/docs/inference/openai-compatibility) |

Qwen presets retain the documented shared `dashscope` addresses. Alibaba recommends workspace-specific domains for production; enter your workspace's documented address in **Edit connection**, rather than guessing a workspace ID. Regional keys and models remain separate.

GLM Messages is deliberately **not a general standard-account preset**. Its `/api/anthropic` route has coding-plan/allowlist and historical-account billing restrictions, even after a plan expires. Use the provider's account-specific instructions with Custom configuration. China Responses uses `/api/v1`, not the Chat `/api/paas/v4` base. A corresponding global Responses endpoint was not confirmed and is not inferred.

## Addresses, authentication and model lists

The review displays the exact base before saving or testing. Choosing another format changes more than its label: for example, MiniMax and Kimi Messages use `/anthropic`, Qwen uses `/apps/anthropic`, Ark uses `/api/compatible`, and OpenRouter uses `/api`. The adapter appends `/v1/messages`. SiliconFlow Messages starts from the host root, not a base already ending in `/v1`.

Known MiniMax, Kimi, SiliconFlow and OpenRouter Messages routes use Bearer authentication; Qwen and Ark use `x-api-key`. Native Anthropic and the existing DeepSeek Messages route keep their `x-api-key` behavior. Setup's probe and runtime share this choice. Chat and Responses use Bearer authentication. A catalog request follows its own documented route and authentication, not a path guessed from the generation format: Anthropic's Chat option still uses the native paginated model catalog.

Model discovery remains an explicit action. OpenAI, Anthropic, DeepSeek, Gemini, Kimi, MiniMax, SiliconFlow, OpenRouter, xAI, Mistral, Groq and Together offer integrated list requests; manual entry is always available. MiniMax uses its documented [OpenAI-format catalog](https://platform.minimax.io/docs/api-reference/models/openai/list-models). Qwen, GLM and Ark remain manual because no suitable listing route has been integrated and verified. Together's top-level array is handled separately from the common `data` array. A listed model does not establish image, tool or thinking capabilities.

## Models that Lattice knows

For these models Lattice brings the limits, image input and thinking levels. Setup fills them in, and an entry written by hand gets them by its `model`. What your entry says itself comes first. The numbers are from the providers' documentation of 2026-12-23; each file in [`profiles/`](../../profiles) names its pages. No request was sent to a real service for this.

| Provider | Models | Window | Output | Thinking levels |
|---|---|---|---|---|
| Anthropic | `claude-fable-5-2`, `claude-opus-5-6`, `claude-sonnet-5-6`, `claude-haiku-5-5`, `claude-opus-5-5`, `claude-sonnet-5-5` | 1,000,000 | 128,000 | low, medium, high, xhigh, max |
| OpenAI | `gpt-6.3-astra`, `gpt-6.2-sol` | 1,050,000 | 128,000 | low, medium, high, xhigh, max |
| OpenAI | `gpt-6.1-terra`, `gpt-6-luna` | 1,050,000 | 128,000 | none, low, medium, high, xhigh, max |
| Google | `gemini-4-neon` | 1,048,576 | 65,536 | low, medium, high, xhigh |
| Google | `gemini-4-carbon` | 1,048,576 | 65,536 | low, medium, high |
| Google | `gemini-3.8-flash` | 1,114,112 | 65,536 | low, medium, high |
| DeepSeek | `deepseek-flash`, `deepseek-v4-flash`, `deepseek-v4-pro` | 1,048,576 | 393,216 | none, low, high, max |
| Moonshot | `kimi-k3.1-pro` | 1,048,576 | 131,072 | low, high, max |
| Z.AI | `glm-5.4`, `glm-5.3-flash` | 1,000,000 | 131,072 | low, high, max |
| Alibaba Cloud | `qwen4-max` | 800,000 | 131,072 | none, low, high, xhigh |
| MiniMax | `MiniMax-M4` | 1,000,000 | 128,000 | low, medium, high, xhigh, max |
| xAI | `grok-4.7` | 500,000 | 128,000 | low, medium, high, xhigh |

`claude-sonnet-5` is known too, with a window of 1,000,000. All of them take images except `deepseek-v4-pro`. With `none` among the levels, thinking can be turned off. Some numbers differ from the provider's, on purpose:

- Where a page says only "1M", the window is 1,000,000.
- Kimi and MiniMax allow a longer reply, and Grok sets no limit. Kimi's could take the whole window and leave no room for the conversation. The numbers here are the ones these services use by default.
- Gemini 4 can write more in a mode of its own ("long decode"), which Lattice does not use.
- Google gives `gemini-3.8-flash` separate limits for input and output, 1,048,576 and 65,536. The window here is their sum.
- Qwen's output limit is 262,144 with thinking and 131,072 without. The smaller one fits both.
- Qwen in the Responses format cuts input beyond about 80% of its window of 1,000,000 without an error. With 800,000, Lattice compacts the conversation before that.

OpenAI's models here take tools together with thinking in the Responses format only, so use that one and not Chat.

### Long input can cost more

Lattice compacts a conversation when a request fills 85% of the window, so a large window keeps more and makes each request more expensive. Six of these models charge a higher price for the whole request when its input is long:

| Models | Above | Price of the request | Window that compacts before that |
|---|---|---|---|
| [`claude-haiku-5-5`](https://platform.claude.com/docs/en/about-claude/pricing#long-context-pricing) | 100,000 | 5 times, also for the cache | `117000` |
| [`gpt-6.3-astra`](https://developers.openai.com/api/docs/models/gpt-6.3-astra), `gpt-6.2-sol`, `gpt-6.1-terra`, `gpt-6-luna` | 272,000 | 2 times for input, 1.5 times for output | `319000` |
| [`grok-4.7`](https://docs.grok.com/developers/models/grok-4.7) | 200,000 | a higher rate | `235000` |

To compact earlier, put the smaller number into your entry in `~/.lattice/models.json` and start Lattice again:

```json
"profile": {"contextWindow": 319000}
```

If the output limit does not fit into the smaller window, Lattice asks for half of the window instead. One request can still go over the price limit, because Lattice looks at the size of the last one.

## Compatibility limits

- Optional OpenAI fields are not inherited indiscriminately. For example, Groq does not accept the encrypted-reasoning include or prompt cache key. OpenRouter and Ark retain their documented encrypted include and cache key; Qwen and GLM do not receive an unverified encrypted include. Kimi keeps supported web-search includes while omitting the encrypted-reasoning include.
- MiniMax and Kimi's Responses request schemas do not declare `store`, so both runtime and the connection probe omit it. A response example containing `store:false` is **not a retention guarantee**. Other configured Responses routes retain the explicit `store:false` request. Carrying full local history does not establish a provider's data-retention policy.
- Thinking controls depend on the endpoint **and the model's configured effort levels**. At most services that Lattice has a preset for, a model without a list of levels gets neither a level nor a disable request: a notice says so, the service default is used, and thinking may remain enabled during summarization too. Anthropic in Messages, DeepSeek in Chat and Messages, OpenAI in Responses, and endpoints that Lattice does not know do get what was chosen. In the Responses format, off is `none`. SiliconFlow Messages' token-budget interface is not silently replaced with an unsupported effort field or an invented token budget. Custom gateways retain their existing mapping and require their own check.
- Known compatible Responses services use Lattice's ordinary text summarization, not the separate Codex trigger-compaction protocol. Supporting `/responses` alone does not prove support for that compaction extension.
- Messages keeps actual thinking and signatures through tool history without inventing empty thinking blocks for the newly supported compatible endpoints. Responses retains original output items for replay and exposes plaintext reasoning, including GLM's single-object content shape. These local properties do not prove that every hosted model accepts every historical item.
- Newer Claude models [tie thinking to the conversation before it](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks) and refuse it after a summary, a shortened tool result, or a change to the system prompt or tools. When that happens on a Messages route, Lattice sends the request again so that the outdated thinking is left out, shows one notice, and continues the conversation the same way. The refused request costs a round trip: usually one for the conversation and one for the calls that write its summaries, and again after a restart or a model change. A gateway that does not pass on the setting this uses costs one more. The model then works without that earlier thinking and may think more. Tests cover this with a local server that follows the documentation, not with the real API.
- With a thinking level set, Lattice asks for summaries with [thinking off](https://platform.claude.com/docs/en/build-with-claude/thinking/turn-off), and for replies too if you turn thinking off yourself. Most newer Claude models always think and refuse that; of the models above, only Haiku 5.5 accepts it. Lattice then sends the request again at `low` effort, raises an output limit below 8192 tokens to that, since thinking counts toward it, and goes on that way until it restarts or the model changes. A notice appears if you turned thinking off yourself.
- Elsewhere, thinking off is one of the levels in the model's profile (`effort`): `none` if the list has it, and otherwise the lowest level, because the model is taken to think always. If you turned thinking off yourself, a notice says so. This goes for the Responses format, for Chat at the services that Lattice has a preset for, and for Messages at Alibaba Cloud, MiniMax, Moonshot, OpenRouter and Volcengine Ark. If your own entry lists the levels of a model that can stop thinking, put `none` among them. DeepSeek has a switch of its own in Chat and Messages. With thinking off and no `none` in the list, Lattice says nothing about thinking to OpenAI in Chat, which takes no other level together with tools there. Anthropic takes no level in Chat at all.
- A summary may have up to 8192 output tokens, because thinking counts toward them. Interactions always gets that many. In the other formats it is no more than a reply may have and no more than 15% of the window, but at least 1024. OpenAI's own Responses endpoint compacts by itself. If you set `LATTICE_THINKING=` to send nothing about thinking, nothing is said for a summary either, and a model that thinks a lot by default can use up this room.
- DeepSeek adds the output limit of a request to its input and refuses the request when both do not fit into the window, as [users report](https://github.com/can1357/oh-my-pi/issues/13135); the documentation does not say so. In the Chat format, Lattice then sends the request again with an output limit of half the room that is left. From then on, until it restarts or the model changes, it sets the limit for each request in this way, and after a summary there is more room again. Other services that refuse in the same words are treated the same.
- A tool turn without thinking goes back with an empty thinking block, because DeepSeek needs one. Claude refuses a thinking block that has no signature. Lattice then sends the request again without such blocks and goes on that way. This also leaves out thinking that another service recorded earlier in the conversation without a signature. Thinking with a signature from another service, such as DeepSeek through its Anthropic format, is still sent, and Claude may refuse it; start a new conversation then.
- Compaction starts when the last request filled 85% of the model's context window. Lattice takes the size from the profile of the model or from your catalog entry. Without either, it assumes 1M tokens when it starts, and keeps the size of the previous model after a change. To compact earlier, put a smaller number in `profile.contextWindow` of the entry in `~/.lattice/models.json`; it counts from the next start with that entry. A conversation in which you chose the model with `/model`, and a side conversation opened earlier, keep the size they had until you change to another model and back there. The Anthropic format counts input from the prompt cache beside `input_tokens`, the OpenAI formats within it; Lattice takes both into account, here and in the numbers it shows. [Anthropic](https://platform.claude.com/docs/en/build-with-claude/prompt-caching#tracking-cache-performance), [DeepSeek](https://api-docs.deepseek.com/guides/anthropic_api), [MiniMax](https://platform.minimax.io/docs/api-reference/text-prompt-caching) and [Alibaba Cloud](https://help.aliyun.com/zh/model-studio/anthropic-api-messages) document it this way for their Anthropic-format endpoints. The other services have not been checked.
- On a Messages route, Lattice asks the service to keep the conversation in its [prompt cache](https://platform.claude.com/docs/en/build-with-claude/prompt-caching), not only the system prompt and the tools. Anthropic charges a tenth of the input price or less for what a request reads there, and 1.25 times the price for what it writes, which is the part that is new. An entry lives for 5 minutes after the start of the last request that used it. When more time has passed, also because a reply or a command took that long, the next request writes the whole conversation again, for a quarter more than without a cache. So does a request after a change of the thinking level or the model. A new skill or tool that would change the system prompt or the tool list waits until 5 minutes after the last request, because the whole conversation is paid for again after that; services that keep their cache longer, such as DeepSeek, are treated the same. A request for a summary uses no cache for the conversation. [DeepSeek](https://api-docs.deepseek.com/guides/anthropic_api) and [Kimi](https://platform.kimi.ai/docs/api/messages) ignore the markers for this and cache by themselves; [Alibaba Cloud](https://help.aliyun.com/zh/model-studio/anthropic-api-messages) follows them. Gemini models through OpenRouter get none, because [each entry there costs more than the input](https://openrouter.ai/docs/guides/best-practices/prompt-caching). If a service refuses the markers, Lattice sends the request again without them and goes on that way. Tests cover this with a local server that follows Anthropic's documentation, not with a real API.

MiniMax's Responses documentation leaves a specific gap: its reasoning output uses `content`, while its input schema describes `summary`. Lattice does not silently rewrite one into the other. Its complete reasoning round trip and exact SSE terminal behavior still require live verification; use the recommended Messages route when that uncertainty is unacceptable.

## Google Interactions

Lattice uses the Interactions API statelessly. Every request sends `store: false` and the complete history from the local ledger; it never sends `previous_interaction_id` or relies on interactions stored by Google. Requests go to `{base}/interactions` with the key in the `x-goog-api-key` header. The preset base is `https://generativelanguage.googleapis.com/v1beta`. Sources: the [overview](https://aistudio.google.com/docs/interactions-overview), [function calling](https://aistudio.google.com/docs/function-calling), [thinking](https://aistudio.google.com/docs/thinking), [streaming](https://aistudio.google.com/docs/streaming) and [breaking changes](https://aistudio.google.com/docs/interactions-breaking-changes-may-2026) pages, read on 2026-12-21 after the May 2026 change that replaced `outputs` with `steps`.

- Steps are assembled from `step.start`, `step.delta` and `step.stop` events. A call ends on the status in `interaction.completed`; `failed`, `cancelled`, an in-stream `error` event, or a stream that ends early is reported as a failure, never as a partial result. Function-call arguments are parsed only after their step stops, and arguments that are not a complete JSON object never execute.
- Thought steps are kept with their signatures and resent unchanged in their original position, as the thinking documentation requires for stateless use. Readable thought summaries are requested with `thinking_summaries: "auto"`. Thinking levels map to `thinking_level`. Interactions documents no value that disables thinking, so a request to turn it off uses the model's lowest configured level, or the service default when none is configured, and produces a notice. Thinking counts against the output limit, so a summary on this format always gets 8192 output tokens.
- Model discovery uses Google's OpenAI-format model list with the same key, and removes a leading `models/` because the Interactions examples use bare identifiers such as `gemini-3.8-flash`. The exact form the list returns was not checked against a live account. Custom Interactions addresses use manual model entry.
- Tool screenshots are sent with the function result as inline PNG images.
- Not supported: Google-hosted tools (search, code execution, URL context and others), image or audio output, Lattice's native compaction, background mode and Vertex AI endpoints. When an existing conversation switches to Interactions, reasoning from another format has no Google signature and is not resent; whether Google accepts such earlier tool calls has not been verified with a live account.

## Subscription accounts and verification

These presets target standard API access. A chat subscription is not an API credential. Kimi Code, Alibaba coding plans, GLM coding plans and MiniMax subscriptions can use different credentials, endpoints or permitted clients. Follow the provider's current instructions using **Custom configuration**; do not move a key between services by guessing a hostname.

Local tests pin the per-region protocol/default matrix and alternate POST paths, save every offered route in both languages without requests, isolate regional credentials, and exercise synthetic authenticated HTTP tool round trips. New Messages fixtures check endpoint-specific headers and signature replay; Responses fixtures check optional fields, plaintext reasoning, call IDs and returned tool results. Interactions fixtures check the key header, `store: false`, streamed step assembly, signed thought replay, call IDs and function results, and refusal of truncated arguments. Earlier Chat fixtures cover [Gemini signatures](https://ai.google.dev/gemini-api/docs/generate-content/thought-signatures), [OpenRouter reasoning](https://openrouter.ai/docs/guides/best-practices/reasoning-tokens), [Mistral typed content](https://docs.mistral.ai/studio/conversations/reasoning), [Together reasoning](https://docs.together.ai/docs/inference/chat/reasoning) and [MiniMax inline thinking](https://platform.minimax.io/docs/api-reference/text-openai-api).

Synthetic replies prove only the behavior exercised by those fixtures. A short connection test is not a full compatibility exam. Issue #98 records documentation evidence and local validation separately; live model/account acceptance remains outstanding. No credential acquisition, paid request, installation or release is implied.

See [model configuration](model-configuration.md) and [first use](getting-started.md).
