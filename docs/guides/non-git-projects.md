# Working with Non-Git Projects

Myceliums is designed for git repositories, but it also works without git. This guide covers how to use it with non-git directories, the tradeoffs involved, and tips for getting the best results.

## The `--no-git-check` Flag

By default, myceliums expects a `.git` directory in the project root. If it does not find one, it will exit with an error. To bypass this check, pass the `--no-git-check` flag:

```bash
myc analyze ./my-folder --no-git-check
```

This works with any myceliums command that targets a project path:

```bash
myc analyze ./my-folder --no-git-check
myc session ./my-folder --yes --no-git-check
myc search "query" --no-git-check
```

## Change Detection

Changes are detected the same way with and without git, by the file system: it knows which files were written, moved, replaced or deleted after the last analysis began. The next question then analyzes the project again, as described in [An Index that Follows the Code](current-index.md). Two consequences:

- **A save without a change of the content counts**, and so do `touch` and `cp`. That costs one analysis, usually less than a second.
- **On Windows, a file with an old date goes unnoticed**, for example one unpacked from an archive that restores dates. On macOS and Linux it is noticed. `myc analyze . --force` reads everything.

## Watch Mode

You can use watch mode to monitor filesystem events and re-index in real time:

```bash
myc analyze ./my-folder --watch --no-git-check
```

This analyzes the project after every change of its files. The MCP tools and the `myc` commands do not need it, because they look for changes themselves; the web dashboard does.

## Recommendation: Initialize Git Anyway

Even for non-code projects (documentation folders, config repositories, data directories), `git init` makes the features listed below available, and commands work without the flag:

```bash
cd ./my-folder
git init
git add -A
git commit -m "initial commit"

# Now myceliums works without --no-git-check
myc analyze .
```

This one-time setup takes seconds. You do not need to push to a remote or maintain an active git workflow. The local `.git` directory is enough.

## Limitations Without Git

When running without git, the following features are unavailable or degraded:

| Feature | With git | Without git |
|---------|----------|-------------|
| Commit tracking | Full history | Not available |
| Impact analysis via diff | Uses git diff | Not available |
| `get_review_context` | Shows changes since last commit | Limited to full file analysis |

If you rely on impact analysis or review context, initializing a git repository is strongly recommended.
