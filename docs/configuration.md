# Configuration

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
groq_model = "openai/gpt-oss-20b" # Groq router model used only with `ares ask --groq`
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

[alerts]
enabled = false               # opt-in desktop notifications via `notify-send` in `ares watch`
unpushed_days = 3             # 1 to 365; counted from when ARES first saw the unpushed work,
                              # not from the commit date
```

Unknown keys are errors, so typos are caught rather than ignored. The parser
supports only the small TOML subset shown above (strings, integers,
`true`/`false`, and arrays of strings). The `[ai]` settings only describe your
own local Ollama; nothing in them turns on any network use beyond `127.0.0.1`.
`[github] accounts` is only compared with the owner in each repository's
`origin` URL, on your machine.
