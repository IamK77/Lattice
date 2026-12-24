# 连接 MCP 服务

[文档导航](../README.zh-CN.md) · [English](mcp-servers.md) · [开始使用](getting-started.zh-CN.md) · [脚本和 CI](scripts-and-ci.zh-CN.md) · [故障排查](troubleshooting.zh-CN.md)

[Model Context Protocol](https://modelcontextprotocol.io)（MCP）让程序向助手提供工具，例如数据库、工单系统、搜索服务。Lattice 可以使用在你电脑上运行的 MCP 服务，也可以使用通过 HTTP 访问的服务。需要 v0.4.0 或更新的版本，见[安装](installation.zh-CN.md)。

## 连接之前

**HTTP 服务掌握在运营它的人手里。**模型发给它的内容对方全能看到，包括每次调用的参数，里面可能有你文件的片段。询问你的授权卡会完整显示这些参数。

**本地服务就是一个普通程序。**它用你的账号运行，能读写你能读写的所有文件，包括 `~/.lattice/models.json` 里的密钥。Lattice 不限制它。只连接信得过的服务，并写明软件包的确切版本，免得一次更新就悄悄换掉了程序。

**服务返回的是别人写的文字。**它可能想引导模型去做别的事。调用 MCP 服务会先问你，但 `Write`、`Edit` 和 `Fetch` 在终端界面里不问。模型读过你不掌控的服务返回的内容之后，留意它接着做了什么。

## 添加服务

```sh
lattice mcp add db --env 'DB_URL=${DB_URL}' -- npx -y @example/db-mcp@1.2.3
```

Lattice 先显示完整命令，问你要不要运行；再列出每个工具和服务自己写的说明，再问一次。你确认的内容会记录下来。两次确认都必须在真实终端里做，脚本和管道答不了。但你放行给模型的命令仍有可能自己开一个终端，看不懂的命令不要放行。

HTTP 服务不写命令，写地址和它要的请求头：

```sh
lattice mcp add github --url https://api.githubcopilot.com/mcp/ \
  --header 'Authorization: Bearer ${GITHUB_MCP_TOKEN}'
```

已经打开的对话不会变。请重新打开对话；用 `lattice serve` 的话也要重启它。

| 命令 | 作用 |
| --- | --- |
| `lattice mcp add 名字 -- 命令 …` | 显示、询问、启动服务读取工具、列出来、再询问，然后记录。`--env 名字=值` 可以写多次，`--cwd 目录` 指定工作目录 |
| `lattice mcp add 名字 --url 地址` | 同上，用于 HTTP 服务。`--header '名字: 值'` 可以写多次 |
| `lattice mcp check [名字]` | 重新连接，列出和你确认过的内容有什么不同 |
| `lattice mcp list` | 列出各个服务、能不能用、有几个工具 |
| `lattice mcp remove 名字` | 删掉一个服务 |

## 使用工具

工具的名字是 `mcp__<服务>__<工具>`。模型平时只看到名字，用到时再查详细说明，所以工具再多也不会让每次请求变长。

一次对话里第一次调用某个服务的工具时，才启动这个服务，对话结束时一起结束。启动 Lattice 不会启动任何服务，也不会连接任何服务。

**每次调用都会问你。**授权卡显示服务、工具和完整的参数。选“本对话都允许”，就不限参数地放行这个工具，直到它改了自己的说明。服务说某个工具只读时，卡片会告诉你；Lattice 核实不了，也不会因此放行。`/permission on` 会让当前窗口不再问这些问题，运行命令前的询问也一起停掉。

想让某个工具以后都不再问，把它写进 `allow`，见下文。

**工具变了就不调用。**服务启动时，Lattice 把它现在的工具和你确认过的作比较。名字、说明或参数有变化的工具会拒绝调用，你可以用 `lattice mcp check 名字` 查看变化。比较的只是工具怎么描述自己，看不出背后的程序是否做了别的事。

**服务没有回答时**，模型会被告知这次调用可能已经执行。Lattice 不会把一次调用发送两遍。

**很长的结果**存在这个对话里，模型拿到开头、结尾和全文的位置。文件也一样，一次回答最多留 8 张图片和 16 个其他文件。超过 16 MiB，或者单个数据超过 20 万个的回答会被拒绝。

## 配置文件

`~/.lattice/mcp.json` 的写法和其他程序通用：

```json
{
  "mcpServers": {
    "db": {
      "command": "npx",
      "args": ["-y", "@example/db-mcp@1.2.3"],
      "env": {"DB_URL": "${DB_URL}"},
      "allow": ["get_*"],
      "timeoutSeconds": 60
    },
    "github": {
      "type": "http",
      "url": "https://api.githubcopilot.com/mcp/",
      "headers": {"Authorization": "Bearer ${GITHUB_MCP_TOKEN}"}
    }
  }
}
```

| 字段 | 含义 |
| --- | --- |
| `command`、`args` | 程序和参数。中间不经过 shell |
| `env` | 传给服务的变量 |
| `cwd` | 从哪个目录启动。不写时用它自己的目录 `~/.lattice/mcp/<名字>`，这样项目里的文件不会影响它的启动。`"."` 是你启动 Lattice 时所在的目录 |
| `type` | HTTP 服务写 `"http"`。可以省略：有 `url` 的就是 HTTP 服务 |
| `url` | 服务的地址，以 `https://` 开头。只有本机上的服务（`localhost`、`127.0.0.1`、`[::1]`）可以用 `http://`。只能用 ASCII 字符，从浏览器里复制出来的就是这种写法 |
| `headers` | 每次请求都带上的请求头，例如令牌 |
| `allow` | 不用询问的工具，写服务里的原名，末尾可以用 `*` |
| `disabled` | `true` 表示保留配置但不使用 |
| `timeoutSeconds` | 一次调用最多等多久，不写是 120 |

改了 `command`、`args`、`env`、`cwd`、`url` 或 `headers` 之后，要先运行 `lattice mcp check 名字`，Lattice 才会再用这个服务。某一项写错，只停用那个服务，启动时会提示。整个文件不是合法 JSON 时，Lattice 不启动，并说明错在哪里。

`Write` 和 `Edit` 不会改 `mcp.json`，也不会改记录确认内容的 `mcp.lock.json`。`Run` 可以改，但会先问你。

项目里的 `.mcp.json` 不读：打开别人的仓库，不应该带进来要在你电脑上运行的命令。

### 密钥

写变量名，不要写密钥本身：`"API_KEY": "${API_KEY}"`。启动或连接服务时 Lattice 再填进去。`command`、`args`、`env`、`cwd` 和 `headers` 里都能这样写，`url` 里不行：地址常常会被沿途的程序记进日志，请求头很少。看起来像密钥的值，`lattice mcp add` 会提醒你。

- 令牌只发给 `url` 里的地址。服务让 Lattice 转去别的地址时，这次调用失败，并告诉你那个地址。如果还是同一个服务、只是路径不同，把 `url` 改成那个路径就行。
- 本地服务能拿到 `HOME`、`LOGNAME`、`PATH`、`SHELL`、`TERM`、`USER`，以及 `env` 里写的变量，拿不到你环境里的其他变量。需要代理时加上 `"HTTPS_PROXY": "${HTTPS_PROXY}"`。
- Lattice 用来存模型密钥的变量不能引用。服务确实要用那个密钥时，换一个变量名存放。
- 服务返回的内容里如果出现你引用的变量的值，记录和发给模型之前会换成 `[redacted]`。工具说明里带有这种值的，不提供那个工具。不足 6 个字符的值、服务换了编码的值认不出来。

## 在脚本里使用

`lattice -p` 默认不提供 MCP 工具。要用某个工具，两边都要放开：`mcp.json` 的 `allow` 和命令行。

```sh
lattice -p "今天来了多少订单？" --allow tool:mcp__db__get_orders
```

## 还不支持

只能用网页登录（OAuth）的服务、已弃用的 `sse` 传输、服务的资源和提示词、会反过来提问的服务，以及专家使用 MCP 工具。使用自己的整套装配（`LATTICE_ASSEMBLY`）时不启用 MCP 服务，因为让它们先询问的规则属于标准装配。
