# Skills

[Guides](README.md) · [简体中文](skills.zh-CN.md)

A skill is a folder with instructions for one kind of task in a file `SKILL.md`, and maybe scripts and references beside it. The model sees the name and one line about each skill, and loads the instructions when a task fits. You can start one yourself with its name after a slash, such as `/code-review`.

## Install one

```sh
lattice skill add https://github.com/acme/skills --path code-review
```

Lattice gets it into a temporary folder and runs nothing of it. Then it shows you:

- all of its `SKILL.md`, behind a bar at the left, with characters written out that a terminal does not show;
- the names of its other files, with those marked that look like scripts, and the folder where you can open them before you answer (of more than 30, the scripts first, and how many more there are);
- where it is from, with the commit;
- what did not come along, what Lattice does not support, and which skill of the same name in this project it comes before.

After your `y` it is installed for all of your projects, exactly as you saw it. The source can also be a folder on this machine.

| Option | What it does |
|---|---|
| `--path FOLDER` | The folder of the skill in the source. Without it, Lattice names the folders if there are several. |
| `--ref NAME` | A branch, a tag or a commit. Without it, the newest state. |
| `--project` | Copies the skill to `.lattice/skills` of this project instead. From then on it is a part of the project, and these commands leave it alone. |

Git runs without your own settings and passwords. Clone a private repository yourself and give the folder. The same goes for repositories with submodules or files in Git LFS, and for those with more than 100 MiB or 10,000 files. A skill may have 1,000 files and 50 MiB, no file of it more than 5 MiB, and its `SKILL.md` at most 256 KiB.

**Install only what you trust.** The model does what a skill says, with everything that Lattice may do. `Write`, `Edit` and `Fetch` do not ask you. The other files of a skill are only named here, and `SKILL.md` can send the model to them, or to a web page that can change at any time.

## List, update, remove

```sh
lattice skill list
lattice skill update code-review
lattice skill remove code-review
```

- `list` names all skills, where they are from, and those that are not used, with the reason.
- `update` gets the skill again from where it was, shows what is different, and asks. If you or somebody else changed `SKILL.md` on this machine, it shows all of the new text. Nothing is updated by itself.
- `remove` takes away a skill that was installed this way. It names your own changes in it, which are lost, and asks.

Conversations that are open may have to be opened again to see a change.

## Where skills are

| Folder | Whose |
|---|---|
| `~/.lattice/skills` | Yours, for all projects |
| `.lattice/skills`, `.agents/skills`, `.claude/skills` | The project's |

Yours come first. If a project has one of the same name, yours is used, so a repository cannot replace a skill that you use. It also means that you do not get your team's version. `list` says which ones are hidden.

`~/.lattice/skills.lock.json` records where each installed skill is from and what each of its files was. A skill that has changed since is not used until you update or remove it, and neither is one of the project with that name. The caches that Python leaves (`__pycache__`) and the `.DS_Store` of the Finder do not count, and are not installed. This finds mistakes and most quiet changes, but not one in such a cache, which Python runs in place of the script. It does not stop a program that runs with your account.

You can also make a skill yourself: put a folder with a `SKILL.md` into `~/.lattice/skills`. It has no record and is yours to change.

Skills of a project are used without a question, like its rules. `lattice -p --ignore-project` leaves them out and keeps yours.

## Who may start a skill

A skill can say in its `SKILL.md` who starts it:

- `disable-model-invocation: true`: only you, with its name after a slash. The model does not see it.
- `user-invocable: false`: only the model.

For what else Lattice understands of the format, see [Skill compatibility](skill-compatibility.md).

## When the model wants to install one

You can ask for it in a conversation: "find a skill for code reviews and install it". Lattice fetches the skill first and runs nothing of it. Then a card asks you. It has the same as `lattice skill add` shows: where the skill is from, the other files with those that look like scripts, what Lattice does not support, and the whole `SKILL.md`. Page through it with PgUp and PgDn. What the skill or the model says stands behind a bar, `│`; the rest is from Lattice.

- **Yes** installs exactly what the card shows, in `~/.lattice/skills`. The model can use it at once, unless the skill says that only you start it.
- **No**, an interruption, or the end of Lattice leaves nothing but the record in the conversation. After a restart you are not asked again. If Lattice is killed, what it fetched stays in a hidden folder in `~/.lattice/skills` until something is installed later. No skill is loaded from there.
- You are asked about each skill. `/permission on` does not answer for you, and you cannot allow it for the whole conversation.
- A skill that you have already is not replaced. Use `lattice skill update`.
- An address that the model gives has to be a public one, and Lattice does not follow it to another. This needs Git 2.37 or newer. Behind a proxy, Lattice can only check what the address says. If the file tools are kept to a folder, a skill on this machine has to be in it. A command that you type yourself has none of these limits.

With `lattice -p`, for experts, and in an assembly of your own from before, the model cannot show you a card. It gets the command to give to you, or what your assembly says.

Two ways around this remain: the model can write a skill into the current project with `Write`, which does not ask, and while `/permission on` is active, it can copy one into `~/.lattice/skills` with `Run`.
