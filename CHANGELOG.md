# Changelog

## Unreleased

### Added
- Offline, read-only no-args `ares` "today" view (`Pick up` ranked by latest
  note time, changed/untracked file mtime, or last commit; `Needs you` reusing
  attention ranking, capped at 5; `Noted` for clean/overflow noted repos;
  remaining count line; setup hint exiting `0` when no roots are configured).
- Per-repository next-step notes (`ares note [TEXT | --clear]` and
  `--repo` / `-r` with case-insensitive name, prefix, full/relative path, or
  trailing path matching, unique `try:` disambiguation commands preserving
  shell-quoted text or `--clear`, and close-name suggestions). Stored in a
  standalone `repo_notes` table (schema v3), max 200 chars, canonical paths,
  never pruned with scans or sent to AI/GitHub.
- Repository discovery (`repos`, `status`, `scan`, `stale`, `recent`, skipping
  `.history` by default), report voices (`plain`, `cheerful`, `deadpan`), and
  SQLite scan history (`changes [--since DAYS]`, `history [NAME] [--days N]`).
- File indexing (`index`), FTS5 doc search (`files search`), and byte-verified
  duplicate detection (`files duplicates`) with sensitive-file metadata-only
  isolation.
- Opt-in GET-only GitHub queries (`github --online` including recent
  non-default-branch failing CI runs, `notifications [--all]`) and
  `[github] accounts` clone classification.
- Local Ollama AI layer (`ask`, `--dry-run`, `--explain`, `--alias`,
  `--show-rejected`) with deterministic facts and streaming statement
  verification.
- Background `watch` (offline only), hardened systemd user unit management
  (`service print-unit | install | uninstall`), and opt-in desktop alerts via
  `notify-send` (`[alerts]`, `alert_state` schema v4, `ares alerts test`).
- `ares ask -r` / `--repo <selector>` for instant single-repository status
  from code (branch, conflicts, uncommitted, unpushed, behind, last commit,
  commits on local branches via `git rev-list --count --branches`, parked
  state, and local note) with no model call unless `--explain` is passed, and
  executable `try: ares ask --repo <selector>` disambiguation lines.
- Optional Groq intent router (`ares ask --groq`, configurable via
  `[ai] groq_model`, default `openai/gpt-oss-20b`) calling Groq over HTTPS
  via `curl -q -K -` with key and body on stdin only, forced `R1`/`R2`
  aliasing in both `REPOS` and `QUESTION`, strict JSON schema, no automatic
  fallback either way, and `--explain` staying on local Ollama.
- Key management (`ares key set groq | status | remove groq`) using
  `secret-tool` (libsecret, 10s timeout), hidden terminal prompt restoring
  echo on Ctrl+C (`SIGINT`), shared key validation across `GROQ_API_KEY`,
  keyring, and `0600` non-symlink key file, and `gsk_` token redaction.
- Two-field JSON-schema intent router (`action` and `repo`) for non-shortcut
  `ares ask` questions (`repo_status`, `most_commits`, `fewest_commits`,
  `newest`, `oldest`, `most_uncommitted`, `fewest_uncommitted`, `neglected`,
  `attention`, `ci_status`, `open_prs`, `unsupported`), with a `Read as:` line,
  strict validation (invalid/truncated becomes `unsupported`; `repo` ignored
  unless `repo_status`), and code-computed rankings excluding other-account
  clones. `ci_status` and `open_prs` require `--online`, reuse `ares github`
  fetching, and list failed checks as `unknown`, never green. Zero rows are
  omitted only for `most_uncommitted` (`fewest_uncommitted` ties clean repos);
  "push" questions answered by last commit time print a plain note.
- `scripts/eval-routing.sh` (out of CI) to score 30 eval phrasings plus 10
  held-out phrasings against a real local Ollama model via a loopback proxy,
  saving raw replies and failure reasons, separating `unsupported` from wrong
  routes, and reporting time per question.
- `ares park` and `ares unpark` (with `--repo` / `-r`, matching like `note`),
  stored in a standalone `parked_repos` table (schema v5). Parked repos are
  never called stale or neglected (and AI facts mark them parked), while
  conflicts, uncommitted changes, and unpushed commits still show.
- Shell completions (`bash`, `zsh`, `fish`), `ares man`, `scripts/check.sh`, and
  `scripts/install.sh`.

### Changed
- `ares ask` prints the deterministic list immediately for attention questions
  and neglected/stale questions (excluding parked repos and `[github] accounts`
  other-account clones), and calls Ollama only when `--explain` is passed.
  Verification rejects calling any parked repo quiet, stale, or neglected, and
  rejects ungrounded comparisons and superlatives (such as `most`, `fewest`,
  `largest`, `oldest`, `maximum`). Summary wording and docs now state plainly
  that ids, numbers, repo names, and claim words are matched rather than
  claiming meaning is checked, and cannot-answer replies are stated plainly.
- Shared 80-column table styling across `repos`, `github`, `ask`, and bare
  `ares` (`NO_COLOR` disables colour only; untrusted text is sanitized before
  colour; behind-only other-account clones are omitted from attention lists).
- Fused per-repository `git` passes, bounded parallel `gh` requests
  (`MAX_NETWORK_WORKERS = 8`), and added delayed single-line progress on stderr
  when stderr is a TTY.
- Removed `online_every` GitHub fetching from `ares watch` (old configs still
  load with an ignored notice).
- Reorganized documentation under `docs/` and split `src/app.rs` into one
  module per command group under `src/app/`.
- Updated `rusqlite`, `serde`, and `serde_json` for RustSec advisories.

### Fixed
- Kept `Store::open_existing` read-only without chmod or file creation when
  schema is current, and added non-migrating `Store::open_read_only`.
- Distinguished refused Git filter drivers (`RunError::Refused`) from signal
  termination.
- Made `ares github --online` exit `1` when all lookups fail.
- Stopped `main.rs` from holding `stderr.lock()` across `app::run`, fixing a
  deadlock when `StderrProgress` writes to a TTY from worker threads.
- Expanded attention question phrasing checks and rejected model statements
  with unnamed repo citations or mismatched claim/fact kinds.
- Fixed singular/plural wording in `changes`, `history`, and `index`.
- Fixed tilde pattern matching in `scripts/install.sh` so `~/...` paths pass
  validation.
