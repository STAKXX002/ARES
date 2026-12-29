# ARES

**Autonomous Runtime and Environment Supervisor**

Inspects local Git repositories on Ubuntu, shows what needs attention, and
keeps optional per-repository next-step notes in SQLite.

## What `ares` shows

Running `ares` with no arguments opens the offline, read-only "today" view:

```text
Pick up
  webshop  main  committed 2 hours ago  ^ 3 unpushed commits
    note: Check cart tax calculation before pushing

Needs you
  1  blog-engine  * uncommitted  5 modified
       note: Finish draft post about caching
  2  chess-bot    * uncommitted  2 modified, 1 untracked
  3  weather-cli  * uncommitted  1 untracked
  4  recipe-api   v behind       4 commits behind
  5  notes-app    v behind       1 commit behind

Noted
  dotfiles  main  (clean)
    note: Tag v1.2 after updating README

8 more repositories (1 needing attention, 7 clean).
```

## Install

Requires Rust `1.89` or newer, `git`, and a C compiler such as `gcc`
(`sudo apt install build-essential`). SQLite is compiled from source via
`rusqlite` with `bundled`, so the first build takes about a minute.

```bash
scripts/install.sh            # install or update (asks for scan folders if no config exists)
scripts/install.sh --service  # also install, enable, and restart the watch service
```

`scripts/install.sh` is safe to run repeatedly: it runs
`cargo install --path . --locked`, never overwrites an existing config, and
restarts `ares.service` if it is already running.

To update later:

```bash
git pull
scripts/install.sh
```

To install manually or build without installing:

```bash
cargo install --path . --locked
cargo build --release
./target/release/ares repos ~/code
```

## Daily quickstart

ARES scans nothing until you configure roots in
`$XDG_CONFIG_HOME/ares/config.toml` (default `~/.config/ares/config.toml`):

```toml
[scan]
roots = ["~/code"]
```

Then:

```bash
ares                          # today view (offline, read-only, no AI)
ares note "Finish docs"       # save/replace next-step note for current repo
ares note -r webshop "Ship"   # manage a note from any directory (--repo / -r)
ares note                     # show the saved note
ares note --clear             # remove the saved note
ares park -r webshop          # mark a repo deliberately on hold
ares unpark -r webshop        # remove the parked marker
ares repos --dirty            # list repositories with uncommitted changes
ares scan                     # record a snapshot in ARES's database
ares changes                  # compare the last two recorded scans
ares github --online          # opt-in GitHub PR, issue, CI, and fetch check
ares ask "what needs attention?"          # instant ranked list, no Ollama
ares ask "which repos are neglected?"     # instant stale/neglected list, no Ollama
ares ask --repo webshop                   # single-repo status from code, no Ollama
ares ask "what is neglected?" --dry-run   # inspect exact local AI payload
ares help                     # full usage (unchanged)
```

Everything works offline except `ares notifications` and commands passed
`--online` (through your existing `gh` login), plus `ares ask` talking to
Ollama on `127.0.0.1` only. Only `scan`, `watch`, `index`, `note`
(save/`--clear`), `park`, and `unpark` write to ARES's database; `service
install`/`uninstall` touch only `~/.config/systemd/user/ares.service` with
`--yes`.

## Documentation

- [Command reference](docs/commands.md): every command, voices, output style,
  storage, file indexing, systemd service, completions, and man page
- [Configuration](docs/configuration.md): `config.toml` options and defaults
- [AI layer](docs/ai.md): local Ollama, `--explain`, verification, and aliasing
- [GitHub access](docs/github.md): `--online`, CI checks, fetch status, and notifications
- [Development](docs/development.md): builds, CI, dependencies, and known limitations
- [Security model](SECURITY.md): enforced guarantees and review log
- [Changelog](CHANGELOG.md): summary of changes
- [License](LICENSE): MIT
