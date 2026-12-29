# The macOS runner

The macOS jobs of this repository run on the maintainer's Mac mini (Apple
silicon). GitHub's macOS runners are scarce: in the 40 CI runs before the
change, 13 of 47 `Test (macOS)` jobs never got one (#241).

```text
workflow run ──► job asks for the label "myceliums-macos-<run id>"
                          │
serve_jobs.py ── asks GitHub every 30 s which jobs wait for it
   │  is the run trusted? (repository, actor, branch, event: from the API)
   │  registers a just-in-time runner with this one label: it takes one job
   ▼
sandbox-exec ──► runner ──► admission hook: is this really that run?
   │                         no  ► the runner is killed before the first step
   │                         yes ► the job builds and tests
   ▼
all it wrote is deleted, except for the built dependencies and the logs
```

## What may run on it

This repository is public, and a pull request can change every workflow file. So
the Mac decides, not the workflow:

- **Trusted runs only.** `distrust_reason` in `serve_jobs.py` reads the API's
  record of a run. Its code must come from this repository, and the owner must
  have started it. Forks and Dependabot are out, and so are events that run for
  strangers (`pull_request_target`, comments).
- **One runner, one run.** A runner exists only while a trusted job waits. If a
  job of another run gets it, because its workflow names the same label, the
  admission hook kills the runner before the job's first step.
- **No fork workflow without approval.** The repository setting "Require approval
  for all external contributors" is on.

The workflows ask for the Mac under the same condition, so that all other runs
get GitHub's `macos-latest`. A test keeps the condition the same in all of them.

## What a job can do there

A job runs under the maintainer's account, but in a [sandbox](sandbox.sb). It can
write only to the runner's directory. It cannot read home directories, other
volumes or the keychain, and cannot signal or inspect other processes. `HOME` is
empty for every job, so a test never sees the maintainer's own index or editor
configuration.

On the Mac itself it can connect only to the ports from 49152 up, which the system
gives to a program that asks for any port, as the tests' own servers do. Of these,
the ports that a program has listened on for an hour are closed too. A younger one
belongs to someone's test run: it may end during the job, and then the system may
give its port to a server of the job.

This limits what a bad dependency can do in a build. It is not a virtual machine:
code that breaks out of a macOS sandbox has the maintainer's account. That is why
untrusted code does not get in at all.

## Use

| | |
|---|---|
| Install, update | `.github/macos-runner/install.sh`, from a checkout you trust. launchd runs a copy, so a merged change is not active before that |
| What it does | `tail -f ~/Library/Logs/myceliums-macos-runner.log`; the job's log is on GitHub, the runner's own in `/Users/Shared/myceliums-macos-runner.noindex/logs` |
| Stop | `launchctl bootout gui/$UID/com.marcmantei.myceliums-macos-runner` |
| Remove | stop it, then delete `~/Library/LaunchAgents/com.marcmantei.myceliums-macos-runner.plist`, `~/.local/lib/myceliums-macos-runner` and `/Users/Shared/myceliums-macos-runner.noindex` |

While it serves, the repository variable `MACOS_RUNNER` exists; when it is
stopped, it deletes the variable and new runs go to GitHub's runners again. If the
Mac loses power or network, jobs wait until it is back, at most 24 hours. To send
them to GitHub instead: `gh variable delete MACOS_RUNNER`, then restart the run.

It needs Xcode's command line tools, `gh` (logged in as a repository admin) and
Homebrew's `protobuf`. Rust comes from the workflow. A job compiles four crates or
runs four tests at once, so the Mac stays usable.

A job writes up to 25 GB to the internal disk, and the service leaves 15 GB free.
With less than 40 GB it first deletes its build cache (15 GB at most). If that is
not enough, it takes no jobs until there is room again. If the disk fills up during
a job, the job fails with "The runner has received a shutdown signal".

Run `install.sh` itself, not `bash install.sh`: macOS shows the programs that
Homebrew's bash starts no connections, and the sandbox needs to know which ports
are in use.

Tests: `/usr/bin/python3 -m unittest discover -s .github/macos-runner`. On a Mac
they also try out what the sandbox denies.
