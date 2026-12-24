# Take changes back

[Guides](README.md) · [简体中文](undo.zh-CN.md)

Lattice reworked a module, and three messages later you see that it went wrong with the second. `/undo` puts the files back to how they were before something you said.

## How

1. Type `/undo`. It lists what you said, the newest first, each with the number of files that were changed before you said the next.
2. Choose where to go back to, and press Enter. You see which files go back, which new ones are removed, which stay as they are and why, and which commands ran in the meantime. Nothing has changed yet.
3. Press `y`. The files go back, and the model is told of it with your next message.

The conversation stays as it is. While a turn runs, or commands or experts work in the background, `/undo` asks you to wait or to stop them first.

An undo is in the list of `/undo` too. Choose it to have everything as it was before the undo.

## What goes back

Only what `Write` and `Edit` changed, each file as a whole, to exactly what was in it before the first of these changes. If a command changed it before that, it keeps what the command did. A new file is removed, and with it the folders that were made for it, if they are empty.

A file stays as it is, and is named with the reason, if

- somebody else changed it since, you for example, or a command;
- it was larger than 8 MiB, or could not be read when it was changed;
- it is write-protected now;
- Lattice was stopped while it wrote the file, and it cannot be told whose the rest is. Then the place of the old content is named;
- the conversation is kept in one file, as older ones are.

What Lattice 0.4.0 or an earlier version changed is not known to `/undo`, so it is not named either.

## What does not

- **What commands did.** `cargo fmt`, `sed`, `git commit`, a push, an installation. The page before the yes lists the commands. A file that a command changed after `Write` or `Edit` counts as changed by somebody else.
- **What experts changed.** Their work is recorded in conversations of their own.
- **What was sent.**

Use Git for these, and for everything that you cannot lose.

## If it is interrupted

If Lattice or the machine stops halfway, nothing goes on by itself. When you open the conversation again, it says how many files went back. The same message in `/undo` goes on with the rest, and the entry of the undo takes back what was done.

## Where the old content is

In the folder `originals` of the conversation, readable only for you. It may hold secrets, such as an earlier `.env`, and it goes when the conversation is deleted.

An assembly of your own needs the component `file-undo`, with `ui.answer → undo.request` and `undo.wake → loop.input`, as in the output of `lattice assembly`.
