# GitHub access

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

## Do I need to fetch?

ARES reads where your clone last saw `origin`'s branches (`git for-each-ref`,
local only) and asks GitHub how its default branch compares with that commit.
The phrases you may see:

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

## Notifications

`ares notifications` queries `GET /notifications` (bounded to one page of 50;
use `--all` to include read threads) and never modifies thread state. It needs
the classic `notifications` scope (`gh auth refresh -s notifications`). When a
token lacks access or hits HTTP 401, 403, 404, or rate limits, ARES prints an
actionable error without storing or exposing tokens.

For the full security model around GitHub calls, see
[SECURITY.md](../SECURITY.md).
