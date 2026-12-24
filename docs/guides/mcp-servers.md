# Connect MCP servers

[Documentation](../README.md) · [中文](mcp-servers.zh-CN.md) · [Getting started](getting-started.md) · [Scripts and CI](scripts-and-ci.md) · [Troubleshooting](troubleshooting.md)

The [Model Context Protocol](https://modelcontextprotocol.io) (MCP) lets programs offer tools to an assistant: a database, an issue tracker, a search service. Lattice can use the tools of servers that run on your machine, and of servers that are reached over HTTP. This needs v0.4.0 or newer; see [Installation](installation.md).

## Before you connect one

**A server over HTTP belongs to whoever runs it.** They get everything that the model sends it: the arguments of every call, which can hold parts of your files. The card that asks you shows them in full.

**A local server is an ordinary program.** It runs with your account and can read and change every file that you can, including the keys in `~/.lattice/models.json`. Lattice does not confine it. Connect servers that you trust, and name an exact version of the package, so that an update does not replace the program without your knowledge.

**What a server returns is somebody else's text.** It may try to talk the model into something. Calls to MCP servers ask you first. `Write`, `Edit` and `Fetch` do not ask in the terminal, so look at what the model does after it has read something from a server that you do not control.

## Add a server

```sh
lattice mcp add db --env 'DB_URL=${DB_URL}' -- npx -y @example/db-mcp@1.2.3
```

Lattice shows the whole command and asks whether to run it. Then it shows every tool with the description that the server gives, and asks again. What you confirm is recorded. Both questions need a real terminal, so a script or a pipe cannot answer them. A command that you let the model run could still open a terminal of its own: do not allow one that you do not understand.

For a server over HTTP, give the address and the headers it wants instead of a command:

```sh
lattice mcp add github --url https://api.githubcopilot.com/mcp/ \
  --header 'Authorization: Bearer ${GITHUB_MCP_TOKEN}'
```

Open conversations do not notice. Open them again, and restart `lattice serve` if you use it.

| Command | What it does |
| --- | --- |
| `lattice mcp add NAME -- COMMAND …` | Show, ask, start the server to read its tools, show them, ask, and record. `--env NAME=VALUE` can be repeated; `--cwd DIR` sets the working directory. |
| `lattice mcp add NAME --url ADDRESS` | The same for a server over HTTP. `--header 'NAME: VALUE'` can be repeated. |
| `lattice mcp check [NAME]` | Connect again and show what is different from what you confirmed. |
| `lattice mcp list` | Show the servers, whether they can be used, and how many tools they have. |
| `lattice mcp remove NAME` | Forget a server. |

## Use its tools

A tool is called `mcp__<server>__<tool>`. The model sees the names and looks up the rest when it needs a tool, so many tools do not make every request longer.

A server is started when one of its tools is first called in a conversation, and ends with the conversation. Starting Lattice starts no server and connects to none.

**Every call asks.** The card shows the server, the tool, and all of the arguments. "This conversation" allows the tool with any arguments until it describes itself differently. If the server says that a tool only reads, the card tells you so; Lattice cannot check that, and it does not count. `/permission on` stops all of these questions in your window, also those about commands.

To stop being asked about a tool for good, name it in `allow`, see below.

**A tool that changes is not called.** When a server starts, Lattice compares its tools with what you confirmed. If the name, the description, or the parameters of a tool are different, the call is refused, and you can look at the changes with `lattice mcp check NAME`. This compares what a tool says about itself. It cannot tell whether the program behind it does something else now.

**If a server does not answer**, the model is told that the call may have been carried out. Lattice never sends a call twice.

**Long results** are stored with the conversation, and the model gets the beginning, the end, and the place of the whole text. The same goes for files; of one answer, 8 pictures and 16 other files are kept. An answer over 16 MiB, or with more than 200,000 single values, is refused.

## The configuration file

`~/.lattice/mcp.json` has the form that other programs use, too:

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

| Field | Meaning |
| --- | --- |
| `command`, `args` | The program and its arguments. There is no shell in between. |
| `env` | Variables for the server. |
| `cwd` | Where it starts. Without it, in a directory of its own, `~/.lattice/mcp/<name>`, so that files in your project do not change how it starts. `"."` is the directory that you start Lattice in. |
| `type` | `"http"` for a server over HTTP. You can leave it out: an entry with `url` is one. |
| `url` | Its address, with `https://`. `http://` is accepted only for a server on this machine (`localhost`, `127.0.0.1`, `[::1]`). Write it in plain ASCII, as your browser copies it. |
| `headers` | Sent with every request, for example a token. |
| `allow` | Tools that do not ask, by the server's own names. `*` can stand at the end. |
| `disabled` | `true` keeps the entry and does not use it. |
| `timeoutSeconds` | How long one call may take. 120 if you say nothing. |

After a change to `command`, `args`, `env`, `cwd`, `url` or `headers`, Lattice does not use the server until you have run `lattice mcp check NAME`. A mistake in one entry turns off that server, and you see a notice when Lattice starts. If the file is not valid JSON, Lattice does not start and says where the mistake is.

`Write` and `Edit` do not change `mcp.json` and `mcp.lock.json`, the record of what you confirmed. `Run` can, and asks first.

A project's `.mcp.json` is not read: opening somebody else's repository should not bring along commands to run on your machine.

### Keys

Write the name of a variable and not the key: `"API_KEY": "${API_KEY}"`. Lattice fills it in when it starts the server or connects to it. This works in `command`, `args`, `env`, `cwd` and `headers`, and not in `url`: addresses are often written to log files along the way, and headers rarely. `lattice mcp add` warns you about a value that looks like a key.

- A token goes to the address in `url` and to no other. If the server sends Lattice on to another address, the call fails and names it. If it is the same server and only the path is different, write that path into `url`.
- A local server gets `HOME`, `LOGNAME`, `PATH`, `SHELL`, `TERM`, `USER`, and what is in `env`. It gets nothing else of your environment. Behind a proxy, add `"HTTPS_PROXY": "${HTTPS_PROXY}"`.
- The variables that Lattice uses for model keys cannot be named. If a server really needs that key, put it in a variable with another name.
- If a server returns the value of a variable that you named, it is replaced with `[redacted]` before it is recorded or sent to the model. A tool that repeats one in its description is left out. Values shorter than 6 characters and values that the server has encoded are not recognized.

## In scripts

`lattice -p` offers no MCP tools by itself. A tool has to be allowed twice: in `allow` in `mcp.json`, and on the command line.

```sh
lattice -p "How many orders came in today?" --allow tool:mcp__db__get_orders
```

## Not supported

Servers that let you in only after signing in through a browser (OAuth), the deprecated transport `sse`, resources and prompts of servers, servers that ask you questions, and MCP tools for experts. With an assembly of your own (`LATTICE_ASSEMBLY`), MCP servers are not used, because the rules that make them ask are part of the standard one.
