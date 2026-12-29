# Security Model

This document lists what ARES enforces today, along with known limits and
remaining risks.

## Guarantees

1. **Read-only by default.** `ares` (no arguments), `ares note` (show),
   `repos`, `status`, `changes`, `history`, `recent`, `stale`, `files search`,
   `files duplicates`, and `config` do not write to user files. `scan`,
   `watch`, `index`, `note` (save or `--clear`), `park`, and `unpark` write
   only to ARES's own database. `ares` (no arguments), `ares stale`,
   `ares note` (show), and `ares unpark` (pre-check) use a strictly read-only
   handle that never creates or migrates even an older schema.
   (`open_existing`, used by read commands such as `changes`, `history`,
   `files search`, and `files duplicates`, never creates a database, though it
   upgrades an older ARES database schema if one exists.) `service install` and
   `service uninstall` touch only `~/.config/systemd/user/ares.service` (or
   `$XDG_CONFIG_HOME/systemd/user/ares.service`) and require `--yes`.
2. **No automatic mutation.** ARES has no code path that deletes, moves,
   renames, overwrites, commits, or pushes user files or repositories.
3. **No AI command execution.** Model output is plain text with no tool access
   and is never executed, opened, or interpreted.
4. **Closed read-only Git queries.** Callers choose from a fixed enum of Git
   queries with reviewed argument lists. Every call disables optional index
   locks, `core.fsmonitor`, hooks, ssh, pager, external diffs, prompts, and
   inherited `GIT_*`/`SSH_ASKPASS` variables, and refuses `git status` on
   repositories with local external filter drivers. ARES never runs `git fetch`.
5. **Secrets stay local.** Only `owner/name` (plus default branch and
   last-fetched commit id) is sent in `--online` GitHub requests. `ares index`
   stores metadata only for secret-like files (`.env*`, SSH/GPG keys and dirs,
   `*.pem`, `*.key`, `*.kdbx`, `*.p12`, `*.pfx`, `*.jks`, `*.keystore`,
   `*.ppk`, `credentials*`, `.netrc`, `_netrc`, `.npmrc`, `.pypirc`, `.pgpass`,
   `.htpasswd`, `.git-credentials`), never reads or hashes them, and excludes
   them from `files search` and `files duplicates`. Content excerpts (up to
   64 KiB) are stored only for allowlisted docs (`README*`, `*.md`, `docs/`),
   and duplicate hashing reads only size-colliding non-sensitive files up to
   `[index] max_hash_bytes`. Remote URLs are reduced to `owner/name` on parse
   so embedded tokens are dropped; non-GitHub remotes omit their URL. Error
   text from `git` and `gh` is redacted before display.
6. **Local AI by default; opt-in Groq router only.** Local Ollama on
   `127.0.0.1` is the default backend, and its client refuses non-loopback
   addresses before connecting. Only passing `ares ask --groq` explicitly
   contacts `https://api.groq.com/openai/v1/chat/completions` over HTTPS for
   intent routing, with no automatic fallback either way. `--explain` always
   stays on local Ollama.
7. **Untrusted text is data.** Repository names, notes, indexed file names,
   doc excerpts, commit subjects, branch and workflow names, notification
   titles, and error messages have control and Unicode bidi characters stripped
   or replaced before printing, and before ANSI color codes are added via
   `Style::paint_untrusted`. Notes, commit subjects, branch names, workflow
   names, and notification titles never enter AI facts or payloads.

## GitHub access

Only `ares notifications`, `ares github --online`, and `ares ask --online`
contact GitHub, through your own `gh` login.

- ARES never reads, stores, or prints your token.
- Only five fixed `gh api --method GET --hostname github.com` requests exist:
  repository details, open pull requests, recent workflow runs
  (`actions/runs?per_page=30`, skipping `pull_request` events by checking
  `event`), default-branch comparison, and notifications (`per_page=50`).
  Only an integer count of failing non-default branches enters AI facts.
- Concurrent requests share a hard cap of `MAX_NETWORK_WORKERS = 8` `gh`
  subprocesses.
- A normal `gh` login has broader scopes than ARES needs. GitHub cannot
  enforce ARES's read-only behavior unless you pass a fine-grained read-only
  token in `GH_TOKEN` (see [docs/github.md](docs/github.md)).
- `gh` runs with `GH_DEBUG`, `DEBUG`, `GH_HOST`, `GH_REPO`,
  `GH_ENTERPRISE_TOKEN`, `GITHUB_ENTERPRISE_TOKEN`, and `GH_FORCE_TTY`
  removed, in its own process group, with a timeout and capped output. JSON
  parsing is depth-limited and typed. Error output is redacted.
- No file contents, local paths, or commit messages are sent to GitHub.

## AI layer

`ares ask` talks only to Ollama on `127.0.0.1` (`[ai] ollama_port`).
`ares ask --dry-run` prints the exact payload and sends nothing.

- **Facts only.** Each fact is a fixed sentence with measured numbers and the
  repository's directory name. Git error text, branch names, workflow names,
  notes, commit messages, file contents, remote URLs, and paths are never
  included. Clones of other accounts are described only as belonging to
  another account, without that account's name.
- **Structured and bounded.** Facts are one JSON object per line, so hostile
  directory names stay escaped inside their string. Question length, payload
  size, reply size, and timeout are bounded; sampling is deterministic
  (temperature 0, fixed seed).
- **Aliasing.** `--alias` replaces repository names with `R1`, `R2`, ... in
  the payload and restores real names only on your machine.
- **Verification.** Streaming `--explain` statements are filtered before
  display and dropped if any cited id is missing, any number is absent from
  cited facts, a named repo is not the subject of a cited fact, a repo-fact
  citation names no repo, a claim category does not match cited fact kinds, a
  parked repo is called quiet/stale/neglected, or a comparison/superlative
  (such as `most`, `fewest`, `largest`, `oldest`, `maximum`) is absent from
  cited facts. Overall meaning is not verified, and output states that
  plainly. Uncited statements may not contain numbers or repo names and are
  marked inferred. When the facts cannot answer a question, ARES says so
  plainly.
- **Intent routing.** Non-shortcut `ares ask` questions send only the
  question and sanitized repo names (aliased with `--alias`, never notes or
  file contents) to Ollama under a closed two-field JSON schema (`action` and
  `repo`; `repo` is ignored unless `action` is `repo_status`). Invalid or
  truncated output becomes `unsupported`. Code validates repo names and
  computes every answer.
- **Opt-in Groq routing (`ares ask --groq`).** This is a new way data leaves
  the machine. It sends only the aliased prompt (exact discovered repo names
  replaced with `R1`, `R2`, ... in both `REPOS` and `QUESTION`) and strict JSON
  schema (`additionalProperties: false`, all fields including nullable `repo`
  required) over HTTPS (`--proto =https --tlsv1.2`) to `api.groq.com` via
  `curl -q -K -`. Both the `Authorization` header and the JSON body are passed
  on stdin, never in process arguments. Notes, file contents, commit messages,
  branch names, workflow names, remote URLs, and paths are never sent.
  `--groq --dry-run` prints the request with the key redacted and does not read
  any key or call `curl`. `--explain` always stays on local Ollama.
- **Groq API key handling (`ares key` and `--groq`).** Lookup order is
  `GROQ_API_KEY`, system keyring (`secret-tool`, attributes `service ares key
  groq`, 10-second timeout), then `$XDG_CONFIG_HOME/ares/groq_key` (default
  `~/.config/ares/groq_key`, opened with `O_NOFOLLOW`, regular file only,
  refused if `mode & 0o077 != 0`). All three sources share one validator that
  strips trailing `\r`/`\n` and rejects empty keys, whitespace, quotes,
  backslashes, and control characters. `ares key set groq` disables terminal
  echo and restores it on exit or Ctrl+C (`SIGINT`), passing the key to
  `secret-tool` on stdin only. `gsk_` tokens are redacted from error output.
- **Read-only.** `ares ask` writes nothing to disk or the database and never
  executes model output.

Remaining risks:

- With `--groq`, exact discovered repo names are replaced with `R1`, `R2`, ...,
  but misspelled repository names or other text typed inside the question
  leave the machine as typed.

- A directory name is attacker-influenced text read by the model (for example,
  prompt-injection text). Escaping, data framing, lack of tools, and
  verification limit the impact to a misleading summary.
- Verification is mechanical. It catches wrong numbers, bad citations,
  wrong-repo or mismatched claims, and ungrounded superlatives, not overall
  meaning, poor phrasing, or omitted items.

## Database, watch, alerts, and service

- **Database (`ares.db`)**: directory mode `0700`, file mode `0600`, symlink
  directory/file rejected with `O_NOFOLLOW`, `trusted_schema = OFF`, versioned
  schema (negative or newer versions refused). Holds scan history (up to 1000
  scans), file index metadata and up to 64 KiB excerpts for allowlisted docs
  only, standalone `repo_notes` (canonical path, max 200 chars, sanitized on
  save and display, never pruned with scans), standalone `alert_state`
  (canonical path, kind, `first_seen`, `alerted_at`), and standalone
  `parked_repos` (canonical path, `parked_at`, never pruned with scans).
- **`ares watch`**: offline only. Never touches the network or any AI backend.
  Older `[watch] online_every` keys load and are ignored with a notice.
- **Desktop alerts (`notify-send`)**: off by default
  (`[alerts] enabled = false`). Invoked directly without a shell, with
  `--app-name=ARES`, `--urgency=normal`, `--` before positional arguments, no
  stdin, a 5-second timeout, and capped output. Repo names are sanitized and
  markup-escaped (`&`, `<`, `>`, `"`). Notes never enter notifications.
  Pending alerts (including overflow items) are marked sent only after
  `notify-send` succeeds. Failures log one sanitized warning per outage.
- **Systemd user unit (`ares.service`)**: `install`/`uninstall` check
  `symlink_metadata`, use `O_NOFOLLOW`, require `--yes`, and never call
  `systemctl`. The unit sets `NoNewPrivileges=yes`, `ProtectSystem=strict`,
  `ProtectHome=read-only`, `ReadWritePaths` scoped to ARES's data dir,
  `PrivateTmp=yes`, `RestrictAddressFamilies=AF_UNIX` (blocks IP sockets while
  allowing the session D-Bus Unix socket), `MemoryMax=100M`, `CPUQuota=20%`,
  `Nice=10`, and `IOSchedulingClass=idle`.

## Other properties

- Discovery and indexing never follow symlinks. Indexing, duplicate checks,
  service unit operations, and `Today` changed-file mtime stats use
  `O_NOFOLLOW` or `symlink_metadata`. Config reads are capped at 1 MiB.
- Child processes (`git`, `gh`, `notify-send`) run with no stdin, a timeout,
  capped output, and in their own process group killed on timeout.
- Dependencies are pinned in `Cargo.lock` (`rusqlite` with bundled SQLite,
  `serde_json`, `libc`, and their transitive crates).
- ARES scans only the folders you configure or pass.

## Reporting a vulnerability

Open a private security advisory on the GitHub repository rather than a public
issue.
