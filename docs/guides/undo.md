# Undo

[Guides](README.md) · [简体中文](undo.zh-CN.md)

Lattice reworked a module, and three messages later you see that it went wrong with the second. `/undo` goes back to before something you said: the files, the conversation, or both.

## How

1. Type `/undo`. It lists what you said, the newest first, each with the number of files that were changed before you said the next.
2. Choose where to go back to, and press Enter. You see what would happen, and nothing has changed yet. With Tab, or ← and →, you choose:
   - **Files and conversation**
   - **Only the conversation.** Files stay as they are now, and the model is told which ones are different from what it knows.
   - **Only the files.** The conversation goes on, and the model is told of it with your next message.
3. Press `y`.

While a turn runs, or commands or experts work in the background, `/undo` asks you to wait or to stop them first.

## The conversation

It is not cut. A new one goes on from before the message you chose, and the message is in the input again, for you to change and send. A page says what became of the files, and which ones are different now. It closes when you type on, or with `Esc`.

The conversation as it was is kept. Ctrl-O on that page goes back to it, and so does `/undo` and then Ctrl-O later, when there is nothing in the input. The model there is told which files the other conversation changed. `lattice --resume` with its name opens it as well. `lattice -c` opens the conversation that was made last, which is the new one, also after you went back from it.

The new conversation starts without what you had allowed for the first one, its timers and its watches. Side conversations stay with the first one. In them, and in conversations that are kept in one file, as older ones are, only files can go back. The model and the thinking level stay as they are now.

## Which files go back

Only what `Write` and `Edit` changed, each file as a whole, to exactly what was in it before the first of these changes. If a command changed it before that, it keeps what the command did. A new file is removed, and with it the folders that were made for it, if they are empty.

A file stays as it is, and is named with the reason, if

- somebody else changed it since, you for example, or a command;
- it was larger than 8 MiB, or could not be read when it was changed;
- it is write-protected now;
- Lattice was stopped while it wrote the file, and it cannot be told whose the rest is. Then the place of the old content is named;
- the conversation is kept in one file, as older ones are.

What Lattice 0.4.0 or an earlier version changed is not known to `/undo`, so it is not named either.

## What does not go back

- **What commands did.** `cargo fmt`, `sed`, `git commit`, a push, an installation. The page before the yes lists the commands. A file that a command changed after `Write` or `Edit` counts as changed by somebody else.
- **What experts changed.** Their work is recorded in conversations of their own.
- **What was sent.**
- **What was changed in another conversation.** If you go back a second time, the page names the files that you changed before the first time. They go back in the conversation where that happened.

Use Git for these, and for everything that you cannot lose.

## Take back an undo

If files went back, the undo is in the list of `/undo`, in the conversation in which you asked for it. Choose it to have the files as they were before. If the conversation went back too, press Ctrl-O first: the undo is in the one you left.

## If it is interrupted

If Lattice or the machine stops halfway, nothing goes on by itself. When you open the conversation again, it says how many files went back. The same message in `/undo` goes on with the rest, and the entry of the undo takes back what was done.

## Where the old content is

In the folder `originals` of the conversation, readable only for you. It may hold secrets, such as an earlier `.env`, and it goes when the conversation is deleted.

An assembly of your own needs the component `file-undo`, with `ui.answer → undo.request` and `undo.wake → loop.input`, as in the output of `lattice assembly`.
