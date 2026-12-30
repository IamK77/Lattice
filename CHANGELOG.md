# Changelog

Notable user-facing changes are recorded here. The project uses semantic versions;
`Cargo.toml` is the version authority. `Unreleased` entries are not a published
release. Published artifacts and their publication dates are recorded in
[GitHub Releases](https://github.com/IamK77/Lattice/releases).

## [Unreleased]

### Added

- `lattice --resume` opens a conversation that branches from another one (`EventLog::fork` in `lattice-core`), and `lattice -c` finds it like any other. What the first conversation has running or allowed stays there: a branch starts without its permissions for the conversation, timers, watches, background commands and experts, and the model is told so with your next message.
- `/undo` goes back to before something you said. The conversation goes on in a new one that ends there, with your message in the input again, and the first one is kept. Files go back to how they were then, as far as `Write` and `Edit` changed them since. You can choose only one of the two. It shows which files go back, which stay as they are and why, and which commands ran, before it asks. A file that somebody else changed in the meantime is left alone, and what commands or experts did is not taken back. An undo can be taken back as well. See [Undo](docs/guides/undo.md).
- For that, Lattice keeps what is in a file before `Write` or `Edit` changes it, in a folder of the conversation that only you can read, up to 8 MiB for a file. This begins with this version: changes made before it cannot be taken back. What was overwritten may hold secrets. It goes when the conversation is deleted.
- `lattice skill add` installs a skill for all of your projects, from a folder or an `https://` address of a Git repository. It shows the whole `SKILL.md`, the other files, and where it is from before it asks. `lattice skill list`, `update` and `remove` do the rest. A skill that has changed since it was installed is not used until you update or remove it. See [Skills](docs/guides/skills.md).
- Skills in `~/.lattice/skills` are there in every project, also for `lattice -p` and experts, and come before those of the project. A folder of that name that you had already is used from now on.
- A skill with `disable-model-invocation: true` is there for you only, with `/name`, and one with `user-invocable: false` for the model only.

### Changed

- An expert starts when it is sent. Before, it waited until the conversation had nothing to do, and so for any command that ran.
- `AskExpert` waits for the answer unless the model asks for the background. Experts that are sent in one go still work at the same time.
- Ctrl+B also moves an expert that the conversation waits for to the background. Above the input line you see, together with the commands, who works on what, how long ago each expert was sent, and which ones still wait for others to be done.
- Answers of experts in the background that come within five seconds of each other are read in one turn. Before, each cost a turn of its own.
- When a conversation is opened again, the model is told where the record of an expert is that was cut off, and that it may have done its work.
- A built-in expert has the model and the effort that the conversation has when it is sent. Before, it kept those from when the conversation was opened, whatever you chose with `/model`. The model can also send one with another model from your catalog, if you ask for it.
- Experts have limits. Four work at once, and more wait for their turn. After 50 rounds of tool calls or 30 minutes, an expert has to answer with what it has, and the report says so. Waiting for your answer on a card does not count.
- The tool with which the model sends an expert is called `AskExpert` now, not `ask`, and its description lists the experts. Before, the model had to call it once without a name to see them. Your own experts are in the list if they are activated when the conversation is opened. Conversations with calls to `ask` open as before.
- An expert is told how to work, as the conversation is: the sections of the system prompt from `~/.lattice/prompts` and those that come with Lattice, except for who Eva is and how to work with a person. Before, it got only its own few sentences in place of what comes before the setup.
- The expert `worker` can run commands. Before, every command of an expert was refused, also with `/permission on`. Now the conversation that sent it decides: `/permission on`, what you allowed for the conversation, and rules hold for experts as well, until you take them back. Any other command shows the usual card, with the name of the expert.
- When you allow something for the whole conversation, the other questions that this covers are answered, too, instead of being shown one after the other.
- In the Terminal that comes with macOS, Lattice calls you with a system notification as well as the bell, which nobody notices when its sound is off. macOS shows it under the name of Script Editor, whose notifications have to be allowed; see [Getting started](docs/guides/getting-started.md). Lattice starts `/usr/bin/osascript` for that, with nothing but the fixed text and the name of the project directory. In tmux, in screen, and over ssh, only the bell rings, as before.
- In a terminal inside Neovim, Vim or Emacs, Lattice no longer takes it for the one around it, where it could stay silent. The bell rings; Neovim passes it on only after `set belloff=`. In the Terminal of macOS the notification appears there, too.
- `InstallSkill`, which the model calls, no longer installs from an address that is all you got to see. Lattice fetches the skill first, and the card shows what `lattice skill add` shows: the whole `SKILL.md`, the other files, and where it is from. Only what the card shows is installed, for all of your projects. It asks each time, also with `/permission on`. An address that the model gives has to be a public one, which needs Git 2.37 or newer. With `lattice -p`, and for experts, the model gets the `lattice skill add` command for you to run. The expert `worker` can no longer install skills. An assembly of your own still installs after you agreed to the source, but a setting of `skill-installer` that is wrong is now an error. See [Skills](docs/guides/skills.md).
- The model can load a skill at once. `LoadSkill` was among the tools that it has to look up first, although the system prompt tells it to call it, so the first use in each conversation cost one more request.
- A skill that the model loads again is not repeated while its instructions are unchanged and still in the conversation as the model sees it. When a compaction has taken them away, or the skill has changed, they come in full.
- A permission request is answered with the arrow keys and Enter, or refused with Esc. The keys `f`, `p` and `i`, which no screen named, are gone. What you type while a request is open, or the text you paste, goes into your message instead of being dropped, or on into the form that was open; over a list it does nothing. A line above the request says which. Shift+Tab turns the permission of the interface on and off as before, but over a form it goes to the field before. The arrow keys and Enter count one second after the request has come on the screen and after the last thing that was typed; typing sets the choice back to the refusal. For a second after a request has gone, Enter does not send your message or submit a form.

### Changed in the Rust API

- `Session::move_to_background` also takes the call that waits for an expert. The receipt has `result.background: true`, like that of a command, and so has the one of an expert that is sent to the background. A session that runs experts does so on a thread of its own (`subagent_host::Service`); `SubagentHost::poll` is still there for other hosts.
- `view::commands` lists the experts that a conversation waits for, next to its commands. `Command` has a new field, `kind`, that tells them apart. The card of an expert that went on in the background says so in words instead of JSON, and `ToolCard::is_sent_off` tells such a card from one with an answer. `components::subagent::is_receipt` does so for the result of the call.
- The component `subagent` has two new events on a new output port, `state`: `subagent.stream.began`, with the stream and the ledger of the expert, and `subagent.stream.moved`.
- `Session::spawn_with_experts` takes the host that runs experts, too, for its limits (`SubagentHost::with_limits`) and for a recipe that makes an expert for a model (`with_recipe`, `preset::expert_recipe`). `spawn_with_subagents` has the default limits and no recipe: its experts keep the model of their templates. `Streams` has two more methods with a default, `running_model` and `open_made`.
- `components::subagent::tool_decls` takes the experts and the models to list, and `experts::catalog::Catalog::qualify` returns `None` for a name that nobody has. `preset::without_experts` takes the tools for sending and cancelling experts out of the parts of an assembly, for a host that does not run any.
- The gate in the assembly of an expert asks instead of refusing, and `SubagentHost` takes the question to the gate of the stream that sent the expert, over the new wire `subagent.permission → operations.experts`. Without that wire, which an exported assembly of your own does not have yet, commands of experts are refused, as before. The same goes for an implementation of `Streams` without `follow` and `gate_behind`, such as `StreamHost` itself; there, an interruption does not stop an expert that runs, either. If you run the assembly of an expert without `SubagentHost`, nobody answers its questions.
- `core.input.wake` can carry `quiet: true`. It tells the model something with the next request and starts no turn. `AgentLoop` and `view::activity` follow it; a loop of your own has to do the same if you use the built-in timer, watch, shell or subagent component in a branch.
- The component `fs-writer` has a new event, `file.change`, on a new output port, `state`. It says which file is about to change, what is in it, and what will be. No wire is needed. An assembly with a manifest of its own for `fs-writer` goes on working, but the kernel records an error for each change until the manifest has the port and the event of `fs_tools::writer_manifest()`. With the event but another schema for it, nothing is written. Run as a process of its own, with `lattice component fs-writer`, it does not know the ledger and keeps nothing.
- The settings of `skill-installer` are read strictly: one that is misspelled or of the wrong kind makes `InstallSkill` answer with an error, where it used to be passed over. The new settings `asks` and `root` belong to `preset::with_cards`, the standard assembly for a program that shows the event `skill.authorization_requested` to a person and sends the answer. In another assembly, `asks` is refused at the start.
- The new component `file-undo` takes changes back when the person asks for it. The standard assembly has it. An assembly of your own needs it for `/undo`, with `ui.answer → undo.request` and `undo.wake → loop.input`.
- `core.model.call_started` can carry `toolChoice: "none"`: the answer must not call a tool, although `tools` lists them. The loop sets it after `finish.maxToolRounds` when there are no finish tools, where it used to send an empty list. The adapters of Lattice follow it. A model adapter of your own has to tell its service, or leave the tools out; otherwise the model can go on calling them.

### Fixed

- A long conversation goes on when it is time to compact it, with OpenAI's own Responses endpoint and with any gateway in that format that is not among the [known compatible services](docs/guides/model-providers.md). The request for the compaction set an output limit of 1024 tokens, and OpenAI refuses one below 20,000 there, so each compaction failed and the conversation stopped when its context was nearly full. The request has no limit now. To go on with a conversation that has stopped, open it in the terminal and enter `/compact`.
- A conversation goes on when the model calls `UseDeferredTool` without saying which tool to run. The model is told how to call it, and can try again. Before, the turn never ended: `lattice -p` did not exit, and in the terminal neither `Esc` nor a new message helped. The same went for two calls with the same id when nobody provides their tools, and for a call with a number or a boolean for arguments, which only a model adapter of your own lets through.
- When the model calls a tool that is not there any more, it is told that nothing was done. Before, it was told that the outcome is unknown.
- `lattice serve` no longer offers experts to the model. Nothing there runs them, so the answer never came, and a turn that waited for one never ended.
- `Esc` stops an expert that the conversation is waiting for. Before, nothing happened until the expert was done.
- Saving a model or a preference is no longer refused with `is being edited` when nobody edits it. This happened when Lattice started a program at the same moment.
- First-time setup refuses a paste of several lines. An address copied together with its key showed the key on the page and saved it as a part of the address. If that happened to you, look at `baseUrl` in `~/.lattice/models.json`. The line break at the end of a copied line does no harm. An address with a blank in it is refused, too.
- Ctrl+U clears a field in the forms that add a model or an expert. Before, it typed the letter `u`, also into a key, where it cannot be seen.
- When the model service fails in the middle of an answer, the text stays on the screen with the error below it. Before, depending on the failure, either the text or the reason was lost.
- The card of a call that was interrupted says so, and that the outcome is unknown, or that it was not run. Before, it kept spinning, for example after you stopped a call to an MCP server. A folded group says `changed nothing` only if every call in it has a result, and counts the calls that were stopped.
- After a crash of the interface, or a signal such as `TERM` or `HUP`, the terminal is as it was before Lattice. Before, it stayed in the mode of the interface until you typed `reset`. After a crash, Lattice ends the conversations as it does when you leave, so that a running command is stopped, and says where the message is.
- The line that sums up a question about an installation says when a component is written by the model, and under which name it would be installed. Clients of `lattice serve` show it, and it is kept with the grant.
- Long conversations are summarized through the Chat and Responses formats too when the model thinks by default, as Kimi, GLM, MiniMax and Qwen models do. Before, thinking could use up the room for the summary; automatic compaction then paused, and every message after that ended without an answer. A summary now has more room, and a model whose levels are in its profile is told to think as little as it can. The same goes for the Messages format at Alibaba Cloud, MiniMax, Moonshot, OpenRouter and Volcengine Ark.
- You can turn thinking off with a model that always thinks. Through the Responses format, OpenAI refused every request to such a model then, for example `gpt-6.2-sol`; at other services the model thought as much as it does by default. Now it thinks at the lowest level in its profile, and a notice says so. Nothing changes for OpenAI in the Chat format, which takes no such level together with tools. If your own entry in `~/.lattice/models.json` lists the levels of a model that can stop thinking, put `none` among them, or it gets the lowest level too.
- Through the Responses format, OpenAI's models from GPT-6.2 on, such as `gpt-6.3-astra`, take the system prompt from the prompt cache. Before, each request paid the full price for it, for about 4,000 tokens, because OpenAI never caches the field that it was in. This also goes for gateways where the name of the model starts with `gpt-`. Where a gateway does not take the new form, Lattice goes back to the old one as far as it can tell.
- When Lattice cannot reach the model service, or the service is busy, it says so after the first failed try, with the reason and the number of the retry: beside the input in the terminal, on standard error with `-p`. Before, there was nothing to see until the last try had failed. Without any connection, it gives up after a minute at most instead of more than seven, and one connection may take 10 seconds instead of 30. When a service is busy or fails, there are as many retries as before.
- With DeepSeek, the default, a long conversation goes on until it is compacted. Before, the service refused every request from about 665,000 tokens on, because it counts the output limit toward the window. When that happens now, Lattice asks for less output, sends the request again, and goes on that way.
- With `lattice -p --max-tool-rounds N`, the request after the last round still has its tools, and says that the model must not call them. Before, the tools were left out. Newer Claude models then refused the request, Lattice had to send it again without their earlier thinking, and neither Anthropic nor OpenAI could read anything from the prompt cache. Services that are not known to understand this, or that refuse it, get the request without tools, as before; see [Model providers](docs/guides/model-providers.md#compatibility-limits). The same goes for `finish.maxToolRounds` in an assembly of your own, unless it has finish tools.
- `Edit` and `Write` read a file again right before they write it. If somebody else, or another call of the same turn, has changed it, they start again with what is there then. Before, that change was lost. A save in the very last moment can still be.
- `Write` to a path that turns back, such as `a/b/../file`, no longer creates `a/b`.

## [0.4.0]

### Added

- The terminal interface calls you when a turn has ended, or when Lattice asks for permission, and its window is not the one in use. iTerm2, Ghostty, WezTerm and kitty show a system notification with the name of the project directory, and nothing of the conversation; other terminals, and tmux, ring the bell. Where a terminal does not report which window is in use, half a minute without a key or the mouse counts. A turn that you stop yourself does not call. `/notify off` turns it off, and the choice is kept.
- An assembly of your own can keep commands to one directory (`root` for the shell component), prepare the shell for a run that nobody watches (`unattended`), keep names such as `.git` from being written (`readOnly` for `fs-write`), and let only its own rules allow commands (`rulesOnly` for `operations`).
- `lattice -p "TASK"` does one task without a terminal, prints the answer, and exits, for scripts and CI. It reads and searches the working directory, and does more only as far as `--allow` says. The exit code tells an answer from a failure, `--output json` and `--output events` give the details, and `--resume` goes on with the conversation. See [Use Lattice in scripts and CI](docs/guides/scripts-and-ci.md).
- Lattice can use the tools of MCP servers, both those that run on your machine and those that are reached over HTTP, with a token in a header if they want one. `lattice mcp add` shows what will run or where it will connect and which tools there are, and records what you confirm. Every call asks, unless you allow a tool in `~/.lattice/mcp.json`, and a tool that describes itself differently later is not called until you have confirmed it again. `lattice -p` takes `--allow tool:<name>`. See [Connect MCP servers](docs/guides/mcp-servers.md).
- Lattice knows the context window, output limit, image input and thinking levels of 21 more models of Anthropic, OpenAI, Google, DeepSeek, Moonshot, Z.AI, Alibaba Cloud, MiniMax and xAI, so setup does not ask for them. Six of them charge a higher price for a whole request when its input is long: Claude Haiku 5.5 five times as much above 100,000 tokens, the four of OpenAI twice for input above 272,000, and Grok 4.7 a higher rate above 200,000. Automatic compaction starts later than that. To compact earlier, put a smaller `profile.contextWindow` into the model's entry. See [Models that Lattice knows](docs/guides/model-providers.md#models-that-lattice-knows).

### Changed

- Long conversations through the Anthropic format cost less. The whole conversation goes into the prompt cache now, not only the system prompt and the tools. By Anthropic's published prices, 170K tokens of earlier conversation cost about $0.03 in a request to Claude Sonnet 5 instead of $0.34. What is new in a request costs a quarter more than before. So does the whole conversation when more than 5 minutes have passed since the last request began, because the cache has expired by then. Services that cache by themselves, such as DeepSeek, charge as before.
- Through the Anthropic format, a new skill or tool that changes the system prompt or the tool list is taken up by the first request that comes more than 5 minutes after the last one, because the whole conversation is paid for again then. With `deepseek-v4-flash` it was taken up at once before.
- Lattice now takes the context window of Claude Sonnet 5 as 1M tokens, the size Anthropic documents, instead of 200K. Automatic compaction starts at about 850K tokens for it. Long conversations keep more of what was said, and each request in them costs more: by the published prices, about $0.17 near the end for what comes from the prompt cache, and about $2.13 when the cache has expired. Near the end of the old window, it is $0.03 and $0.43. In the Chat format Anthropic caches nothing, so a request near the end costs about $1.70 there, where it was $0.34 before. To compact earlier, put a smaller number in `profile.contextWindow` of the model's entry in `~/.lattice/models.json`; it counts from the next start with that entry. A number that is already there stays in force, and setup writes one: if you added Sonnet 5 with setup before, change `200000` to `1000000` there to use the whole window. A conversation in which you chose the model with `/model`, and a side conversation opened earlier, keep the size they had until you change to another model and back there.
- The row at the top of the terminal lists the open conversations, the current one in bold, and is there only when there is more than one. When they do not all fit, it keeps the current one and says how many wait for an answer. `/btw`, `/tab` and `/back` work as before.
- The panels of the terminal use plainer words: `Nothing running`, `not set`, `model id`, `source`. Work without a short number is named by what it is instead of by an internal key.
- The card that asks for permission starts with the question, for example `Run this command?`, and with the whole command; the choices come after it. It takes up to half of the window instead of ten rows, and pages when that is not enough. `Allow for this conversation` says next to it what it would allow, such as `git push origin …, with any further arguments`. A component that the model wrote shows its code. Characters that a terminal acts on or does not show are written out. What the choices do has not changed.
- The bottom line of the terminal explains the keys of the model, component, expert and permission panels, which no longer repeat them. A model without a key says `no key` in its row instead of being marked with a symbol.
- When you add a model in the model panel (`/model`, then `a`), you choose the API format with ← →. All four are there, Google Interactions too, with the names that first-time setup uses. There is one field for the key; ← → switches between entering the key and naming a variable that holds it, and empties the field. The config and session panels and the model picker say `API format` too, instead of `dialect`.
- A skill in the project is read only if its `SKILL.md` lies in the project, as is already so for project rules. One that links elsewhere is listed as unavailable, with the reason. If you link to skills that you keep outside, copy them into the project, or name their folder in an assembly of your own.
- A setting of the file, search or shell component that is misspelled or of the wrong kind stops the tools of that component, with a message that names it. Before, the default was used without a word, so a mistyped `root` meant no restriction.
- Installing a skill or a component is stricter about the source. It is a folder on this machine or an `https://` address of a Git repository; `http://`, `ssh://` and `git@…` are refused, and so is an address with a name or a password in it. Git runs without your own settings and passwords. For a private repository, one that you reach with a proxy or a certificate from your Git settings, one with files in Git LFS or with submodules, and a bare repository on this machine, make a clone yourself and give the folder. A source may hold 100 MiB and 10,000 files and folders, and has to be there after 110 seconds. Links, pipes and `.git` folders are not taken along. The answer names what is missing: links, pipes, files in Git LFS, submodules.
- A skill is not installed when the project's folder for skills is a link that leads out of the project.
- Permission for a whole MCP tool is recorded in the conversation in a new form. An older Lattice cannot go on with such a conversation: its tool calls there get no answer.
- `deepseek-v4-flash`, the default model, now leads to DeepSeek's V4.1 Flash: DeepSeek has retired the old model and answers under the old name with the new one. Lattice describes it accordingly. It takes images, has `low` as a further thinking level, and has a window of 1,048,576 tokens and an output limit of 393,216. The name and the default stay the same. If your own entry has these numbers written out, they stay in force.
- An entry without limits of its own, for one of the models that Lattice knows now, gets their real window, output limit and thinking levels. Before, a reply was cut off after 4096 tokens, compaction assumed a window of 1M tokens, and at a service that Lattice has a preset for, your thinking level was not sent. Now it is, and it is `high` unless you chose another; Kimi, GLM and MiniMax think at `max` when nothing is sent.

### Changed in the Rust API

- `core.control.deadline_exceeded` (`core_events::DEADLINE_EXCEEDED`) is a new event: a component ran past its `handleTimeoutMs` and was told to stop. It does not end the call. The kernel records a `core.control.interrupted` event with `by: "deadline"` only if the component does not answer within the grace period. Lattice 0.3.0 opens ledgers with the new event.
- A model that runs out of time and stops still ends its turn with `TurnOutcome::Unanswered`, but the event that caused the turn's end can be a different one. If the adapter says within the grace period how far it got, it is that answer, a `core.model.call_completed` with the status `cancelled`, and no longer a `core.control.interrupted` whose `reason` you can show. In that case take the reason from the `core.control.deadline_exceeded` event with the same request among its `causes`; it has the `component` and its `timeoutMs`. For every other `Unanswered`, the interruption and its `reason` are there as before. An answer that is complete after all, within the grace period, counts as one.
- `view::activity::Outcome` has a new variant, `Failed`.
- `View::tabs` returns a list of `view::Tab` instead of a finished line of text.
- `view::authorization_request` returns the parts of a permission request, and `view::AuthorizationPrompt` holds them in `asks` instead of a text in `description`. `view::authorization_description` still returns one text, in new words.
- `View` has a new method with a default, `hints_closed`.
- `view::ModelForm` has a new field, `names_variable`. It says which of the last two `values` the form offers, the key or the name of a variable; `entry` does not look at it. End the forms you build with `..Default::default()`. The names of the API formats are in `models::catalog::API_FORMATS`, and `models::catalog::api_name` finds one.

### Fixed

- A tool call could stay open for good, and the turn with it, when the component that had taken it to answer later crashed or was removed. The call now ends as interrupted, and the agent goes on. This also goes for calls that a permission check was still holding, and for requests that nobody but an observer receives. A component that takes requests has to declare an output for the result, or for passing the request on, as the built-in ones do; otherwise it counts as an observer.
- Lattice notices at once when a component in its own process ends while it is idle. Before, it noticed only at the next request to that component.
- A tool or model call that runs out of time gets one ending instead of two. Lattice tells it to stop and waits up to five seconds for what it managed to do; before, it recorded an interruption at once, and the answer came on top. The agent is told that the time limit was the reason, also by `Browser` and `Desktop`, and the terminal still says `Timed out`.
- On a terminal with a light background, the text can be read. Before, it was nearly white on white. At startup Lattice asks the terminal for its background color, and on a light one it draws its own dark background. A dark terminal, or one that does not answer, looks as before.
- A turn in which the model service answered with an error, for example because of an invalid key, ends with `Failed` in red. Before, it ended with `Done`.
- In the model and component panels, a long name no longer runs into the next column.
- In a narrow terminal, a notice goes on in the next row instead of losing its end, and the bottom line names fewer keys instead of cutting one in half; `Enter` and `Esc` stay. Text that is still cut ends with `…`. The table in the context panel fits 60 columns.
- `Esc` closes the list of commands and keeps what you typed. Before, the bottom line offered it and nothing happened.
- First-time setup no longer cuts words in two at the end of a line, and shows the extra page `Page details` only when the text does not fit. Before, the page came up in a window of 60 columns and 24 rows although everything fit.
- Ctrl+U clears an address, a key or any other text you enter in first-time setup. Before, it typed the letter `u`.
- Where the file and search tools are kept to a directory, with `LATTICE_WORKSPACE` and for experts of your own, they accept absolute paths in that directory, and can read the long output that `Run` saved for the conversation. They refuse a link that leads outside even when its target does not exist yet; before, writing to one created the file there.
- Two conversations can install a skill or a component at the same time. Before, both used one temporary folder, and one could end up with files of the other.
- What a skill says about itself takes one line in the system prompt, also when its description has several, and what is wrong with an unusable skill is told there without repeating its text. The prompt calls the tool that loads skills by its name, `LoadSkill`.
- A component whose name is a path is refused, instead of being put where the path leads.

## [0.3.0]

### Added

- In `lattice-core`, a ledger can branch: `EventLog::fork` starts one that shares another ledger's events up to a chosen one and goes on by itself, for example to have a turn done over. It copies nothing, and the first ledger can stay open. `EventLog::branch_point` and `EventLog::branches` tell which ledgers belong together, and `EventLog::remove` deletes a ledger unless something still branches from it. Delete such ledgers only that way: a branch needs the ledger it was taken from. `unstable::StreamHost::fork` starts a branch and opens its kernel. Lattice 0.2.0 and older refuse to open a branch. The terminal does not open branches yet.
- `lattice export` of a branch writes the history it shares too, as one ordinary ledger.

### Changed

- `Run` waits for its command, however long it takes. Before, a command that ran longer than a second moved to the background by itself. While it waits, an interrupt stops the command, and so does closing the conversation. To let a command go on without the agent waiting for it, press Ctrl+B in the terminal interface; when several run, choose one from the list. Inside tmux, whose own prefix is Ctrl+B, press it twice. The agent can still start a command in the background itself.
- While `Run` waits for a command, what the program does between two steps waits as well: changing the model, installing or removing a component, and starting or cancelling an expert. An expert asked for next to a command starts only when that command has ended or moved to the background. A client that attaches to `lattice serve`, or asks it for older history, gets its answer then too.
- `yieldAfterMs` in the configuration of the shell component is accepted and ignored. A complete assembly of your own (`LATTICE_ASSEMBLY`) needs the wire `ui.answer` to `shell.answer` to move commands to the background; Ctrl+B says so when it is missing. A shell that such an assembly runs in a process of its own also needs the wire `ui.interrupt` to `shell.control` and today's component declaration; without them an interrupt does not stop its commands. For an assembly with both wires, export the standard one again without `LATTICE_ASSEMBLY` set, and carry your changes over.
- Stopping `lattice serve` cancels the turns that are running instead of waiting for them to end.
- The terminal interface says `Compacting` on the activity line while the context is being compacted, by itself or with `/compact`, and Esc stops either. The context panel starts with how full the window is and, once automatic compaction has stopped, with the reason. When a compaction fails, is cancelled or is skipped, one line above the input says so in plain words.

### Changed in the Rust API

- `view::activity::Outcome` has a new variant, `Stopped`.

### Fixed

- While a turn runs and you have scrolled up, Esc goes to the bottom first, as the bottom line says, and interrupts when pressed again. While the command list is open, Esc does not interrupt. Before, it interrupted at once in both cases. Ctrl+C still does.
- A message that is not sent because the context could not be compacted ends as `Stopped`, with the reason. Before, it ended as `Interrupted`, as if you had pressed Esc. The event behind it, `core.control.interrupted`, says why in a new field, `cause`.
- The notice that automatic compaction is paused stays in the status bar of a narrow terminal. Before, a long model name could push it out.
- A `lattice export` that fails no longer leaves a partial file behind, which then blocked the next attempt.
- Automatic compaction counts all of the input of services used through the Anthropic format. Before, it left out what came from the prompt cache. With Claude that is the system prompt and the tools, so compaction started late. With a service that caches the conversation by itself, such as DeepSeek, it did not start, and the conversation grew until the service refused it. `/usage` counts that input too; its share of cache hits could be above 100%. For Google's Interactions API, the terminal and `/usage` showed no input or output, and now do.
- Claude models that always think, such as Opus 5.6 and Sonnet 5.6, no longer refuse to write the summary for a compaction. This was the known limit named in 0.2.0. Two more things could keep a summary from being written, and no longer do: a request that ended with an answer of the model, and, through the Anthropic format, an output limit that left no room for thinking. If you turn thinking off for such a model, it now thinks at `low` effort and a notice says so, instead of every message failing.
- With Claude, a tool call that the model makes without thinking first no longer makes every later message fail with `thinking.signature: Field required`. Neither does thinking without a signature that another service left in the conversation.

## [0.2.0]

### Security

- Before a component is installed, Lattice runs it to test it. These test runs could see the environment variables that hold your model keys; now they are withheld, as they already were after installation. `lattice prompt` withholds them from installed components too. Lattice withholds the variables named in your model catalog and in the assembly, the one for web search included, the one the model in use needs, and `DEEPSEEK_API_KEY` and `ANTHROPIC_API_KEY`; a model added later counts for components that start after that. A component still receives a variable that its own configuration names, unless Lattice uses the same one. Other variables, including other keys, stay visible to components. If you installed, or tried to install, components that you do not trust with 0.1.0, replace the keys that were set at the time.
- Commands started by `Run`, and language servers, no longer receive the keys Lattice uses for models and web search, nor `ANTHROPIC_API_KEY` and `DEEPSEEK_API_KEY` in any case. If a project needs one, name its variable at launch: `LATTICE_PASS_KEYS=ANTHROPIC_API_KEY lattice`.
- `Write` and `Edit`, which work without asking, no longer change Lattice's own settings: `~/.lattice`, and the files selected with `LATTICE_MODELS`, `LATTICE_PREFERENCES`, `LATTICE_OVERLAY` and `LATTICE_ASSEMBLY`. Edit them yourself, or let Lattice use `Run`, which asks first.
- A `CLAUDE.md` or `AGENTS.md` that is a link is read only when it leads to a file in the same repository, or in the same directory outside a repository. If yours links to a file kept elsewhere, put the text in the project instead. Lattice says at startup when it left one out.
- `Fetch`, which works without asking, reaches public addresses only, also after a redirect. For this machine or a private network, such as a local development server, Lattice uses `Run`, which asks first. A custom assembly can allow private addresses with `"allowPrivate": true` on its `net-tools` instance.

### Added

- Google Gemini through its Interactions API, with streaming, tools, images and thinking levels. Setup now uses it by default for Google Gemini; the OpenAI-compatible route is still there. The adapter is called `interactions`.
- `lattice-core`, a Rust crate with the kernel, the ledger, the context gate, the agent loop and the model adapters, for programs that want an agent without the terminal interface. What it exports outside its `unstable` module only grows within one minor version. It is not on crates.io; use it from Git: `lattice-core = { git = "https://github.com/IamK77/Lattice", tag = "v0.2.0" }`.
- `StreamDriver` in `lattice-core` runs a stream on a thread of its own. A program can run several streams at once, interrupt a turn, wait for it to end, and learn whether the model answered, was interrupted, or failed.
- An assembly can choose how a turn ends, with the `finish` options of the loop, which are off by default: end it when a certain tool succeeds (`tools`), offer only those tools, or none, after a number of tool rounds (`maxToolRounds`), and remind a model once if it only talks (`require`). See [core events (Chinese)](docs/contracts/02-core-events.zh-CN.md).
- Components in other languages can name the version of the bridge protocol they speak (`bridge`) and the optional parts they use (`bridgeFeatures`). The lines of the protocol have JSON schemas in `schemas/bridge/` and samples in `tests/fixtures/bridge/v1/`, and the Rust function `lattice_core::conformance::examine_bridge` checks a component against them.
- `history.read`, an optional part of that protocol: a component can ask for earlier events of its conversation. `examples/components/recall.py` is a tool that searches a conversation with it.

### Changed

- Installing a component first checks that it keeps to the bridge protocol, and refuses one that does not. For this a new tool is called with empty arguments three or four times, one of them cancelled, before it is installed. In 0.1.0 it was called once.
- `Watch` keeps going when it cannot read part of a directory tree and lists the paths it does not cover as `unwatched`. Before, the whole watch failed.
- On macOS, a `Watch` with `recursive: false` on a directory names the directory, not the file that was added or removed in it.
- Building from source now requires Rust 1.98 or newer. The minimum follows the latest stable Rust release minus two minor versions.

### Changed in the Rust API

- The core lives in the `lattice-core` crate. Paths under `lattice::` still work. `EventLog::register_types`, `EventLog::collect_where`, `LogReader::collect_where`, `Redactor::apply_text` and `StreamHost::open_derived_with` are gone. Declare event types when opening a ledger. Instead of `collect_where`, use `scan_back`, which goes from the newest event to the oldest: collect inside the closure and return `Ok(None)` to go on. The other two are covered by `Redactor::apply` and by `StreamHost::open_derived` or `open_observing`.
- A failed ledger write is an error instead of a panic. `run_until_quiescent` returns `KernelError::Ledger`, and `EventLog::append` returns `AuditViolation::LedgerWrite`; close that kernel and open the ledger again. Other kernels in the process go on. `KernelError` and `AuditViolation` are non-exhaustive, so a `match` on them needs a `_` arm, and `RenderEvent` has a new variant, `LedgerFailed`.
- `ComponentManifest` has the new fields `bridge` and `bridge_features`, and implements `Default`. End the ones you build with `..Default::default()`, and later fields will not break them.
- The functions in `conformance` that examine a role take a `&ExamOptions` as their last argument. It names the environment variables to withhold and the config of the component; `&Default::default()` is what they did before. `examine_model_adapter` and `examine_context_manager` take an `Option<Factory>`, like the others.
- `models::add` and `models::add_to` refuse entries that could not be used, such as one without a complete `baseUrl`, without a key, or with both `apiKey` and `apiKeyEnv`. They used to save them. Entries that are already in the file are not checked again.

### Removed

- The Ink client in `clients/ink`. Use the built-in terminal interface instead. `lattice serve` and the messages it exchanges with clients are unchanged; to write your own client, see the [daemon protocol (Chinese)](docs/contracts/07-daemon-protocol.zh-CN.md) and the small client in `scripts/daemon-client/`.

### Fixed

- Newer Claude models refuse their earlier thinking once the context before it has changed, for example after old tool results are shortened or the prompt is updated. Lattice now sends such a request again without the outdated thinking, instead of failing with "bound to a different conversation". Known limit: with a thinking level set, which is the default, most of these models still refuse the request that writes a summary, so a conversation can still stop when it becomes long enough to need one.
- A full disk or another failed write no longer leaves the terminal frozen. The session says why it stopped and exits. In `lattice serve` only that conversation ends; restart the service to open it again.
- On macOS, `Watch` no longer hangs on a directory tree that contains a named pipe.
- Adding a model in the model panel now applies the same checks as first-run setup. An incomplete address, a `[redacted]` placeholder, or an unusable variable name is refused in the form, instead of being saved as a model that never appears or never answers. A trailing slash in the address is dropped.

## [0.1.0]

### Added

- Terminal AI agent with configurable model endpoints, project instructions,
  file and command tools, and resumable, auditable conversation history.
- Composable components connected through serializable event contracts, with
  optional browser, language-service, desktop, and frontend integrations.
- English and Simplified Chinese product and setup guides.
- initialize Lattice (d83a2c5c9514).
- establish Cargo-based release versioning (45d2d07d5000).
- prepare reviewable releases from protected source branches (532f608a763d).
- bind native release archives to verified build inputs (a8581d1c1044).
- publish approved releases with provenance and recoverable drafts (e90b6ca12f36).
- synchronize stable history through protected native pull requests (821102229599).
- tui: select authorization decisions in a bottom panel (3e718e67aaa2).
- experts: persist activation and capture execution recipes (d95f6a467c1a).
- experts: add an audited management panel prototype (de9b3b885f88).
- add flow operation grants and live interface permissions (0c349a8481f8).
- connect session identities and scoped authorization controls (8ea80dea0fd6).
- complete operation permission controls across frontends (241124a82cd4).
- add an interactive conversation grants panel (c514f5bdab7c).
- cli: guide first-run model setup before entering the TUI (cd32bb77f451).
- cli: discover provider models and review capabilities during setup (e1d7fc4a8620).
- cli: accept token units and use capability checkboxes (60c5e225b925).
- cli: streamline and localize model setup (8bf01a391332).
- cli: present model setup as replaceable pages (bbff42ea8b78).
- cli: expand provider setup and Chat compatibility (61dd8d673206).
- cli: complete provider protocol choices and defaults (ddf7f1059e41).
- background: unify stable stream-scoped work references (316e740de40f).
- tui: show per-turn time and usage beside activity phrases (84048dffc64b).
- tui: show call-scoped streaming token progress (30d0dd8774b7).

### Changed

- Replace terminal authorization y/n input with a bottom choice panel: Up/Down
  selects, Enter confirms, and Esc refuses. Refusal is selected by default;
  pending authorization preserves the chat draft and cursor without changing
  permission scope or audit behavior.
- Adopt Apache-2.0 and provide contribution, security-reporting, and support paths.
- Make `Cargo.toml` the formal version source. Development builds are visibly
  distinguished from release builds; commit counts no longer change the version.
- Use English Conventional Commits without a custom `Type:` trailer requirement.

### Fixed

- **Breaking:** split `fs-tools` into `fs-reader` / `fs-writer` and
  `skill-library` into `skill-consumer` / `skill-installer`. Read-only experts
  no longer inherit file mutation or skill installation; their tool catalogs
  reflect only active providers. Combined constructors and process entrypoints
  are removed. Custom assemblies and overlays require explicit migration; see
  [the migration guide](docs/development/capability-split-migration.md). This is not an OS
  sandbox and does not change runtime-owned persistence or network access.
- Preserve expert failures and cancellations in both foreground and background
  `ask` reports, including structured errors and child-ledger references. A
  missing reply is no longer reported as success; valid empty replies remain
  successful. Failed expert calls are not automatically retried.
- patch h2 and add supply-chain verification (b5f1761384d9).
- align the minimum Rust version with file locking (cafdc62f6146).
- correct command help and operational guidance (b3604403c8e2).
- allow exact commit comparison paths in repository API client (996e79574177).
- audit indirect advisories and replace unsound lru dependency (d8de7fcec32a).
- synchronize diverged histories through a reusable integration branch (7407dc109d22).
- deps: bump the compatible-rust group across 1 directory with 7 updates (0bbc88168cb3).
- deps: bump tungstenite from 0.28.0 to 0.30.0 (5590cead3602).
- preserve expert failures in parent ask reports (2c2e42e9a990).
- experts: defer occasional management tools (9e3a1724368d).
- experts: reject overlapping project and personal identities (cf906a4c3c9f).
- cli: preserve the existing exit completion prefix (7afb337029eb).
- cli: keep authorization wait animations redrawing (cf23d24adfdd).
- add permission hotkeys and reuse unchanged transcript layout (42d08cb892d9).
- keep approval details transient and expose grant choices (49b0ce828492).
- restore CI compatibility for operation permissions (c21f8ba93c32).
- deps: bump html5ever from 0.39.0 to 0.40.1 (ab93b5eac876).
- deps: bump base64 from 0.22.1 to 0.23.1 (42f92e3e35a8).
- deps: bump jsonschema from 0.49.2 to 0.58.5 (ed0b889571e6).
- deps: bump tree-sitter from 0.25.10 to 0.26.13 (b679d5d3cc7c).
- deps: bump libc (4ba5f9c4a346).
- responses: declare hosted search for trigger compaction history (2c2b31d96834).
- web: compare HTML break tags without ambiguous conversion (0761a574cde4).
- model: exclude non-tool interruptions from tool replies (c327a3e713d1).
- startup: exclusively create fresh TUI ledgers (269afe94bf4e).
- tabs: collect sessions after side startup failures (603ca5cfe8db).
- skills: preserve explicit invocation and reload content (f8a732b90230).
- skills: replace unmaintained YAML parser (1bb37ed68236).
- skills: keep YAML diagnostics free of source snippets (8e72f41c4c8b).
- anthropic: reject malformed and incomplete tool arguments (9da2f9bec3f1).
- deps: bump the compatible-rust group with 4 updates (052d0a58e455).
- deps: bump reqwest from 0.12.28 to 0.13.5 (2f8b6d64e792).
- deps: bump reqwest from 0.12.28 to 0.13.5 (4ba804df3f92).
- deps: preserve native TLS across reqwest upgrade (6b948e7ca56e).
- models: report malformed SSE data without releasing tool calls (b28dfbb7f03d).
- loop: consume each model call outcome once (59ee683aacb0).
- loop: preserve outcome ownership during recovery (55ec5771aace).
- setup: retain diagnostics when terminal display fails (1f386c1b114d).
- cli: retain per-task stream ownership in background panel (5cb531a59954).
- background: tolerate derived alias cache publication failure (be42c7eea394).
- tui: preserve table columns when wrapping replies (19a1e3d867a1).
- tui: align table metrics and preserve reading anchors (4e250216bf81).
- tui: show interrupted turn outcomes in the status line (de6fb7961ea7).
- tui: consume separators at full-width table wraps (db0d417575d9).
- tui: keep queued wakes from acknowledging chat input (34df542a8fee).
- tui: preserve waiting guidance beside turn summary (7dafa824940f).
- tui: resume queued input summaries after older turn endings (c6a1d993f9d4).
- recovery: keep expected derived-cache misses quiet (df24ac14263d).
- tui: show queued input only after model inclusion (fba94c31db3e).
- tui: keep input positions independent of grouping (5bd1e5e7e83b).
- recovery: treat absent caches as normal empty state (ab73390317ac).
- tui: distinguish idle input and preserve content positions (467f7999c19a).
- tui: keep separator anchors distinct from group headings (da6c73c05828).
- deps: bump jsonschema from 0.58.6 to 0.59.0 (838df45ac90e).
- deps: bump serde-saphyr from 1.3.0 to 2.0.0 (41f10221d2b1).
- deps: bump the compatible-rust group across 1 directory with 4 updates (f736306ae00b).
- web: disambiguate attribute names after parser update (0c855e8705e6).
- skills: preserve non-finite YAML rejection with serde-saphyr 2 (85794b5ec0c7).
- deps: bump tokio from 1.53.3 to 1.54.1 in the compatible-rust group (75757aff78d6).
- deps: restore advisory checks after exception expiry (88eab11982d2).
- deps: update ws for the frontend audit (c6ab3903fa76).

### Security

- Update the locked h2 dependency to 0.4.16 for RUSTSEC-2026-0258.
- Add dependency/source/license checks, pinned CI actions, and time-limited
  review records for existing transitive maintenance advisories.
- Document that tool execution is not a sandbox, interruption is not rollback,
  and retained or model-bound data can contain secrets.

### Breaking changes

- split expert file and skill capabilities (03af4828d4fa).
- experts: streamline management snapshots and follow-up actions (62fa0cede415).
- models: support local system prompt supplements (a4a167c0aaaf).
- context: wait for accepted compaction before continuing (5387007d079d).

