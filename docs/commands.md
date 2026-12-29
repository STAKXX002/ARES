# Command reference

Where ARES keeps configuration and data:

- Config file: `$XDG_CONFIG_HOME/ares/config.toml`, or `~/.config/ares/config.toml`
  when `XDG_CONFIG_HOME` is unset.
- Database: `$XDG_DATA_HOME/ares/ares.db`, or `~/.local/share/ares/ares.db`
  when `XDG_DATA_HOME` is unset. Created only on write commands (`scan`,
  `watch`, `index`, `note` save, or `park`).
- Optional systemd user service unit: `~/.config/systemd/user/ares.service`
  (written only by `ares service install --yes`).

Optional shell completions and manual page (printed to stdout only; ARES never
writes them into your shell config or manpath):

```bash
ares completions bash   # or zsh, fish
ares man | man -l -
```

ARES scans nothing until you name a folder, either on the command line or in
the config file.

## Commands

| Command | What it does |
| --- | --- |
| `ares` | Offline "today" view: shows "Pick up" (the repository with the most recent activity across its note's saved time, up to 200 changed/untracked file mtimes without following symlinks and clamping future times to now, or its last commit; shows `noted`, `edited`, or `committed`, with conflicts listed first; clean repositories with a note are eligible), "Needs you" (up to 5 other repositories ranked by the attention logic, or a note when none else need attention / when unreadable repos or scan errors exist), "Noted" (any other repository with a saved note, including clean/pushed repos), and one line counting the remaining repositories. Prints a setup hint and exits `0` when no scan roots are configured. Opens ARES's database strictly read-only if present (never creates or migrates it). Never uses AI or network. |
| `ares note [-r\|--repo NAME] [TEXT \| --clear]` | Show, save/replace, or clear a next-step note (up to 200 characters) for the current repository or a discovered repository matched by `--repo NAME` / `-r NAME` (name, unique prefix, full/relative path, or trailing path such as `group/webshop`, case-insensitive). When ambiguous, prints a unique `try:` command for each match preserving your note text (shell-quoted) or `--clear`, checked against your current directory; suggests close names on no match. Matched by canonical path, stored only in ARES's database (`repo_notes`, never pruned with scans), never inside the repository, and never sent to AI or GitHub. Without `--repo`, warns if the repository is outside configured scan roots or skipped by discovery. |
| `ares park [-r\|--repo NAME]` | Mark the current repository (or one matched by `--repo` / `-r`) as deliberately on hold in ARES's database (`parked_repos`, never pruned with scans). Parked repositories are never reported as stale or neglected, while conflicts, uncommitted changes, and unpushed commits still show. Without `--repo`, warns if the repository is outside configured scan roots or skipped by discovery. |
| `ares unpark [-r\|--repo NAME]` | Remove the parked marker for the current repository (or one matched by `--repo` / `-r`). Checks read-only first so a missing or older database is never created or migrated when the repository is not parked. |
| `ares repos [--dirty] [--root PATH]... [PATH]...` | List repositories and their state. `--dirty` shows only those with uncommitted changes (plus any that could not be read). |
| `ares status [--root PATH]... [PATH]...` | Overview of which repositories need attention, grouped by reason: conflicted, uncommitted, unpushed, behind, unreadable. |
| `ares scan [--root PATH]... [PATH]...` | Same report as `status`, and also records a snapshot in ARES's database. Reports how the previous recorded scan compares in size and age. |
| `ares watch [--interval MINUTES] [--root PATH]... [PATH]...` | Background loop that records a scan snapshot every interval (default `30`, range `5` to `1440` minutes) into ARES's database. Offline only (no network, no LLM). With `[alerts] enabled = true`, sends one combined `notify-send` alert for new merge conflicts and unpushed work observed for at least `[alerts] unpushed_days` days (counted from when ARES first saw the work, not from the commit date), logging one line with the alert count. |
| `ares alerts test` | Send a sample desktop notification via `notify-send` (offline, never writes to repositories or the database). Works even when `[alerts] enabled = false`. |
| `ares service print-unit \| install [--yes] \| uninstall [--yes]` | Print a hardened systemd user unit (`print-unit`), or write/remove `~/.config/systemd/user/ares.service` (`install`/`uninstall`, refusing unless `--yes` is given after showing the path and contents). Never runs `systemctl` itself. |
| `ares changes [--since DAYS]` | Compare recorded scans: by default the last two scans, or with `--since DAYS` the oldest and newest scans inside that window. Reports new/removed repos, dirtiness changes, unpushed changes, branch switches, and readability changes. Read-only. |
| `ares history [NAME] [--days N]` | Summarize stored scan history over `N` days (default `30`): how many consecutive recent scans each repository has been dirty (and since when), whether unpushed commits persisted, and branch changes across the window. Offline and read-only. |
| `ares github [--online] [--root PATH]... [PATH]...` | Show which repositories have a github.com `origin`, as `owner/name`. By default this reads local git configuration only. With `--online` it also reports open pull requests, open issues, the latest CI run on the default branch (and failing latest runs on non-default branches within 30 days, skipping `pull_request` events), the last push, and whether GitHub has commits you have not fetched, using your `gh` login. |
| `ares notifications [--all]` | List GitHub notifications through your `gh` login, grouped by repository with counts first (unread only by default, or read and unread with `--all`). Strictly `GET` and never marks notifications as read. Requires explicit invocation. |
| `ares recent [--limit N] [--root PATH]... [PATH]...` | Show the newest `N` commits across local branches per repository (default `3`, max `50`). Commit subjects have control characters stripped and are never sent to facts or AI prompts. Offline and read-only. |
| `ares stale [--days N] [--root PATH]... [PATH]...` | List repositories whose newest commit (on any local branch) is at least N days old, longest-quiet first, with any uncommitted files or unpushed commits that suggest unfinished work. Default 90 days. Parked repositories are listed separately under `parked:`. Offline and read-only. |
| `ares ask [QUESTION] [-r\|--repo NAME] [--groq] [--model NAME] [--explain] [--dry-run] [--online] [--alias] [--show-rejected] [--root PATH]...` | Prints one `Read as:` line showing how the question was interpreted. With `--repo` / `-r`, prints one repository's full status from code (branch, conflicts, uncommitted, unpushed, behind, last commit, commits on local branches, parked state, and local note) with no model call unless `--explain` is passed. Attention and neglected/stale questions run as instant shortcuts with no model call. Other questions go through a two-field JSON-schema intent router (`action` and `repo`) on local Ollama (or Groq over HTTPS with `--groq`, forcing `R1`/`R2` aliasing; `--explain` always stays local). Code computes and prints every answer (other-account clones are excluded from rankings and GitHub checks). `ci_status` and `open_prs` require `--online` and list failed checks as `unknown`, never green. Invalid or truncated router output becomes `unsupported`. `--dry-run` prints the exact prompt or request (without any key) and sends nothing. See [ai.md](ai.md). |
| `ares key set groq \| status \| remove groq` | Manage the optional Groq API key in the system keyring via `secret-tool` (libsecret, 10s timeout). `set` reads from a hidden terminal prompt (restoring echo on Ctrl+C) or piped stdin and passes the key to `secret-tool` on stdin only. `status` reports whether a valid key exists and its source (`GROQ_API_KEY`, keyring, or `0600` key file) without ever printing the key. `remove` clears the keyring entry and notes if `GROQ_API_KEY` or a key file would still be used. |
| `ares index [--root PATH]... [PATH]...` | Index files under configured or given roots into ARES's SQLite database. Skips `.git`, excluded directories, symlinks, and model weights; records metadata only for secret-like files; stores up to 64 KiB of text for allowlisted docs. |
| `ares files search QUERY [--ext EXT] [--limit N]` | Search indexed filenames and allowlisted documentation excerpts using SQLite FTS5 (plus `LIKE` for paths). Never returns sensitive files. Read-only. |
| `ares files duplicates [--min-size N]` | Find duplicate files by size, 64-bit FNV-1a pre-filter hash, and byte-for-byte confirmation on disk. Default minimum size 1 byte. Read-only. |
| `ares completions bash \| zsh \| fish` | Print shell completions for `bash`, `zsh`, or `fish` generated from the CLI command specification. Prints to stdout only. |
| `ares man` | Print the `ares(1)` manual page in roff format, generated from the same command specification as `--help`. |
| `ares config` | Show the config file location and effective settings. |
| `ares help`, `ares version` | Usage and version. |

Global options: `--config PATH`, `--voice NAME`.

Exit codes: `0` success, `1` runtime or config error, `2` usage error.

## Voices

Reports can be worded in different styles. Pick one with `--voice` or
`[ui] voice`. The default is `plain`.

| Voice | Style |
| --- | --- |
| `plain` | Neutral, no flavor text. Best for scripts and bug reports. |
| `cheerful` | Warm and encouraging. |
| `deadpan` | Dry and understated. |

A voice may also add a closing remark to `changes`. A voice only chooses
words around the facts. The per-repository lines are identical for every voice,
read errors are always stated plainly, and tests enforce both rules.

## Output style and progress

`repos`, `github`, and the `ask` attention table (as well as bare `ares`)
share aligned columns and a consistent symbol/colour style:

- **Colour and symbols:** ANSI colours and Unicode symbols are enabled only
  when stdout is an interactive terminal and `TERM` is not `dumb`. Unicode
  symbols also require a UTF-8 locale; otherwise plain ASCII fallbacks
  (`[!]` / `[CI]` / `^` / `*` / `v` / `ok` / `ERR`) are used.
- **`NO_COLOR`:** When set to a non-empty value, `NO_COLOR` disables colour
  only. Unicode symbols remain on a UTF-8 terminal.
- **Attention table:** Fits within 80 columns, wrapping long details, showing
  only non-zero counts (for example, `13 modified` or `7 modified, 1
  untracked`), labeling dirty trees as `uncommitted`, and expanding the repo
  column into spare width. Clones of other accounts (`[github] accounts`) are
  not listed for being behind only, while their conflicts, uncommitted work,
  and unpushed commits are still shown.
- **Progress on stderr:** When stderr is a terminal and scanning or GitHub
  lookups take longer than 150 ms, `ares`, `stale`, `github --online`, and
  `ask` show a single-line progress counter (`Scanning repositories X/N`,
  `Checking GitHub X/N`) and clear it before exiting. Output stays in stable
  input order even though per-repo git inspection and `gh` requests run
  concurrently (up to 8 concurrent `gh` subprocesses).

## What "stale" means

`ares stale` goes by the date of the newest commit on any **local branch**,
not by file changes or GitHub activity. A repo is "active" if that commit is
newer than the threshold. Quiet does not mean abandoned: a finished project
is quiet too. The line also shows uncommitted files and unpushed commits,
because a quiet repo with loose changes is the likeliest unfinished work.
Commits that exist only on `origin` (fetched but not merged) do not count.

## What a repository line means

```text
StakML   main  12 changed (3 staged, 7 unstaged, 2 untracked), 2 ahead
```

All values come from `git status`, not from inference. "ahead" and "behind"
are relative to the upstream as of the last fetch. ARES never runs `git fetch`.

## Storage

`ares scan` records each scan in a SQLite database at
`$XDG_DATA_HOME/ares/ares.db`, or `~/.local/share/ares/ares.db`. It stores,
per repository: path, name, branch, upstream, ahead/behind counts, and the
change counts shown by `repos`. It stores no file contents. The directory
is created with mode 0700 and the file with 0600, and the newest 1000 scans
are kept. To remove all history, delete the file.

`repos` and `status` never create or touch the database. `ares` (no arguments),
`ares stale`, `ares note` (show), and `ares unpark` (when nothing is parked)
open an existing database strictly read-only without creating or migrating it.
`changes`, `files search`, and `files duplicates` only read it, and never
create it. `ares note "text"` writes notes to the standalone `repo_notes` table,
and `ares park` / `ares unpark` write to the standalone `parked_repos` table
(neither is pruned with scans).

## File indexing

`ares index` walks only the configured roots (or `--root` paths), never
following symlinks, and skips `.git`, `[scan] exclude_dirs`,
`[index] exclude_dirs`, and model weight files (`.safetensors`, `.gguf`,
`.ggml`, `.ckpt`, `.onnx`, `.pt`, `.pth`, `.weights`, `.tflite`, `.mlmodel`,
and `.bin`/`.h5`/`.hdf5`/`.pb` files of at least 1 MiB).

- **Incremental and bounded.** Files with unchanged size and nanosecond
  modification time are skipped without reading. Updates commit in batches
  of 500 so an interrupted or capped run (`[index] max_files` or
  `timeout_secs`) resumes on the next run. Deletions are pruned when a
  root finishes walking completely.
- **Sensitive files are never read.** Files matching secret-like patterns
  (`.env*`, `id_rsa*`, `id_ed25519*`, `id_ecdsa*`, `id_dsa*`, `*.pem`,
  `*.key`, `*.kdbx`, `*.p12`, `*.pfx`, `*.jks`, `*.keystore`, `*.ppk`,
  `credentials*`, `.netrc`, `_netrc`, `.npmrc`, `.pypirc`, `.pgpass`,
  `.htpasswd`, `.git-credentials`, and entries under `.ssh` or `.gnupg`)
  have only their metadata stored with `sensitive = 1`, are never opened
  or hashed, and are excluded from `files search` and `files duplicates`.
- **Content search.** Up to the first 64 KiB of non-binary text is stored
  only for allowlisted documentation (`README*`, `*.md`, and files under
  `docs/` or `doc/`). Bundled SQLite compiles with FTS5 enabled, so
  `ares files search` uses `file_excerpts_fts` (`unicode61` tokenizer) for
  content matches and `LIKE` for path matches (or when a query contains no
  alphanumeric tokens). File contents are never sent to AI or GitHub.
- **Duplicate detection.** Without adding any hash crate dependency,
  `ares index` groups non-sensitive files by size and computes a 64-bit
  FNV-1a hash (`0xcbf29ce484222325` / `0x0100000001b3`) only for files
  under `[index] max_hash_bytes` (default 64 MiB) that share a size with
  another file. `ares files duplicates` then compares candidate files
  byte-for-byte on disk before reporting any duplicate group.

## Background service (systemd)

To inspect the generated systemd user unit without modifying anything:

```bash
ares service print-unit
```

To install or remove `~/.config/systemd/user/ares.service`, pass `--yes` after
reviewing the displayed path and contents:

```bash
ares service install --yes
systemctl --user daemon-reload
systemctl --user enable --now ares.service
```

The unit executes `ares watch` with `NoNewPrivileges=yes`,
`ProtectSystem=strict`, `ProtectHome=read-only`, `ReadWritePaths` limited to
ARES's data directory (`$XDG_DATA_HOME/ares` or `~/.local/share/ares`),
`PrivateTmp=yes`, `RestrictAddressFamilies=AF_UNIX`, `MemoryMax=100M`, `CPUQuota=20%`,
`Nice=10`, and `IOSchedulingClass=idle`. When `[alerts] enabled = true`,
`notify-send` uses the user session D-Bus Unix socket, which
`RestrictAddressFamilies=AF_UNIX` already permits (no directives are loosened).
If your session does not export `DBUS_SESSION_BUS_ADDRESS` into the user
manager, run `systemctl --user import-environment DBUS_SESSION_BUS_ADDRESS`.
Note that ARES's data directory must
already exist (for example after one `ares scan`) for systemd to mount
`ReadWritePaths`. To remove it later:

```bash
ares service uninstall --yes
systemctl --user disable --now ares.service
systemctl --user daemon-reload
```
