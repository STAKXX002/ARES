# Asking questions (AI layer)

ARES is useful without any AI, and always will be. For attention questions
(common phrasings such as "what needs attention?" or "which repos need
attention?"), `ares ask` prints the deterministically ranked list
(conflicted, failing CI, unpushed, uncommitted, behind; unreadable repos shown
separately) immediately without waiting for Ollama. The same instant path
handles neglected/stale questions (such as "which repos are neglected?" or
"what repos are stale?"), showing the deterministic stale report with parked
repositories and clones of other accounts (`[github] accounts`) separated into
their own lines. With `--repo NAME` (or `-r NAME`), `ares ask` prints one
repository's status directly from code (including its local note and commit
count on local branches) with no model call.

For any other question, `ares ask` sends only the question and sanitized
repository names (aliased as `R1`, `R2`, ... with `--alias`) to local
[Ollama](https://ollama.com) with a strict two-field JSON schema (`action` and
`repo`). Allowed actions:

- `repo_status` (uses `repo`, validated against discovered repositories;
  ambiguous names print `try: ares ask --repo <selector>` commands)
- `most_commits`, `fewest_commits`, `newest`, `oldest`, `most_uncommitted`,
  `fewest_uncommitted` (other-account clones are excluded from rankings; zero
  rows are omitted only for `most_uncommitted`, while `fewest_uncommitted`
  lists clean repos as tied for cleanest; questions mentioning "push" answered
  by commit date say so plainly)
- `neglected`
- `attention`
- `ci_status`, `open_prs` (require `--online`; failed lookups are listed as
  `unknown`, never green)
- `unsupported`

`repo` is ignored unless `action` is `repo_status`. Invalid or truncated
output becomes `unsupported`. Every answer begins with one `Read as:` line
showing how the question was understood, and is computed and printed by code.
Note that small models can confuse "least" with "most" uncommitted changes, so
check the `Read as:` line before relying on a ranking. Pass `--explain` to
also ask Ollama to word the note-free measured facts; nothing leaves your
computer. Notes are never sent to the model.

## Optional Groq router (`--groq`)

Local Ollama is always the default. If you explicitly pass `--groq`, ARES
sends only the aliased routing prompt (`R1`, `R2`, ... in both `REPOS` and
`QUESTION`) over HTTPS to `https://api.groq.com/openai/v1/chat/completions`
using `curl -q -K -` (key and body on stdin only, never in argv) and a strict
JSON schema (`action` and nullable `repo`, both required,
`additionalProperties: false`). There is no automatic fallback between Ollama
and Groq. `--explain` always stays on local Ollama, and `--groq --dry-run`
prints the exact request with `Authorization: Bearer [redacted]` without
reading any key or running `curl`.

Manage the key with `secret-tool` (libsecret):

```bash
ares key set groq      # hidden prompt (or piped stdin) -> system keyring
ares key status        # shows whether a key exists and its source, never the key
ares key remove groq   # removes from keyring and warns if env/file remains
```

Lookup order: `GROQ_API_KEY`, system keyring (`secret-tool`), then
`$XDG_CONFIG_HOME/ares/groq_key` (`~/.config/ares/groq_key`, mode `0600`, no
symlink). Default router model is `openai/gpt-oss-20b` (set `[ai] groq_model`
in `config.toml` or pass `--model NAME`).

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
ares ask "which repos are neglected?" --root ~/projects                # instant stale/neglected list, no Ollama
ares ask --repo webshop --root ~/projects                              # single-repo status from code, no Ollama
ares ask "which repos are neglected?" --root ~/projects --explain      # add local Ollama wording
ares ask "what is neglected?" --model llama3.2:3b --alias --explain --root ~/projects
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

```text
- StakHAL has 7 files uncommitted (6 unstaged, 1 untracked). [F7]
- StakOS has had no commit for 109 days. [F15]

Answered by qwen2.5:1.5b through Ollama on this machine; ids, numbers, repo names, and claim words were matched against measured facts; meaning is not verified.
```

How the answer is matched before you see it:

- every cited id must be a real fact;
- every number in a statement must appear in the facts it cites;
- every repository it names must be the subject of a fact it cites, and a
  statement citing repository facts must name a repository;
- a statement's claim category must match the kinds of the facts it cites, and
  a parked repository may not be called quiet, stale, inactive, neglected, or
  abandoned regardless of which fact is cited;
- comparisons and superlatives (`most`, `fewest`, `largest`, `oldest`,
  `maximum`, `more than`, etc.) are rejected unless a cited fact states the
  same term;
- a statement that cites nothing may not contain a number or a repository
  name, and is marked `(inferred, no fact cited)`.

Overall meaning is not verified: when the measured facts cannot answer a
question, ARES says so plainly instead of presenting unverified wording as
checked.

Statements that fail are not shown. ARES says how many were rejected and why,
and `--show-rejected` also prints what the model actually said, so you can see
whether a rejection was a real mistake or the checker being strict.
If the model is unreachable or not configured on a non-shortcut question, ARES
says so and exits with an error without guessing. On `--explain`, if the reply
is unusable or nothing verifies, the code-computed output shown above stands.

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

## What a model receives

```bash
ares ask "which projects are neglected?" --dry-run --root ~/projects
```

prints the complete payload and sends nothing. It is built from numbered
**facts**, one fixed sentence each:

```json
{"id":"F3","kind":"uncommitted","repo":"StakOS","text":"has 2 files uncommitted (0 staged, 0 unstaged, 2 untracked)."}
{"id":"F4","kind":"quiet","repo":"StakOS","text":"has been quiet for 107 days since its last commit."}
```

What goes in: counts and ages that ARES read itself (uncommitted files,
days continuously dirty from stored scans, unpushed commits, days since the
last commit, and with `--online`, GitHub pull request, issue, CI, fetch, and
unread notification counts), plus the repository's directory name.

What never goes in: file contents, commit messages, notification titles, branch
names, workflow names, repository notes, git or `gh` error text, remote URLs,
or paths. Facts are fixed sentences filled with numbers, so
repository-controlled text cannot reach a model except the directory name,
which is JSON-escaped and length-limited.

`--alias` replaces directory names with `R1`, `R2`, ... in the payload; the
answer is shown with the real names again, and nothing real is sent.

Facts are numbered in priority order (conflicts and unreadable repos first), and
if there are too many, the lowest-priority ones are left out and counted.

## Clones of other people's projects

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
