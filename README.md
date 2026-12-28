# ARES

**Autonomous Runtime and Environment Supervisor**

A lightweight personal development environment supervisor for Ubuntu.
ARES inspects your local Git repositories and tells you what needs attention.

> Core principle: ARES observes deterministically, reasons selectively,
> and acts only with authorization.

## Status

Early development. Today ARES can discover Git repositories under folders
you choose, report their working-tree state, record scan snapshots in its
own SQLite database, index files for local search and duplicate checks, and
(only when you ask with `--online`) look up pull requests, issues, and CI
status on GitHub through your existing `gh` login. It can also answer
questions about your projects through a model running on your own machine
(Ollama), checking every answer against measured facts. Everything else
works offline. Only `ares scan`, `ares watch`, and `ares index` write scan or
index state, and only to ARES's own database (`ares service install` and
`uninstall` touch only `~/.config/systemd/user/ares.service` with `--yes`).

Not implemented yet: a cloud AI backend. See the roadmap.

## Installation

Build requirements: a Rust toolchain (`1.89` or newer), `git`, and a C compiler
such as `gcc` (`sudo apt install build-essential`). SQLite is compiled from
source via `rusqlite` with `bundled`, so the first build takes about a minute.

Install `ares` into Cargo's bin directory (`~/.cargo/bin` by default):

```bash
cargo install --path .
```

Or build without installing:

```bash
cargo build --release
./target/release/ares repos ~/code
./target/release/ares repos --dirty ~/code
```

ARES scans nothing until you name a folder, either on the command line or
in the config file.

Where ARES keeps configuration and data:

- Config file: `$XDG_CONFIG_HOME/ares/config.toml`, or `~/.config/ares/config.toml`
  when `XDG_CONFIG_HOME` is unset.
- Database: `$XDG_DATA_HOME/ares/ares.db`, or `~/.local/share/ares/ares.db`
  when `XDG_DATA_HOME` is unset. Created only on write commands such as `scan`,
  `watch`, or `index`.
- Optional systemd user service unit: `~/.config/systemd/user/ares.service`
  (written only by `ares service install --yes`).

Optional shell completions and manual page (printed to stdout only; ARES never
writes them into your shell config or manpath):

```bash
ares completions bash   # or zsh, fish
ares man | man -l -
```

## Commands

| Command | What it does |
| --- | --- |
| `ares` | Offline "today" view: shows "Pick up" (the repository with conflicted, uncommitted, or unpushed work that has the newest commit, with conflicts listed first), "Needs you" (up to 5 other repositories ranked by the attention logic, or a note when none else need attention / when unreadable repos or scan errors exist), "Noted" (any other repository with a saved note, including clean/pushed repos), and one line counting the remaining repositories. Prints a setup hint and exits `0` when no scan roots are configured. Opens ARES's database strictly read-only if present (never creates or migrates it). Never uses AI or network. |
| `ares note [TEXT \| --clear]` | Show, save/replace, or clear a next-step note (up to 200 characters) for the repository containing the current directory, matched by canonical path. Stored only in ARES's database (`repo_notes`, never pruned with scans), never inside the repository, and never sent to AI or GitHub. Warns if the repository is outside configured scan roots or skipped by discovery. |
| `ares repos [--dirty] [--root PATH]... [PATH]...` | List repositories and their state. `--dirty` shows only those with uncommitted changes (plus any that could not be read). |
| `ares status [--root PATH]... [PATH]...` | Overview of which repositories need attention, grouped by reason: conflicted, uncommitted, unpushed, behind, unreadable. |
| `ares scan [--root PATH]... [PATH]...` | Same report as `status`, and also records a snapshot in ARES's database. Reports how the previous recorded scan compares in size and age. |
| `ares watch [--interval MINUTES] [--root PATH]... [PATH]...` | Background loop that records a scan snapshot every interval (default `30`, range `5` to `1440` minutes) into ARES's database. Offline only (no network, no LLM). |
| `ares service print-unit \| install [--yes] \| uninstall [--yes]` | Print a hardened systemd user unit (`print-unit`), or write/remove `~/.config/systemd/user/ares.service` (`install`/`uninstall`, refusing unless `--yes` is given after showing the path and contents). Never runs `systemctl` itself. |
| `ares changes [--since DAYS]` | Compare recorded scans: by default the last two scans, or with `--since DAYS` the oldest and newest scans inside that window. Reports new/removed repos, dirtiness changes, unpushed changes, branch switches, and readability changes. Read-only. |
| `ares history [NAME] [--days N]` | Summarize stored scan history over `N` days (default `30`): how many consecutive recent scans each repository has been dirty (and since when), whether unpushed commits persisted, and branch changes across the window. Offline and read-only. |
| `ares github [--online] [--root PATH]... [PATH]...` | Show which repositories have a github.com `origin`, as `owner/name`. By default this reads local git configuration only. With `--online` it also reports open pull requests, open issues, the latest CI run on the default branch (and failing latest runs on non-default branches within 30 days, skipping `pull_request` events), the last push, and whether GitHub has commits you have not fetched, using your `gh` login. |
| `ares notifications [--all]` | List GitHub notifications through your `gh` login, grouped by repository with counts first (unread only by default, or read and unread with `--all`). Strictly `GET` and never marks notifications as read. Requires explicit invocation. |
| `ares recent [--limit N] [--root PATH]... [PATH]...` | Show the newest `N` commits across local branches per repository (default `3`, max `50`). Commit subjects have control characters stripped and are never sent to facts or AI prompts. Offline and read-only. |
| `ares stale [--days N] [--root PATH]... [PATH]...` | List repositories whose newest commit (on any local branch) is at least N days old, longest-quiet first, with any uncommitted files or unpushed commits that suggest unfinished work. Default 90 days. Offline and read-only. |
| `ares ask [QUESTION] [--model NAME] [--explain] [--dry-run] [--online] [--alias] [--show-rejected] [--root PATH]...` | For attention questions (e.g. "what needs attention?"), prints the ranked attention list immediately without calling Ollama; add `--explain` for optional local Ollama wording. Other questions ask Ollama using only numbered measured facts, verified before display (falling back to measured facts if Ollama is unavailable). `--dry-run` prints exactly what the model would receive and sends nothing. See "Asking questions" below. |
| `ares index [--root PATH]... [PATH]...` | Index files under configured or given roots into ARES's SQLite database. Skips `.git`, excluded directories, symlinks, and model weights; records metadata only for secret-like files; stores up to 64 KiB of text for allowlisted docs. |
| `ares files search QUERY [--ext EXT] [--limit N]` | Search indexed filenames and allowlisted documentation excerpts using SQLite FTS5 (plus `LIKE` for paths). Never returns sensitive files. Read-only. |
| `ares files duplicates [--min-size N]` | Find duplicate files by size, 64-bit FNV-1a pre-filter hash, and byte-for-byte confirmation on disk. Default minimum size 1 byte. Read-only. |
| `ares completions bash \| zsh \| fish` | Print shell completions for `bash`, `zsh`, or `fish` generated from the CLI command specification. Prints to stdout only. |
| `ares man` | Print the `ares(1)` manual page in roff format, generated from the same command specification as `--help`. |
| `ares config` | Show the config file location and effective settings. |
| `ares help`, `ares version` | Usage and version. |

Global options: `--config PATH`, `--voice NAME`.

Exit codes: `0` success, `1` runtime or config error, `2` usage error.

## Configuration

Optional. The file is `$XDG_CONFIG_HOME/ares/config.toml`, or
`~/.config/ares/config.toml`. A missing file means defaults.

```toml
[scan]
roots = ["~/code"]            # absolute paths or ~/...
max_depth = 6                 # 0 to 32
exclude_dirs = ["node_modules", "target"]   # replaces the built-in list

[git]
timeout_secs = 10             # 1 to 300
max_parallel = 4              # repositories inspected at once, 1 to 16
                              # default: your CPU thread count, between 2 and 8

[stale]
days = 90                     # quiet threshold for `ares stale`, 1 to 3650

[github]
accounts = []                 # your GitHub user and organization names, e.g. ["STAKXX002"]

[ai]
model = ""                    # Ollama model name, e.g. "qwen2.5:3b"; empty = none chosen
ollama_port = 11434           # local Ollama server, 1 to 65535 (127.0.0.1 only)
timeout_secs = 120            # how long to wait for an answer, 5 to 900
unload_after = false          # ask Ollama to free the model's memory after each answer

[ui]
voice = "plain"
animate = true                # type answers out as they are verified, on a terminal

[index]
exclude_dirs = [".pytest_cache", ".mypy_cache", ".tox", ".nox", ".next", ".nuxt", ".gradle", ".terraform", ".sass-cache", "bower_components"]
max_hash_bytes = 67108864     # 64 MiB max file size for duplicate hashing (0 to 1 GiB)
max_files = 100000            # max files visited per `ares index` run (1 to 1000000)
timeout_secs = 60             # time budget per `ares index` run (1 to 3600)

[watch]
interval_minutes = 30         # scan interval for `ares watch`, 5 to 1440
                              # (older `online_every` keys are still accepted and ignored)
```

Unknown keys are errors, so typos are caught rather than ignored. The
parser supports only the small TOML subset shown above (strings, integers,
`true`/`false`, and arrays of strings). The `[ai]` settings only describe
your own local Ollama; nothing in them turns on any network use beyond
`127.0.0.1`. `[github] accounts` is only compared with the owner in each
repository's `origin` URL, on your machine.

## Voices

Reports can be worded in different styles. Pick one with `--voice` or
`[ui] voice`. The default is `plain`.

| Voice | Style |
| --- | --- |
| `plain` | Neutral, no flavor text. Best for scripts and bug reports. |
| `cheerful` | Warm and encouraging. |
| `deadpan` | Dry and understated. |

A voice may also add a closing remark to `changes`. A voice only chooses
words around the facts. The per-repository lines are
identical for every voice, read errors are always stated plainly, and
tests enforce both rules.

## Output style and progress

`repos`, `github`, and the `ask` attention table share aligned columns and a
consistent symbol/colour style:

- **Colour and symbols:** ANSI colours and Unicode symbols are enabled only
  when stdout is an interactive terminal and `TERM` is not `dumb`. Unicode
  symbols also require a UTF-8 locale; otherwise plain ASCII fallbacks
  (`[!]` / `[CI]` / `^` / `*` / `v` / `ok` / `ERR`) are used.
- **`NO_COLOR`:** When set to a non-empty value, `NO_COLOR` disables colour
  only — Unicode symbols remain on a UTF-8 terminal.
- **Attention table:** Fits within 80 columns, wrapping long details, showing
  only non-zero counts (for example, `13 modified` or `7 modified, 1
  untracked`), labeling dirty trees as `uncommitted`, and expanding the repo
  column into spare width. Clones of other accounts (`[github] accounts`) are
  not listed for being behind only, while their conflicts, uncommitted work,
  and unpushed commits are still shown.
- **Progress on stderr:** When stderr is a terminal and scanning or GitHub
  lookups take longer than 150 ms, `stale`, `github --online`, and `ask`
  show a single-line progress counter (`Scanning repositories X/N`,
  `Checking GitHub X/N`) and clear it before exiting. Output stays in stable
  input order even though per-repo git inspection and `gh` requests run
  concurrently (up to 8 concurrent `gh` subprocesses).

## Asking questions (AI layer)

ARES is useful without any AI, and always will be. For attention questions
(common phrasings such as "what needs attention?" or "which repos need
attention?"), `ares ask` prints the deterministically ranked list
(conflicted, failing CI, unpushed, uncommitted, behind; unreadable repos shown
separately) immediately without waiting for Ollama. Pass `--explain` to also
ask a local model through [Ollama](https://ollama.com) to word the ranked
list; nothing leaves your computer. Other questions still use Ollama by
default, and print the measured facts if Ollama is unavailable.

One-time setup:

```bash
ollama pull qwen2.5:1.5b          # or any model you prefer
```

Then choose the model in `~/.config/ares/config.toml`:

```toml
[ai]
model = "qwen2.5:1.5b"
```

and ask:

```bash
ares ask "which projects need attention?" --root ~/projects            # instant ranked list, no Ollama
ares ask "which projects need attention?" --root ~/projects --explain  # add local Ollama wording
ares ask "which projects need attention?" --root ~/projects --online   # include GitHub facts
ares ask "what is neglected?" --model llama3.2:3b --alias --root ~/projects
```

`--model` overrides `[ai] model` for one run. The question is the only
positional argument, so paths go through `--root` (or `[scan] roots`).

Answers appear while the model is still writing: each statement is shown the
moment it has been checked, and on a terminal it is typed out a character at a
time (`[ui] animate = false` turns the typing off). Only statements that have
passed the checks are ever shown, so nothing unverified appears and then gets
taken back. If the model is cut off at its length limit, the statements it had
finished are still shown.

What you get back is a short list of statements, each followed by the fact
ids it rests on:

```
- StakHAL has 7 files uncommitted (6 unstaged, 1 untracked). [F7]
- StakOS has had no commit for 109 days. [F15]

Answered by qwen2.5:1.5b through Ollama on this machine; statements are checked against measured facts, this is a summary not advice.
```

How the answer is checked, before you see it:

- every cited id must be a real fact;
- every number in a statement must appear in the facts it cites;
- every repository it names must be the subject of a fact it cites, and a
  statement citing repository facts must name a repository;
- a statement's claim category must match the kinds of the facts it cites;
- a statement that cites nothing may not contain a number or a repository
  name, and is marked `(inferred, no fact cited)`.

Statements that fail are not shown. ARES says how many were rejected and why,
and `--show-rejected` also prints what the model actually said, so you can see
whether a rejection was a real mistake or the checker being strict.
If the model is unreachable or not configured, ARES says so and exits with an
error while still printing the measured facts (or the ranked attention list,
which is already on screen). If the reply
is unusable, or nothing in it verifies, ARES prints the measured facts
themselves instead, so `ares ask` is never worse than `ares status`.

These checks catch invented numbers, invented citations, and claims attached
to the wrong repository. They cannot judge whether a sentence is a good
reading of the facts, so treat the result as a summary, not advice, and use
the cited ids to look at the facts behind it. Small models make mistakes: a
1.5B model will have more rejected statements than a 7B one, and that is the
checker doing its job.

While it works, `ares ask` prints timings on stderr: how long the local scan,
GitHub, and the model each took, so a slow answer can be traced to its cause.
The first question after Ollama starts can be slow while the model loads.
`[ai] timeout_secs` (default 120) sets how long ARES waits, and
`unload_after = true` frees the model's memory after every answer (which makes
every question pay the loading time again). `--online` adds a few GitHub
requests per repository, so leave it off when you only want a quick local answer.

The wait before the first statement is the model reading the facts and writing
its first sentence, which is the part a faster model or a GPU speeds up. A model
cannot be made faster by fine-tuning it for this; a smaller or more heavily
quantized model, or one running on a GPU, is faster, at some cost in quality.

If many statements are rejected, try a larger model (`ollama pull qwen2.5:3b`,
then `--model qwen2.5:3b`) and use `--show-rejected` to see what it said.

### What a model receives

```bash
ares ask "which projects are neglected?" --dry-run --root ~/projects
```

prints the complete payload and sends nothing. It is built from numbered
**facts**, one fixed sentence each:

```
{"id":"F3","kind":"uncommitted","repo":"StakOS","text":"has 2 files uncommitted (0 staged, 0 unstaged, 2 untracked)."}
{"id":"F4","kind":"quiet","repo":"StakOS","text":"has been quiet for 107 days since its last commit."}
```

What goes in: counts and ages that ARES read itself (uncommitted files,
days continuously dirty from stored scans, unpushed commits, days since the
last commit, and with `--online`, GitHub pull request, issue, CI, fetch, and
unread notification counts), plus the repository's directory name.

What never goes in: file contents, commit messages, notification titles, branch names, git or `gh`
error text, remote URLs, or paths. Facts are fixed sentences filled with
numbers, so repository-controlled text cannot reach a model except the
directory name, which is JSON-escaped and length-limited.

`--alias` replaces directory names with `R1`, `R2`, ... in the payload; the
answer is shown with the real names again, and nothing real is sent.

Facts are numbered in priority order (conflicts and unreadable repos first), and
if there are too many, the lowest-priority ones are left out and counted.
### Clones of other people's projects

A cloned or forked project's last commit is usually someone else's, and its pull
requests and issues belong to its owner. To avoid calling such a project
"neglected", list your own accounts:

```toml
[github]
accounts = ["STAKXX002", "my-org"]
```

ARES then compares the owner in each repository's `origin` URL with your list
(ignoring case, and without any network access). A repository whose origin
belongs to someone else gets one fact saying it is a clone of another account's
project. Its quiet time and GitHub activity (pull requests, issues, CI, new
commits) are left out of what the model sees, `ares ask --online` does not look
it up on GitHub, and your local changes to it (uncommitted files, unpushed
commits) are still reported. The other account's name is never sent to the
model. Without `accounts`, nothing can be recognised as a clone, and `ares ask`
prints a tip when it finds repositories on GitHub. Other commands are unchanged.

Planned next: an optional cloud backend that is off by default.

## What "stale" means

`ares stale` goes by the date of the newest commit on any **local branch**,
not by file changes or GitHub activity. A repo is "active" if that commit is
newer than the threshold. Quiet does not mean abandoned: a finished project
is quiet too. The line also shows uncommitted files and unpushed commits,
because a quiet repo with loose changes is the likeliest unfinished work.
Commits that exist only on `origin` (fetched but not merged) do not count.

## What a repository line means

```
StakML   main  12 changed (3 staged, 7 unstaged, 2 untracked), 2 ahead
```

All values come from `git status`, not from inference. "ahead" and
"behind" are relative to the upstream as of the last fetch. ARES never
runs `git fetch`.

## Storage

`ares scan` records each scan in a SQLite database at
`$XDG_DATA_HOME/ares/ares.db`, or `~/.local/share/ares/ares.db`. It stores,
per repository: path, name, branch, upstream, ahead/behind counts, and the
change counts shown by `repos`. It stores no file contents. The directory
is created with mode 0700 and the file with 0600, and the newest 1000 scans
are kept. To remove all history, delete the file.

`repos` and `status` never create or touch the database. `ares` (no arguments)
and `ares note` (show) open an existing database strictly read-only without
creating or migrating it. `changes`, `files search`, and `files duplicates`
only read it, and never create it. `ares note "text"` writes notes to the
standalone `repo_notes` table (never pruned with scans).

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

## GitHub access

`ares github --online` runs `gh api --method GET ...` for a small fixed set
of read-only requests per repository (details, open pull requests, recent
workflow runs, and a comparison of GitHub's default branch with your last
fetch). Requirements: `gh` installed and logged in (`gh auth login`).
ARES never sees or stores your token. It only asks `gh` to make the calls.

For workflow runs, ARES requests `actions/runs?per_page=30`, skips
`pull_request` events by checking each run's `event` field, keeps the latest
run per `(branch, workflow_id)`, counts each failing branch once, and ignores
non-default-branch failures older than 30 days. Local output names failing
branches and workflows (sanitized), while AI facts receive only the count of
failing non-default branches. Requests run concurrently under a shared cap of
at most 8 `gh` subprocesses at once, with output kept in stable order.

Nothing goes online unless you pass `--online`. Only repositories whose
`origin` is on github.com are queried. Pull requests are counted from the
first page of 100, so a repository with more shows `100+`. GitHub Enterprise
hosts are not supported.

**Do I need to fetch?** ARES reads where your clone last saw `origin`'s
branches (`git for-each-ref`, local only) and asks GitHub how its default
branch compares with that commit. The phrases you may see:

| Phrase | Meaning |
| --- | --- |
| `origin/main in sync` | Your last fetch is GitHub's current tip. |
| `GitHub has N new commits, fetch needed` | Run `git fetch`. |
| `diverged from GitHub (...)` | Each side has commits the other lacks. |
| `GitHub is N behind your last fetch (history rewritten?)` | The branch was rewound or force-pushed. |
| `your last fetch of main is not on GitHub` | Your `origin/main` commit is unknown to GitHub. |
| `main never fetched` | No local copy of the branch to compare. |

ARES never runs `git fetch` itself.

If you want GitHub itself to enforce read-only access rather than relying on
ARES, run it with a fine-grained read-only token for that one command:

```bash
GH_TOKEN=<fine-grained token: metadata, issues, pull requests, actions: read> \
    ares github --online ~/projects
```

`ares notifications` queries `GET /notifications` (bounded to one page of 50;
use `--all` to include read threads) and never modifies thread state. It needs
the classic `notifications` scope (`gh auth refresh -s notifications`). When a
token lacks access or hits HTTP 401, 403, 404, or rate limits, ARES prints an
actionable error without storing or exposing tokens.

## Dependencies

Three direct dependencies, all pinned in `Cargo.lock`:

| Crate | Why |
| --- | --- |
| `rusqlite` (bundled SQLite) | scan history storage |
| `serde_json` | parsing the JSON that `gh` returns, with size limits and a depth limit |
| `libc` | one call, to kill a whole process group when a child times out |

They bring a small set of transitive crates (24 in total). Everything else,
including the config parser and argument parsing, is plain standard library.

## Safety

See [SECURITY.md](SECURITY.md) for the exact guarantees and which are
enforced today.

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
`Nice=10`, and `IOSchedulingClass=idle`. Note that ARES's data directory must
already exist (for example after one `ares scan`) for systemd to mount
`ReadWritePaths`. To remove it later:

```bash
ares service uninstall --yes
systemctl --user disable --now ares.service
systemctl --user daemon-reload
```

## Measuring resource use

```bash
scripts/measure.sh 200        # 200 repos, default parallelism
scripts/measure.sh 200 1      # same, one at a time
scripts/measure-index.sh 50000
scripts/measure-watch.sh 600 10
```

`scripts/measure.sh` creates throwaway repositories, runs `ares repos`, and
prints wall time and peak memory. Numbers depend on your machine, so measure
locally. Most of the time is spent starting one `git` process per repository,
which is why `max_parallel` helps.

`scripts/measure-index.sh 50000` creates a synthetic 50,000-file tree (mixing
`.rs` files, allowlisted `README_*.md` docs, and duplicate `.txt` files) in a
temporary directory and measures idle, indexing, search, and duplicate checks:

| Operation | Wall time | Peak RSS |
| --- | --- | --- |
| `ares version` (idle) | 0.00 s | 3,664 KB (~3.6 MB) |
| `ares index` (initial, 50,000 files) | 2.27 s | 15,636 KB (~15.3 MB) |
| `ares index` (incremental, no changes) | 0.34 s | 14,008 KB (~13.7 MB) |
| `ares files search` | 0.01 s | 7,600 KB (~7.4 MB) |
| `ares files duplicates` | 0.08 s | 10,604 KB (~10.4 MB) |

`scripts/measure-watch.sh 600 10` runs `ares watch --interval 5` over
10 minutes (`600.0 s`, 3 scan cycles over 5 throwaway repositories, 61 samples
every 10 s):

| Metric | Measured value |
| --- | --- |
| Median idle RSS (`VmRSS`) | 6,308 KB (~6.2 MB; range 6,288 to 6,416 KB) |
| Peak RSS (`VmHWM`) | 6,416 KB (~6.3 MB) |
| Total CPU time (user + sys + child `git`) | 0.060 s over 600.0 s (0.0100% avg) |
| Database size | 57,344 bytes |

## Development

Requires Rust 1.89 or newer (`rust-version = "1.89"` in `Cargo.toml`), `git`,
and a C compiler such as `gcc`.

```bash
cargo build
cargo test
```

The test suite creates throwaway repositories in temporary directories and uses
local fakes for `gh` and Ollama, so it requires no network access.

Before committing, run the checks that CI enforces on `ubuntu-latest`
([.github/workflows/ci.yml](.github/workflows/ci.yml)):

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

CI also builds and runs `cargo test` on the minimum supported Rust version
(1.89.0) and runs `cargo audit` as a non-blocking check.

## Roadmap

- [x] Phase 1: core
  - [x] Repo discovery, Git status parsing, read-only runner
  - [x] Config file, CLI, report voices
  - [x] Resource measurement script
  - [x] SQLite storage (scan history)
  - [x] Basic file indexing
- [x] Phase 2: GitHub awareness
  - [x] Identify GitHub repositories from local remotes
  - [x] Pull requests, issues, latest CI result, last push (through your `gh` login)
  - [x] Compare your last fetch with GitHub (fetch needed, diverged, rewritten)
  - [x] Stale-repository detection (`ares stale`)
  - [x] Recent commits (`ares recent`)
  - [x] Notifications (`ares notifications`)
- [ ] Phase 3: AI layer (local Ollama, optional Groq)
  - [x] Verified facts with stable ids
  - [x] Exact payload and `ares ask --dry-run`
  - [x] Local Ollama backend
  - [x] Checking that answers cite real facts
  - [x] `ares ask` answering questions
  - [x] Recognise clones of other accounts' projects (`[github] accounts`)
  - [ ] Optional Groq backend (off by default)
- [ ] Phase 4: background service and incremental monitoring
  - [x] Background loop (`ares watch`) and systemd user service (`ares service`)
  - [ ] Incremental monitoring
- [ ] Phase 5: advanced intelligence

## Known limitations

- Bare repositories are not detected.
- Paths are decoded as UTF-8 lossily, so names with invalid bytes show
  replacement characters.
- The fetch comparison covers the default branch only, and is only as fresh as
  your last `git fetch`. Branches other than the default are not compared.
- CI status is the latest run on the default branch only, and open issues
  are unknown (`?`) when a repository has 100 or more open pull requests.
- GitHub request limits apply. A run over many repositories uses up to
  four requests per repository.
- `changes` compares two point-in-time scans (the newest two, or oldest vs
  newest inside `--since DAYS`) rather than every intermediate transition;
  use `ares history` to see dirty duration streaks and branch changes across
  the window, and `ares stale` to measure commit inactivity.
- Paths are stored lossily as UTF-8 in the database as well.
- Only Linux has been tested.

## License

MIT. See [LICENSE](LICENSE).
