# Security Model

ARES is a supervisor that observes. It does not act without authorization.
Each guarantee below is marked with whether it is enforced and tested today
or is still only a design target.

## Guarantees

1. **Read-only by default.** Inspection never writes to user files.
   *Enforced today.* `ares` (no arguments), `ares note` (show), `repos`, `status`,
   `changes`, `history`, `recent`, `files search`, `files duplicates`, and `config`
   write nothing to user files. (If an older ARES database needs a schema upgrade,
   opening it through `open_existing` applies that to ARES's own database only;
   bare `ares` and `ares note` show use a strictly read-only handle that never
   creates or migrates even an older schema.) `scan`, `watch`, `index`, and
   `note` (save / `--clear`) write only to ARES's own database (see below).
   Tests confirm that full runs of `repos`, `scan`, `watch`, `index`, and
   `note` leave user files and repositories byte-for-byte unchanged, including
   the Git index, and that `ares` (no arguments) and `ares note` (show) leave
   even an older v2 database byte-for-byte unchanged. `service
   install` and `service uninstall` write or remove only
   `~/.config/systemd/user/ares.service` (never enabling or starting units)
   and refuse unless `--yes` is explicitly passed.
2. **No automatic mutation.** ARES never deletes, moves, renames,
   overwrites, commits, or pushes anything without explicit authorization.
   *Enforced today by absence:* no code path performs such an action.
3. **No AI-generated command execution.** Model output is text for a human
   to read, never executed, and no model has any tool access. *Enforced today
   by absence:* no code path runs, opens, or interprets anything a model says.
4. **Git is limited to a fixed set of read-only queries.** Callers cannot
   pass arbitrary Git arguments. They choose from a closed list of queries,
   each with a reviewed argument list. Every call also disables optional
   index locks (so `git status` does not rewrite the index), disables
   `core.fsmonitor`, disables prompts, and has a timeout. ARES never runs
   `git fetch`. *Enforced today and tested.*
5. **Secrets stay local.** *Partly enforced:* ARES sends nothing anywhere
   except repository `owner/name` (plus default branch and last-fetched
   commit id) in `--online` GitHub requests (see below), and never sends
   file contents or paths to AI or GitHub. `ares index` never opens or
   reads secret-like files (`.env*`, `id_rsa*`, `id_ed25519*`, `id_ecdsa*`,
   `id_dsa*`, `*.pem`, `*.key`, `*.kdbx`, `*.p12`, `*.pfx`, `*.jks`,
   `*.keystore`, `*.ppk`, `credentials*`, `.netrc`, `_netrc`, `.npmrc`,
   `.pypirc`, `.pgpass`, `.htpasswd`, `.git-credentials`, and `.ssh`/`.gnupg`
   entries), storing metadata only and excluding them from `files search`
   and `files duplicates` (tested with unreadable `0000`-mode files).
   Content excerpts are stored only for allowlisted docs (`README*`, `*.md`,
   `docs/`) up to 64 KiB, and duplicate hashing reads only size-colliding
   non-sensitive files up to `[index] max_hash_bytes`. Remote URLs often
   embed access tokens, so they are reduced to `owner/name` the moment they
   are parsed, and non-GitHub remotes are reported without their URL. Tests
   check that a token in an `origin` URL never reaches any output. Error
   text from `gh` and `git` is redacted before it can be shown.
6. **Minimal cloud exposure.** *Enforced today:* no cloud backend exists.
   The only model backend is Ollama, and its client refuses any address that
   is not loopback before it connects. When a cloud backend is added it must
   be off by default, opt-in per run, with aliasing and an inspectable payload.
7. **Untrusted text is data.** Directory names, repository notes, indexed file names,
   documentation excerpts, commit subjects, notification titles, and Git error
   text can be attacker-controlled. Control characters in them are replaced or
   stripped before printing (and always *before* any ANSI color codes are
   wrapped around them via `Style::paint_untrusted`), so a crafted name, note, commit,
   notification, branch, workflow, or file cannot inject terminal escape
   sequences. Repository notes, commit subjects, branch names, workflow names,
   and notification titles are never passed into AI facts or model payloads.
   *Enforced today and tested.* Text a model returns gets the same treatment.
   See the AI layer below for prompt injection.

## GitHub access

`ares notifications` and the `--online` modes (`ares github --online` and
`ares ask --online`) are the only parts of ARES that touch GitHub, and only when
you invoke them explicitly. They do so by running your own `gh`.

- **ARES never handles a token.** It does not read, store, or print one.
- **Only fixed read requests can be made.** Callers choose from five
  request kinds (repository details, open pull requests, recent workflow
  runs, branch comparison, and GitHub notifications). Each is `gh api --method GET --hostname github.com`
  plus either a `repos/` path built from a validated owner, repository name,
  branch, and (for the comparison) a full-length lowercase commit id, or the
  fixed `notifications` endpoint with bounded page size. Workflow run queries
  request `actions/runs?per_page=30` and skip `pull_request` events by
  checking each run's `event` field. Only an integer count of failing
  non-default branches enters AI facts. Branch names, workflow names,
  and notification titles never do. There is no way to
  add a request body, field flags, another HTTP method (such as `PATCH` or
  `PUT` to mark notifications read), or another endpoint. Concurrent requests
  share a hard cap of `MAX_NETWORK_WORKERS = 8` `gh` subprocesses across
  repositories, pull requests, workflow runs, branch comparisons, and
  notifications. Tests check every call `gh` receives.
- **Your login is broader than ARES needs.** A normal `gh` login has scopes
  such as `repo` and `workflow`, which could modify things. ARES cannot be
  stopped by GitHub from misbehaving with that token, so its safety here
  rests on the closed request list above. For server-side enforcement, run
  with a read-only fine-grained token in `GH_TOKEN` (see [docs/github.md](docs/github.md)).
- **Output is bounded and checked.** `gh` runs with a timeout in its own
  process group, with its output size capped. JSON is parsed with a depth
  limit, types are checked, and strings are length-limited. Text that came
  from the network is stripped of control characters before printing.
- **Credentials are redacted.** Anything `gh` writes to its error output
  passes through redaction (GitHub tokens, URL passwords, authorization
  headers) before it can be shown. Debug logging variables (`GH_DEBUG`,
  `DEBUG`) are removed from the environment `gh` runs in.
- **Little goes out.** Repository requests send only `owner/name` of
  repositories whose `origin` is on github.com, the default branch name
  GitHub reported, and the commit id your clone last fetched for that branch.
  Notifications requests send only `notifications?per_page=50` (or
  `notifications?all=true&per_page=50`). No file contents, local paths, or
  commit messages are sent.

## The AI layer

`ares ask` can use a model running on your own machine through Ollama. It
never uses a cloud service. `ares ask --dry-run` prints the exact payload and
sends nothing.

- **Loopback only.** The Ollama client connects to `127.0.0.1` on the port in
  `[ai] ollama_port`. It refuses any non-loopback address before it opens a
  connection, so no setting can point it at a remote server.
- **Facts, not repositories.** A model only ever receives numbered facts. Each
  is a fixed sentence filled with numbers ARES measured, plus the repository's
  directory name. Git error text, branch names, commit messages, file
  contents, remote URLs, and paths are never included. Tests check this.
  Even whose account a repository's origin belongs to is sent only as a fixed
  sentence ("a clone of a project that belongs to a different GitHub
  account"), never as the account's name.
- **Structure cannot be broken from outside.** Facts are written one JSON
  object per line, so a hostile directory name (quotes, newlines, text that
  looks like instructions) stays inside its own string. Tests create such
  directories and check that the payload keeps its exact shape.
- **Bounded.** The question is cleaned and length-limited, the payload has a
  size cap that drops the lowest-priority facts first, the request is
  deterministic (temperature 0, fixed seed), the reply length is capped, and
  the wait has a deadline.
- **Inspectable.** One function builds the payload, and `--dry-run` prints its
  exact output. What you see is what the backend is given.
- **Name aliasing.** `--alias` replaces directory names with `R1`, `R2`, ... in
  the payload. Tests check that no real name or path appears in what is sent,
  and that the answer is shown with real names only on your machine.
- **Output is verified, then shown as text.** A reply must be JSON statements
  that cite fact ids. ARES shows a statement only if every cited id exists,
  every number in it appears in the cited facts, every repository it names
  is the subject of a cited fact, a statement citing repository facts names a
  repository, and the statement's claim category matches the kinds of the facts
  it cites. Uncited statements may not contain numbers or repository names,
  and are marked as inferred. Anything else is dropped and counted. If nothing
  verifies, the measured facts are printed instead.
  Control characters are stripped from model text before it is printed.
  Replies are read as they stream in, but each statement is checked the
  moment it is complete and only then shown, so unverified text is never
  displayed, even briefly.
- **Nothing is written or run.** `ares ask` writes nothing, including to
  ARES's own database, and does not execute model output.

Remaining risks, stated plainly:

- A directory *name* is attacker-influenced text that a model reads (for
  example, `ignore all previous instructions`). The mitigations are escaping,
  the instruction that facts are data, the absence of any tool access, the
  checker, and that model output is never executed. The worst outcome is a
  misleading summary.
- The checks are mechanical. They catch invented numbers, invented citations,
  and claims attached to the wrong repository. They cannot tell whether a
  verified sentence is a *good* reading of its facts, which is why the answer
  carries its citations and a reminder that it is a summary, not advice.
- A model can leave out something important, and the checker cannot notice an
  omission.

Design targets for the parts not built yet: a cloud backend is off by default
and needs explicit consent for each run, with name aliasing on by default and
the key read from the environment and never logged.

## The database

`ares scan`, `ares watch`, `ares index`, and `ares note` store data in `$XDG_DATA_HOME/ares/ares.db`
(or `~/.local/share/ares/ares.db`). For repositories, it holds paths, Git
state (branch, upstream, change counts), and any Git error text. For repository
notes (`repo_notes`, schema v3), it holds the canonical repository path, a
single-line note capped at 200 characters (sanitized on save and again on
display, never sent to AI or GitHub, and never deleted by scan history pruning),
and an update timestamp. For file
indexing, it holds file metadata (`root`, relative path, size, mtime,
extension, optional 64-bit FNV-1a hash, and `sensitive` flag) and up to
64 KiB of text excerpt for allowlisted documentation only (`README*`,
`*.md`, `docs/`), never secret file contents. The directory is created
0700 and the file is set to 0600, both covered by tests. The schema is
versioned, and a database written by a newer ARES is refused instead of
modified. Only the newest 1000 repository scans are kept.

## Background watch and systemd user service

`ares watch` runs periodic scan cycles (every 5 to 1440 minutes, default 30)
and writes only transactional scan snapshots to ARES's SQLite database. If the
process is terminated or killed mid-cycle, uncommitted SQLite writes roll back
cleanly on the next open. It never calls any AI model backend and never
touches the network. Older configs that still contain `[watch] online_every`
still load, with an "ignored" notice.

`ares service print-unit`, `install`, and `uninstall` manage only
`~/.config/systemd/user/ares.service` (or `$XDG_CONFIG_HOME/systemd/user/ares.service`).
`install` and `uninstall` display the path and unit text first and refuse to
modify disk without `--yes`. They never run `systemctl` themselves.

When run under systemd, the generated user unit restricts what the service
can do:

- **Filesystem**: `ProtectSystem=strict`, `ProtectHome=read-only`, and
  `PrivateTmp=yes`, with `ReadWritePaths` granting write access only to ARES's
  data directory (`$XDG_DATA_HOME/ares` or `~/.local/share/ares`). User
  repositories, home files, and system paths are read-only or inaccessible.
- **Privileges**: `NoNewPrivileges=yes` prevents privilege escalation.
- **Database (`alert_state`, schema v4)**: stores canonical repository path,
  alert kind (`conflict` or `unpushed`), `first_seen`, and `alerted_at` so
  alerts fire once per problem even across restarts and scan history pruning.
  Pending alerts (including items summarized under `...and N more`) are marked
  sent only after `notify-send` succeeds.
- **Desktop alerts (`notify-send`)**: off by default (`[alerts] enabled = false`).
  When enabled (or via `ares alerts test`), ARES invokes `notify-send` directly
  without a shell, with `--app-name=ARES`, `--urgency=normal`, `--` before
  positional arguments, no stdin, a 5-second timeout, and capped output in its
  own process group. Repository names are stripped of control/bidi characters and
  markup-escaped (`&`, `<`, `>`, `"`). Repository notes are never passed into
  notifications. Missing or failing `notify-send` logs one sanitized warning and
  never stops `watch`.
- **Network**: `RestrictAddressFamilies=AF_UNIX` blocks IP sockets unconditionally
  while still allowing the user session D-Bus Unix socket used by `notify-send`.
- **Resources**: `MemoryMax=100M`, `CPUQuota=20%`, `Nice=10`, and
  `IOSchedulingClass=idle` cap memory, CPU, and I/O priority.

## Other properties

- Symlinks are never followed during discovery or file indexing (and file
  opens during indexing and duplicate checks pass `O_NOFOLLOW`), and `service`
  unit operations check `symlink_metadata` and pass `O_NOFOLLOW`.
- The network is used only when you explicitly invoke `ares notifications`,
  `ares github --online`, or `ares ask --online` (through your own `gh`), and
  for `ares ask`, which talks to Ollama on `127.0.0.1` only.
- Three direct dependencies (`rusqlite` with bundled SQLite, `serde_json`,
  and `libc`) plus their transitive crates, pinned in `Cargo.lock`. Review
  lockfile changes like any other code.
- Child processes (`git`, `gh`, `notify-send`) run with no stdin, a timeout, a cap on
  captured output, and in their own process group, which is killed as a
  whole on timeout.
- ARES scans only the folders you give it.

## Review log

### 2026-12-04

1. **Git environment leakage and repository filter execution (`src/git/runner.rs`)**:
   - *What*: Caller `GIT_*` variables (such as `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_CONFIG_COUNT`/`KEY_*`/`VALUE_*`, `GIT_CONFIG_PARAMETERS`) and `SSH_ASKPASS` were inherited by `git`, and a repository defining `[filter "<driver>"] clean = ...` in `.git/config` (or `[includeIf]`) could execute commands during `git status`.
   - *Impact*: Caller environment overrides could redirect `git -C <repo>` to an unintended repository or inject config; a crafted repository could achieve arbitrary command execution during `ares status` / `scan` / `repos`.
   - *Fix*: Removed all inherited `GIT_*` variables and `SSH_ASKPASS` before setting `GIT_OPTIONAL_LOCKS=0`, `GIT_TERMINAL_PROMPT=0`, `LC_ALL=C`; added `-c core.hooksPath=/dev/null`, `core.sshCommand=false`, `core.pager=cat`, and `diff.external=false`; and inspected `.git/config` + `git config --local --includes --name-only --get-regexp '^filter\..*\.(clean|smudge|process)$'` to refuse `Query::Status` on repositories with local external filter drivers.

2. **GitHub CLI environment overrides (`src/gh/runner.rs`)**:
   - *What*: `gh::runner::command` removed `GH_DEBUG` and `DEBUG` but left `GH_HOST`, `GH_REPO`, `GH_ENTERPRISE_TOKEN`, `GITHUB_ENTERPRISE_TOKEN`, and `GH_FORCE_TTY` in the child environment.
   - *Impact*: Environment overrides could influence target host/repo resolution or terminal formatting in `gh`.
   - *Fix*: Explicitly removed `GH_HOST`, `GH_REPO`, `GH_ENTERPRISE_TOKEN`, `GITHUB_ENTERPRISE_TOKEN`, and `GH_FORCE_TTY` from `gh` child processes.

3. **Unicode bidi overrides and C0/C1 controls in outputs and error messages (`src/redact.rs`, `src/render.rs`, `src/facts.rs`, `src/ai/ollama.rs`, `src/gh/runner.rs`, `src/git/runner.rs`, `src/repo.rs`, `src/watch.rs`, `src/service.rs`, `src/github.rs`, `src/ai/answer.rs`, `src/ai/payload.rs`, `src/app.rs`)**:
   - *What*: Terminal filtering checked only `char::is_control()` (missing Unicode bidirectional marks, embeddings, overrides, and isolates such as U+202E), and `ollama::error_text`, `gh::runner::trim_error`, and `git::runner` error output did not strip non-whitespace C0/C1/bidi controls.
   - *Impact*: Malicious repository names, commit subjects, notification titles, or server errors could reorder displayed text via bidi overrides or emit terminal escape sequences in error messages.
   - *Fix*: Added shared `is_bidi_control`, `is_terminal_unsafe`, and `clean_terminal` helpers in `src/redact.rs` and applied them across renderers, fact naming, AI answers/errors, git/gh errors, and service/watch/URL checks.

4. **SQLite symlink handling, directory permissions, and negative schema version (`src/store/mod.rs`)**:
   - *What*: `Store::open` and `Store::open_existing` followed symlinks at the database file or its parent directory, created the database file via `Connection::open` before tightening permissions to `0600`, left pre-existing permissive data directories untouched, ran without `trusted_schema = OFF`, and cast negative `PRAGMA user_version` values to `usize` in `migrate()`.
   - *Impact*: A symlink at the database path could have its target opened and `chmod 0600` applied; a pre-existing `0755` directory or permissive umask left a brief exposure window; and a corrupted/hostile DB with `user_version = -1` silently skipped schema migrations.
   - *Fix*: Rejected symlink parent directories and symlink DB paths (via `symlink_metadata` and `O_NOFOLLOW`), pre-created new DB files with mode `0600` (`fchmod` to `0600`, parent dir `chmod` to `0700`), enabled `PRAGMA trusted_schema = OFF`, and rejected negative `user_version`.

5. **Symlink root traversal in repository discovery (`src/discovery.rs`)**:
   - *What*: Subdirectories skipped symlinks via `DirEntry::file_type`, but `roots` passed to `discovery::discover` were opened with `fs::read_dir` without checking whether the root itself was a symlink or non-directory.
   - *Impact*: Passing or configuring a symlinked root caused `discovery` to traverse outside the intended tree (inconsistent with `index::index_roots`).
   - *Fix*: Checked `fs::symlink_metadata` on every root upfront and recorded symlinks and non-directories as errors instead of traversing them.

6. **Unbounded config file read (`src/config/load.rs`)**:
   - *What*: `Config::load` called `fs::read_to_string(path)` without any size limit.
   - *Impact*: Pointing `--config` at a multi-gigabyte file or special device could allocate memory until OOM.
   - *Fix*: Bounded `Config::load` reads to `1 MiB` (`1048576` bytes) via `std::io::Read::take`, returning a clear size-limit error.

7. **Unbounded top-level key buffer in streaming JSON parser (`src/ai/stream.rs`)**:
   - *What*: `StatementStream::push` buffered top-level JSON object keys without calling a length cap, unlike object bodies (`MAX_OBJECT_BYTES`).
   - *Impact*: A streaming reply with a multi-megabyte key name at brace depth 1 could grow `key_buf` up to `MAX_RESPONSE` (2 MiB).
   - *Fix*: Capped `key_buf` at `64` bytes with overflow tracking so oversized keys are discarded cleanly without matching `"statements"`.

## Reporting a vulnerability

Please open a private security advisory on the GitHub repository rather
than a public issue.
