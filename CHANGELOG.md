# Changelog

All notable phases of ARES are summarized here in chronological order from the
repository's commit history (`0.0.1`).

## Phase 1: Core supervision, storage, and file indexing

- Initialized the dependency-free CLI (`repos`), TOML-subset configuration loader,
  repository discovery with symlink and exclusion rules, and read-only Git runner
  (`--no-optional-locks`, closed query enum, bounded timeouts/output) with
  porcelain v2 parsing, control-character sanitization, and report voices
  (`plain`, `cheerful`, `deadpan`).
- Added bounded parallel Git inspection (`git.max_parallel` scaling with CPU
  threads) and `ares status` plus `scripts/measure.sh`.
- Added bundled SQLite storage (`rusqlite`, schema v1) with versioned
  migrations, 0700/0600 permissions, and scan retention (`ares scan`), followed
  by `ares changes` to diff the last two recorded scans without creating a
  database when absent.
- Added schema migration v2, `[index]` configuration, `ares index` (respecting
  `.git`, excluded directories, symlinks with `O_NOFOLLOW`, sensitive file
  metadata-only isolation, and 64 KiB doc excerpts with FTS5), `ares files
  search`, `ares files duplicates` (FNV-1a pre-filter plus byte confirmation),
  and `scripts/measure-index.sh`.

## Phase 2: GitHub awareness and history

- Added GitHub remote URL parsing (`owner/name` only, discarding embedded
  credentials) and local `ares github` classification (`serde_json`, `proc.rs`,
  `redact.rs`).
- Added strictly GET-only `gh` runner and opt-in `ares github --online` for
  open pull requests, open issues, latest CI runs, and default-branch fetch
  comparisons (`ares github --online` and `OriginRefs`).
- Added stale-repository detection (`ares stale`, `[stale] days`) and offline
  multi-branch recent commits (`ares recent [--limit N]`) with sanitized
  commit subjects isolated from AI payloads.
- Added strictly GET-only `ares notifications [--all]` and an optional unread
  notification count fact (`unread_notifications`), handling 401, 403, 404, and
  rate-limit errors defensively.
- Added read-only temporal history queries, pure streak/persistence/branch-hop
  analysis, `ares history [NAME] [--days N]`, `ares changes --since DAYS`, and
  the numeric `dirty_for` fact.

## Phase 3: Local AI layer

- Added numbered, priority-ordered measured facts (`src/facts.rs`), JSON-escaped
  size-capped prompt construction (`ares ask --dry-run`), loopback-only HTTP
  streaming, local Ollama backend (`[ai]` settings, `--model`), citation/number/
  repository answer verification (`src/ai/answer.rs`), `[github] accounts`
  origin ownership filtering, streaming statement verification, and optional
  typing display (`[ui] animate`).
- Evaluated real local Ollama models (`scripts/eval-ask.sh`, `docs/ai-evaluation.md`)
  and tightened prompt/fact clarity without relaxing answer verification.
- Documented the optional cloud backend architecture in `docs/decisions/0001-cloud-backend.md`
  (design only; unimplemented).

## Phase 4: Background watch and systemd service

- Added `ares watch [--interval MINUTES]` and `[watch]` config (`interval_minutes`)
  with an injectable clock loop and transactional snapshots (offline only;
  older configs containing `online_every` are still accepted and ignored with
  a notice).
- Added `ares service print-unit | install [--yes] | uninstall [--yes]` producing
  a hardened systemd user unit (`NoNewPrivileges`, `ProtectSystem=strict`,
  `ProtectHome=read-only`, `ReadWritePaths` scoped to data dir, `PrivateTmp`,
  `RestrictAddressFamilies`, `MemoryMax=100M`, `CPUQuota=20%`), verified with
  `systemd-analyze --user verify` and measured over 10 minutes via
  `scripts/measure-watch.sh`.

## Hardening, CI, and CLI discoverability

- Added `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, CI workflows
  (`.github/workflows/ci.yml`), and upgraded `rusqlite` to `0.41.1`
  (`libsqlite3-sys` `0.39.1`) to resolve `RUSTSEC-2026-0459`, updating MSRV to
  Rust `1.89`.
- Completed a test-first security review (`SECURITY.md` review log): cleared
  `GIT_*` and `GH_*` environment overrides, blocked repo-local Git `filter.*`
  execution during `status`, stripped C1 and Unicode bidi controls across all
  outputs/errors, enforced symlink/permission/negative-version checks in
  `Store`, refused symlink roots in discovery, bounded config reads and stream
  key buffers, and added deterministic seeded random-input tests across parsers.
- Added `ares completions bash|zsh|fish`, `ares man`, installation docs, and
  this changelog driven by a single CLI specification table.

## Attention, output styling, and performance

- Added deterministic attention ranking (`conflicted` → failing CI → `unpushed`
  → `uncommitted` → `behind`, unreadable separately) with non-default-branch
  failing CI detection (`actions/runs?per_page=30`, `event` filtering, latest
  per `(branch, workflow_id)`, 30-day window; branch/workflow names kept local
  only, never in AI payloads).
- Updated `ares ask` to print the ranked attention list immediately without
  waiting for Ollama, gating local Ollama wording behind `--explain`, and
  tightened answer verification to reject unnamed repo citations and
  claim/fact-kind mismatches.
- Added shared aligned column formatting and terminal styling (`NO_COLOR`
  disables colour only; Unicode symbols on UTF-8 TTY with ASCII fallback;
  untrusted text sanitized before colour). Attention table fits in 80 columns
  with non-zero counts only, `uncommitted` label, expanded repo names, and
  behind-only other-account clones excluded.
- Fused per-repo `git` inspection passes, bounded concurrent `gh` requests
  (`MAX_NETWORK_WORKERS = 8`) with notifications fetched in parallel, and
  added delayed single-line progress output on stderr TTY.
- Skipped `.history` folders during discovery by default.
- Added the offline, read-only no-args `ares` "today" view (`Pick up` with
  conflicts first, `Needs you` reusing the attention ranking capped at 5 other
  repositories, one-line remaining count, and a setup hint when no scan roots
  are configured), keeping `ares help` and `--help` unchanged.
- Fixed a deadlock when `StderrProgress` wrote to a TTY while `main()` held
  `stderr.lock()`.
- Added opt-in desktop alerts in `ares watch` via `notify-send` (`[alerts]
  enabled = false`, `[alerts] unpushed_days = 3` counted from when ARES first
  saw the unpushed work, not from the commit date), persistent `alert_state`
  table (schema v4), duplicate-name path disambiguation, combined notifications
  excluding note text, once-per-outage error logging, one-line alert count
  logging for `journalctl`, and `ares alerts test`. Kept the systemd user unit
  hardening unchanged (`RestrictAddressFamilies=AF_UNIX` permits D-Bus).
- Extended `ares note --repo` / `-r` to accept full, relative, and trailing
  paths (such as `group/webshop`) so top-level and nested clones are both
  selectable. Ambiguous matches print a unique `try:` command per repository
  checked against the current directory, preserving shell-quoted note text or
  `--clear`.
- Updated bare `ares` `Pick up` ranking to use the latest of note saved time,
  modification time across up to 200 changed/untracked files (no symlinks,
  deleted files skipped, future timestamps clamped to now), and last commit,
  showing `noted`, `edited`, or `committed` and allowing clean repos with a
  note.
- Added `--repo NAME` / `-r NAME` to `ares note` to show, save, or clear notes
  from any directory, matching discovered repositories case-insensitively with
  unique-prefix support, listing paths when ambiguous, and suggesting close
  names when unmatched.
- Added per-repository next-step notes (`ares note [TEXT | --clear]`, schema
  v3 standalone `repo_notes` table, 200-char limit, canonical path matching,
  never pruned with scans, never sent to AI/GitHub, warning when outside scan
  roots or skipped by discovery). Bare `ares` and `ares note` (show) open the
  database strictly read-only without creating or migrating older schemas;
  clean/pushed and overflow noted repos appear in a dedicated `Noted` section.
