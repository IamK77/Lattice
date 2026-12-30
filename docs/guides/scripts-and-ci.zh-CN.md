# 在脚本和 CI 里使用 Lattice

[文档导航](../README.zh-CN.md) · [English](scripts-and-ci.md) · [开始使用](getting-started.zh-CN.md) · [故障排查](troubleshooting.zh-CN.md)

`lattice -p` 不开终端界面，做一件事，打印回答，然后退出。需要 v0.4.0 或更新的版本，见[安装](installation.zh-CN.md)。

```sh
lattice -p "这个项目的测试怎么跑？"
git diff main | lattice -p "找出这次改动里的错误"
lattice -p "修好 lint 报错" --allow write --allow 'run:cargo clippy' --output json
```

模型、密钥和偏好与终端界面共用。在 CI 里设置 `LATTICE_ADAPTER`、`LATTICE_MODEL`、`LATTICE_BASE_URL` 和 `LATTICE_API_KEY_ENV`，见[模型配置](model-configuration.zh-CN.md)。

## 交代任务

| 写法 | 任务内容 |
| --- | --- |
| `lattice -p "任务"` | 这段文字 |
| `… \| lattice -p "任务"` | 这段文字，后面接上管道传进来的内容，用 `<stdin>` 和 `</stdin>` 标出 |
| `… \| lattice --output json -p` | 管道传进来的内容。不带文字的 `-p` 放在最后 |
| `lattice -p="$TITLE"` | 来自别处的文字 |

不是自己写的文字，例如 PR 标题，用带 `=` 的写法。`-p` 加空格后面如果是以 `-` 开头的文字，会直接报错，因为它可能是 `--allow=run` 这样的选项。

管道内容须是 UTF-8，最多 4 MiB。如果启动 Lattice 的程序一直不关闭它的输入，Lattice 会等到输入结束，并在三秒后提示。这种情况用 `</dev/null` 启动。

## 决定它能做什么

运行期间没有人能回答问题。命令行放开的就做，其余立即拒绝。

| 选项 | 模型还能 | 恶意输入最多能做到什么 |
| --- | --- | --- |
| 不写 | 读取和搜索当前目录 | 把这个目录里的任何内容写进回答，包括 `.env` 文件和 `.git/config` 里的令牌。输出会公开时，例如进入 CI 日志，先确认目录里没有这类文件 |
| `--allow network` | 抓取公网网页、搜索网页 | 把上面那些内容发到任意公网地址 |
| `--allow write` | 在这里新建和修改文件，`.git` 除外 | 改动后续步骤会编译或运行的代码，等于能运行命令 |
| `--allow 'run:cargo test'` | 运行以这几个词开头的命令 | 这些命令能被引导去做的任何事。和 `--allow write` 一起用时接近 `--allow run`，因为命令会运行模型能改的代码 |
| `--allow run` | 运行任何命令 | 你的账号能做的一切，上面的限制不再成立 |

恶意输入可以是仓库里的文件、网页，或者你用管道传进来的文字。管道内容两边的标记只是告诉模型这是资料、不是指令，挡不住误导。这里没有沙箱：处理不信任的代码时，请用容器，或者没有密钥的账号。

`--allow tool:mcp__<服务>__<工具>` 放开 [MCP 服务](mcp-servers.zh-CN.md)的一个工具，那个服务的配置里也要允许它。服务用你的账号运行，它能做到什么由它自己决定。

关于命令：

- `run:` 可以写多次。带重定向、变量、通配符或命令替换的命令整条拒绝。`a && b`、`a | b` 里的每条命令都要放开。
- 选词要小心：`run:bash`、`run:env`、`run:python3` 等于放开任何程序。
- 命令从当前目录或它的子目录启动，标准输入为空，拿不到 Lattice 自己用的密钥。`LATTICE_PASS_KEYS` 可以点名放行。
- 命令运行多久就等多久。它用 `&` 留下的进程在运行结束时停掉。

规则和技能与终端界面一样生效。`--ignore-project` 不读项目里的，你给自己装的技能照用。专家、浏览器、桌面控制、定时、监听、已安装的部件和自己的整套装配，在这里都不可用。

工作目录就是启动 Lattice 时所在的目录。如果 `LATTICE_WORKSPACE` 指向别的目录，`-p` 不会启动。

## 读取结果

标准输出只有结果。提示和错误写到标准错误；每次拒绝也在那里记一行，但不写这次调用的内容。

| `--output` | 标准输出 |
| --- | --- |
| `text`（默认） | 回答。没有完整回答时为空 |
| `json` | 一个对象：结局、回答、用量、对话名字，以及被拒绝的操作 |
| `events` | 运行时每行一个 JSON 对象：`event` 是账本里的一条事件，`delta` 是模型正在写的一段文字，最后一行是 `result` |

结果的格式见 [`schemas/print_result.json`](../../schemas/print_result.json)。事件里有工具读到的全部内容，不要写进公开日志。

| 退出码 | 含义 |
| --- | --- |
| 0 | 模型给出了完整的回答 |
| 1 | 没有完整的回答：模型服务报错、没有表明回答已经写完，或者 Lattice 的某个部件失败。具体看 `outcome` 和 `error` |
| 2 | 没有启动：选项写错、没有任务、没有模型或密钥，或者对话不存在、正被占用 |
| 130、143 | 被 Ctrl-C 或 SIGTERM 停止。其他信号是 128 加信号编号 |

**退出码 0 不代表任务做成了。**模型可能回答说做不到。操作被拒绝也不改变退出码，因为模型常常会换个办法做成。在意的话，检查 `denied`：

```sh
lattice -p "修好 lint 报错" --allow write --allow 'run:cargo clippy' --output json > result.json
jq -e '.denied == []' result.json && cargo clippy -- -D warnings
```

整次运行没有时限。单次模型调用有，通常是 10 分钟，超过就以退出码 1 结束。要自己定时限，用 `timeout 20m lattice -p …` 或者 CI 自己的时限。到时间后 Lattice 会停掉它启动的命令再退出，通常不到一秒，最多约 15 秒。隔一秒以上再来一次信号会立即退出，可能留下还在运行的命令。

`--max-tool-rounds N` 限制工作量：调用 N 轮工具后，模型不能再调用工具，必须给出回答。如果它还继续调用，这次运行以退出码 1 结束。

## 接着一次对话

每次运行都记录在 `~/.lattice/ledgers`，和终端界面里的对话一样。

```sh
lattice -p "找出测试失败的原因" --output json > first.json
lattice -p "现在修好它" --resume "$(jq -r .conversation first.json)" --allow write
```

- `--resume 名字` 可以接着同一个目录里开始的任何对话；`lattice --resume 名字` 可以在终端界面里打开脚本跑的对话。
- `lattice -p … -c` 接着 `-p` 在这里跑的最近一次；`lattice -c` 接着终端界面里的最近一次。
- 你在终端界面里为某次对话放开的权限，在这里不算数，也不会被改动。
- 对话太长时会自动压缩。压缩失败后，再说什么都没有回答，而 `/compact` 只在终端界面里有。所以每次运行接着这样的对话时，会先重试一次压缩，再开始任务。还是失败，就以退出码 1 结束，原因写在 `error` 里；这时可以在终端界面里打开它，换一个上下文窗口更大的模型。

不想在机器上留下记录时，把 `HOME` 指到临时目录。这样就读不到已保存的模型配置，要用上面的环境变量指定模型。
