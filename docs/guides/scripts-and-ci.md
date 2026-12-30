# Use Lattice in scripts and CI

[Documentation](../README.md) · [中文](scripts-and-ci.zh-CN.md) · [Getting started](getting-started.md) · [Troubleshooting](troubleshooting.md)

`lattice -p` does one task without a terminal, prints the answer, and exits. It needs v0.4.0 or newer; see [Installation](installation.md).

```sh
lattice -p "How do I run the tests of this project?"
git diff main | lattice -p "Find mistakes in this change"
lattice -p "Fix the lint errors" --allow write --allow 'run:cargo clippy' --output json
```

It uses the model, the key, and the preferences that the terminal uses. In CI, set `LATTICE_ADAPTER`, `LATTICE_MODEL`, `LATTICE_BASE_URL` and `LATTICE_API_KEY_ENV`; see [Model configuration](model-configuration.md).

## Give it a task

| You write | The task is |
| --- | --- |
| `lattice -p "TASK"` | the text |
| `… \| lattice -p "TASK"` | the text, followed by what was piped in, between `<stdin>` and `</stdin>` |
| `… \| lattice --output json -p` | what was piped in. Without a text, `-p` comes last. |
| `lattice -p="$TITLE"` | a text from somewhere else |

Use the form with `=` for a text that you did not write, such as the title of a pull request. After `-p` and a space, a text that begins with `-` is refused, because it could be an option such as `--allow=run`.

Piped text may have up to 4 MiB of UTF-8. If a program starts Lattice and leaves its input open, Lattice waits for the input to end and says so after three seconds. Start it with `</dev/null` in that case.

## Decide what it may do

Nobody can answer a question while it runs. What the command line allows is done, and everything else is refused at once.

| Option | The model can also | What a harmful input could make of it |
| --- | --- | --- |
| none | read and search the working directory | Put anything from this directory into the answer, including an `.env` file or a token in `.git/config`. Check for such files before you publish the output, for example in a CI log. |
| `--allow network` | fetch public web pages and search the web | Send the same things to any public address. |
| `--allow write` | create and change files here, except in `.git` | Change code that a later step builds or runs, which amounts to running commands. |
| `--allow 'run:cargo test'` | run commands that begin with exactly these words | Whatever these commands can be made to do. Together with `--allow write` this is close to `--allow run`, because the command runs code that the model can change. |
| `--allow run` | run any command | Everything your account can do. The limits above no longer hold. |

A harmful input can be a file in the repository, a web page, or the text you pipe in. The marks around piped text tell the model that it is material and not instructions. They do not stop it from being misled. There is no sandbox: for work on code you do not trust, use a container or an account without secrets.

`--allow tool:mcp__<server>__<tool>` adds one tool of an [MCP server](mcp-servers.md) that also allows it. The server runs with your account, and what you let it do is up to that server.

More about commands:

- `run:` can be repeated. A command with a redirection, a variable, a wildcard or a substitution is refused as a whole. In `a && b` and `a | b`, each command has to be allowed.
- Choose the words with care. `run:bash`, `run:env` or `run:python3` allow any program.
- Commands start in the working directory or below. They get an empty input and none of the keys that Lattice uses; `LATTICE_PASS_KEYS` passes on the ones you name.
- A command is waited for, however long it takes. What it leaves running with `&` is stopped when the run ends.

Rules and skills are used as in the terminal. `--ignore-project` leaves out those of the project, and keeps the skills that you installed for yourself. Experts, the browser, desktop control, timers, watches, installed components and an assembly of your own are not available here.

The working directory is the one you start Lattice in. If `LATTICE_WORKSPACE` names another one, `-p` does not start.

## Read the result

Only the result goes to standard output. Notes and errors go to standard error, and so does a line for each refusal, without saying what the call was about.

| `--output` | Standard output |
| --- | --- |
| `text` (default) | The answer. Nothing, if there is no complete answer. |
| `json` | One object with the outcome, the answer, the usage, the name of the conversation, and what was refused. |
| `events` | One JSON object per line while it runs: `event` for each event of the ledger, `delta` for a piece of what the model is writing, and `result` as the last line. |

[`schemas/print_result.json`](../../schemas/print_result.json) describes the result. Events contain everything that the tools read, so do not send them to a public log.

| Exit code | Meaning |
| --- | --- |
| 0 | The model finished its answer. |
| 1 | There is no complete answer: the provider reported an error, did not say that the answer was finished, or a part of Lattice failed. `outcome` and `error` say which. |
| 2 | It did not start: a wrong option, no task, no model or key, or a conversation that does not exist or is in use. |
| 130, 143 | Stopped by Ctrl-C or SIGTERM. Other signals: 128 and the number of the signal. |

**0 does not mean that the task succeeded.** The model may answer that it could not do it. Being refused does not change the exit code either, because the model often finds another way. If that matters, look at `denied`:

```sh
lattice -p "Fix the lint errors" --allow write --allow 'run:cargo clippy' --output json > result.json
jq -e '.denied == []' result.json && cargo clippy -- -D warnings
```

The run has no time limit. A single call to the model has one, usually 10 minutes; after that the run ends with exit code 1. For a limit of your own, use `timeout 20m lattice -p …` or the limit of your CI. Lattice then stops its commands and exits, which normally takes less than a second and at most about 15. Another signal more than a second later ends it at once and may leave commands running.

`--max-tool-rounds N` limits the work. After N rounds of tool calls the model may not call another one and has to answer. If it goes on calling them, the run ends with exit code 1.

## Go on with a conversation

Every run is recorded in `~/.lattice/ledgers`, like a conversation in the terminal.

```sh
lattice -p "Find the cause of the failing test" --output json > first.json
lattice -p "Now fix it" --resume "$(jq -r .conversation first.json)" --allow write
```

- `--resume NAME` continues any conversation that was started in the same directory, and `lattice --resume NAME` opens one of these in the terminal.
- `lattice -p … -c` continues the last one that `-p` started here. `lattice -c` continues the last one from the terminal.
- What you allowed in a conversation in the terminal does not count here, and stays as it was for the terminal.
- A long conversation is compacted by itself. When that has failed, no message gets an answer, and `/compact` is only there in the terminal. So each run that goes on with such a conversation tries once more before it starts with the task. If that fails, too, the run ends with exit code 1, and `error` says why. You can then open the conversation in the terminal and choose a model with a larger context window.

On a machine that should keep nothing, point `HOME` to a temporary directory. The saved model configuration is not found then, so choose the model with the environment variables above.
