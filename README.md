# agya

A terminal tool for using several of **your own** Google accounts with the Antigravity CLI (`agy`). Each account gets its own AGY folder and Chrome profile. Linux only.

Not affiliated with or endorsed by Google.

## Before you use it

- Read the [Antigravity terms](https://antigravity.google/terms). On 2026-12-05 they allowed calling the CLI headless and forbade sharing, pooling or reselling entitlements across users. They did not clearly say whether one person may switch between their own accounts to get past quota limits. **You carry the risk of losing access.**
- Use only accounts that belong to you.
- Signing in is manual. agya never reads, copies or enters codes, passwords or tokens.

## Install

Needs Rust (`cargo`), the Antigravity CLI (`agy`) and Chrome or Chromium. No sudo. Run again to update.

```bash
git clone https://github.com/Zohaib8090/agya.git
```
```bash
./agya/install.sh
```

It puts `agya` in `~/.local/bin` and adds an **agya** entry to the app menu. Remove with `install.sh --uninstall` (accounts are kept).

## Use

```bash
agya
```

| Key | Action |
|---|---|
| a | add an account (next free `accNN`) |
| b | open its Chrome profile (sign in to Google yourself) |
| l | sign in to AGY yourself, then `/exit` |
| s | AGY session in a new window; repeat with other accounts to run several at once |
| h | AGY session in this terminal |
| → (right arrow) | list the saved conversations (the list is shared by all accounts); pick one with Enter, then pick the account to continue it on |
| c | continue the newest conversation on this account (press Enter) |
| u | tasks use this account first |
| n | note, e.g. which account it is |
| r / R | check quota of one / all |
| q | quit |

Headless task on an idle account with quota, for example from another coding agent:

```bash
agya run -- -p "TASK" --mode plan --sandbox --add-dir /path/to/project
```

Choose the account yourself (it never moves to another one):

```bash
agya run --account acc02 -- -p "TASK" --mode plan
```

Open a visible session in a new window and give it a first task (plan mode unless you add `--mode`):

```bash
agya session acc01 --window --dir /path/to/project --task "Review this project"
```

Exit codes: 3 means no account is available, 4 means AGY was denied an action or answered nothing. `agya help` lists the other commands.

## Web page and phone app

Every session agya starts (keys `h` and `s`, `agya session`) runs through agya, so the same live session can also be shown in a browser. Your terminal works as before, and you can type from either place.

```bash
agya web
```

Open the link it prints. The page is a terminal first:
- each running session is a tab at the top, shown edge to edge with a status line (account, folder, size, uptime);
- the session takes the size of the screen that typed last, like tmux: type on the page and it fits the page, type in the terminal and it fits the terminal again;
- the menu button opens a side panel with accounts (quota bars, reset countdown, status) and history (search, **Continue** on any account, which opens a new terminal window on your computer);
- the keyboard button shows keys (Esc, Tab, arrows, Ctrl+C, Enter) and a message box; phones show them by default.

The page starts no hidden sessions. Chrome and Edge offer to **install** it as an app (Install button, or the install icon in the address bar).

**Security.** Whoever can use the page can type into AGY, and AGY can run commands. So:
- It listens only on this computer (`127.0.0.1:8765`) unless you pass `--listen`.
- Every request needs the secret token in the printed link. After the first visit it is kept as a cookie that scripts cannot read. `agya web --new-token` makes a new one and old links stop working.
- Keep the link private.

**Phone, by Tailscale IP.** `agya web --listen tailscale` also listens on this computer's Tailscale address, so `http://100.x.y.z:8765/?t=TOKEN` works from your own devices (other networks, such as your Wi-Fi, still cannot reach it). Chrome only installs pages served over https as apps, so this way it stays a browser tab or a home-screen shortcut.

**Phone, as an installed app.** A phone can install the page only over https. With [Tailscale](https://tailscale.com) on both devices, keep `agya web` running and run:

```bash
tailscale serve --bg 8765
```

Then open `https://YOUR-COMPUTER.YOUR-TAILNET.ts.net/?t=TOKEN` on the phone (the same token as in the printed link). Not tried yet.

Other options: `--port N`, `--dir FOLDER` (where **Continue** opens new sessions; default is the folder you ran `agya web` in). Set `AGYA_PLAIN=1` to run sessions directly in the terminal without agya in between; they then do not show on the page.

## Move to a new or reset computer

Close all sessions, then save every AGY sign-in, with settings and conversations, to one file protected by a passphrase (`gpg`, AES-256). You type the passphrase into gpg; agya never sees it.

```bash
agya export ~/agya-backup.gpg
```

Copy the file somewhere that survives the reset. On the new system, install `agy` and agya, then:

```bash
agya import ~/agya-backup.gpg
```

```bash
agya status
```

- Anyone with the file and the passphrase can use your accounts. Never put it in git. Delete it once you have restored.
- Accounts that already exist are left unchanged.
- Browser profiles are not included, so sign in to Chrome again if you need it.
- Google may still ask for a new sign-in, for example if the saved one expired. Restoring on a different computer has not been tried yet.

## Which terminal opens

New session windows (`s`, `--window`) open in the terminal you are already using: agya looks up its own process tree for the terminal window it runs in. If it is not running in one (for example it was started from another program), it falls back to your system default. In order: your own setting, tmux, the terminal you are in, `xdg-terminal-exec`, `$TERMINAL`, the default recorded by KDE, GNOME or Xfce, `x-terminal-emulator`, and finally the first common terminal it finds.

If your terminal is one agya cannot ask to run a command, it says so and does not open a different terminal; use key `h` to run the session in the same window, or `agya terminal set`.

```bash
agya terminal
```

shows what it will use and why. To use a different one:

```bash
agya terminal set 'xfce4-terminal -x'
```

```bash
agya terminal reset
```

Linux only; Windows and macOS are not supported.

## How it behaves

- A task that runs out of quota moves to the next account only in `--mode plan`. Writing tasks are not repeated.
- `run` skips accounts that a session or another task is using.
- **Conversations are shared between accounts.** Each account keeps only its own sign-in; the conversations are stored once, so you can switch account and continue the same conversation (when a session ends, agya prints the conversation ID; then continue it elsewhere with key `c` (the newest is filled in), `agya session NAME --last`, or `agya session NAME --conversation ID`; `agya conversations` lists all; AGY's own `--continue` is not reliable across accounts). This is set up automatically when you add, sign in, open a session or run a task. For accounts you already use, run `agya share` once with no sessions open on them. If two accounts both had their own conversation list file, one is kept and the other is saved next to it as `*.before-sharing` (nothing is deleted); conversations stay reachable by their ID.
- Sessions have the account's folder as `HOME`; git settings are passed through, other home settings (ssh etc.) are not.
- Accounts are kept apart by a separate `HOME` and no session bus, so AGY stores each sign-in in that folder.
- `~/.local/share/agy-accounts` holds live sign-ins (owner only). Never share it, commit it or back it up off your computer.

## Status

Early. Twenty-eight tests run against a fake `agy` (including the web page: token, live screen, typing from the page); export and import were also tried with real `gpg` on test data. Tried with real AGY 1.5.25: several accounts signed in side by side, read-only `run`s, and new session windows in Konsole.

Not yet tested: the web page with real AGY, phone access through Tailscale, switching when a real quota runs out, new session windows in tmux, how long sign-ins last, installing in a virtual machine.

## Tests

```bash
cargo test
```

## Licence

[GPL-3.0-only](LICENSE). Copyright (C) 2026 Zohaib Baig. No warranty.

The web page includes [xterm.js](https://xtermjs.org) 5.5.0, MIT licence (`web/vendor/XTERM-LICENSE`).
