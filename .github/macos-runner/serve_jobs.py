#!/usr/bin/env python3
"""Runs the macOS jobs of the owner's workflow runs on this Mac, one at a time.

Asks GitHub every 30 seconds which jobs wait for this Mac. For each one it
registers a just-in-time runner that takes one job of exactly that workflow run,
runs it in a sandbox (sandbox.sb) and clears up behind it. While nothing waits,
no runner is registered.

The repository is public, so what may run here is decided here and not in the
workflow files, which a pull request can change: see `distrust_reason` and
`write_admission_hook`. README.md explains the whole setup.
"""
from __future__ import annotations

import argparse
import fcntl
import hashlib
import json
import os
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

REPOSITORY = "marcmantei/myceliums"
OWNER = REPOSITORY.split("/")[0]
# The jobs of workflow run 123 ask for the label "myceliums-macos-123".
LABEL = "myceliums-macos"
# Repository variable the workflows read. It exists while this Mac takes jobs;
# without it they ask for GitHub's runner.
SWITCH = "MACOS_RUNNER"

ASK_SECONDS = 30
# A runner that got no job in this time will not get one (the run was cancelled).
PICKUP_SECONDS = 180
# How long the runner may take to tell GitHub that its job has ended before its time.
SIGN_OFF_SECONDS = 30
# What stays free on the disk of the Mac, whatever a job does.
KEPT_FREE_GB = 15
# What a job writes if it has to build the dependencies too (23 GB in December 2026).
JOB_GB = 25
CACHE_LIMIT_GB = 15
# How many crates a job compiles, and how many tests of a program it runs, at once.
AT_ONCE = "4"
KEPT_LOGS = 30

SANDBOX_PROFILE = Path(__file__).resolve().parent / "sandbox.sb"
# A program that listens on any free port gets one of these (net.inet.ip.portrange).
ANY_FREE_PORT = range(49152, 65536)
# Who has listened on a port for this long is there to stay: no server of a test run.
LASTING_SECONDS = 3600


def log(message: str) -> None:
    print(time.strftime("%Y-%m-%d %H:%M:%S"), message, flush=True)


def github(path: str, method: str = "GET", body: dict | None = None):
    """Answer of the GitHub API, asked with the login of the `gh` CLI."""
    command = ["gh", "api", "--method", method, f"repos/{REPOSITORY}/{path}"]
    if body is not None:
        command += ["--input", "-"]
    answer = subprocess.run(command, input=json.dumps(body) if body is not None else None,
                            capture_output=True, text=True, check=True, timeout=60)
    return json.loads(answer.stdout) if answer.stdout.strip() else None


# ── Which runs are trusted ──────────────────────────────────────────────


def distrust_reason(run: dict) -> str | None:
    """Why the code of a workflow run may not run on this Mac; None if it may.

    `run` is the API's record of it, which no workflow file can influence.
    """
    source = (run.get("head_repository") or {}).get("full_name")
    if source != REPOSITORY:
        return f"its code is from {source or 'a deleted repository'}"
    for role in ("actor", "triggering_actor"):
        login = (run.get(role) or {}).get("login")
        if login != OWNER:
            return f"its {role} is {login}"
    # The owner updating a Dependabot branch makes the owner its actor.
    if (run.get("head_branch") or "").startswith("dependabot/"):
        return "it is a Dependabot branch"
    if run.get("event") not in ("push", "pull_request", "schedule", "workflow_dispatch"):
        return f"it was started by {run.get('event')}"
    return None


def label_of(run: dict) -> str:
    return f"{LABEL}-{run['id']}"


def next_waiting_run() -> dict | None:
    """The oldest trusted workflow run with a job that waits for this Mac."""
    runs = github("actions/runs?per_page=50")["workflow_runs"]
    for run in reversed(runs):
        if run["status"] == "completed" or distrust_reason(run):
            continue
        jobs = github(f"actions/runs/{run['id']}/jobs?per_page=100")["jobs"]
        if any(job["status"] == "queued" and label_of(run) in job["labels"] for job in jobs):
            return run
    return None


# ── One job ─────────────────────────────────────────────────────────────


def write_admission_hook(path: Path, run: dict, admitted: Path) -> None:
    """The script the runner starts before a job's first step.

    GitHub picks the job by label, and any workflow file can name a label. So
    the last word is here: a job of another run ends before it does anything.
    The hook kills the runner instead of failing, because the runner still
    starts steps marked `if: always()` after a failed hook. Only shell
    builtins: nothing the job brings along can stand in for them.
    """
    path.write_text(f"""#!/bin/bash
if [[ "$GITHUB_REPOSITORY" == "{REPOSITORY}" && "$GITHUB_RUN_ID" == "{run['id']}" ]]; then
  echo "This Mac runs the jobs of run {run['id']}."
  : > "{admitted}"
  exit 0
fi
echo "This Mac only takes jobs of run {run['id']}, not of $GITHUB_REPOSITORY run $GITHUB_RUN_ID."
kill -KILL 0
""")
    path.chmod(0o700)


def write_cleanup_hook(path: Path) -> None:
    """The script the runner starts after a job's last step, also if one failed.

    It deletes what the job built from this repository, three quarters of the
    build cache: the test programs hold half a gigabyte each. The next job
    builds them again in any case, see `job_environment`. cargo cleans one
    profile at a time. A job without a checkout or cargo has nothing to delete,
    and that is no reason for it to fail.
    """
    path.write_text("""#!/bin/bash
cd "$GITHUB_WORKSPACE" || exit 0
for profile in dev release; do
  cargo clean --workspace --profile "$profile" || true
done
""")
    path.chmod(0o700)


def listening_ports(netstat_output: str) -> set[int]:
    """The ports in the output of `netstat -an -p tcp` that programs listen on."""
    sockets = (line.split() for line in netstat_output.splitlines())
    return {int(fields[3].rsplit(".", 1)[1]) for fields in sockets if fields[-1:] == ["LISTEN"]}


def ports_in_use() -> set[int]:
    """The ports that programs on this Mac listen on now.

    macOS shows some programs no connections, Homebrew's Python for one: netstat
    then lists none and reports no error. So its answer counts only if a port of
    our own is in it.
    """
    with socket.create_server(("127.0.0.1", 0)) as own:
        netstat = subprocess.run(["netstat", "-an", "-p", "tcp"], capture_output=True, text=True, check=True)
        ports = listening_ports(netstat.stdout)
        if own.getsockname()[1] not in ports:
            raise OSError(f"macOS does not show {sys.executable} which ports are in use; /usr/bin/python3 sees them")
    return ports


class PortWatch:
    """Since when programs have listened on the ports of this Mac."""

    def __init__(self) -> None:
        # Nobody knows how long before the watch began.
        self.since = dict.fromkeys(ports_in_use(), float("-inf"))

    def look(self) -> None:
        now = time.monotonic()
        self.since = {port: self.since.get(port, now) for port in ports_in_use()}

    def lasting(self) -> set[int]:
        """The ports of programs that are there to stay."""
        now = time.monotonic()
        return {port for port, since in self.since.items() if now - since >= LASTING_SECONDS}


def write_sandbox_profile(path: Path, lasting: set[int]) -> None:
    """sandbox.sb, plus: which ports of this Mac a job can connect to.

    A browser with an open debugging port is as good as its user's logins. The
    tests' servers listen on any free port, so only those stay open, without the
    `lasting` ones of other programs. A port that another program gives up during
    the job must not be closed: macOS may give it to a server of the tests. A
    rule names one port or all, hence the many rules: a sandbox takes some ten
    seconds to start.
    """
    rules = ['(deny network-outbound (remote tcp "localhost:*"))',
             *(f'(allow network-outbound (remote tcp "localhost:{port}"))'
               for port in ANY_FREE_PORT if port not in lasting)]
    path.write_text("\n".join([SANDBOX_PROFILE.read_text(), *rules, ""]))


def developer_tools() -> tuple[str, str]:
    """The directories of the compiler, git and python3, for PATH, and the SDK.

    /usr/bin only has programs that look for the real ones and note the answer
    in a directory that is closed to a job. There, every call of `cc` or `git`
    would look again, which takes seven seconds.
    """
    def ask(*command: str) -> str:
        return subprocess.run(command, check=True, capture_output=True, text=True).stdout.strip()

    compiler = Path(ask("/usr/bin/xcrun", "--find", "clang")).parent
    others = Path(ask("/usr/bin/xcode-select", "--print-path")) / "usr" / "bin"
    return f"{compiler}:{others}", ask("/usr/bin/xcrun", "--sdk", "macosx", "--show-sdk-path")


def job_environment(state: Path) -> dict[str, str]:
    """The environment of a job: nothing of the person who owns the Mac.

    `cargo`, `rustup` and `target` stay from job to job. The checkout does not:
    its files are always newer than what cargo built before, so cargo builds
    this repository's crates again and only reuses the dependencies. That is why
    only those stay in `target`.
    """
    tools, sdk = developer_tools()
    return {
        "HOME": str(state / "home"),
        "TMPDIR": f"{state}/tmp/",
        "USER": os.environ.get("USER", ""),
        "LOGNAME": os.environ.get("USER", ""),
        "SHELL": "/bin/bash",
        "LANG": "en_US.UTF-8",
        "PATH": f"{state}/cargo/bin:/opt/homebrew/bin:{tools}:/usr/bin:/bin:/usr/sbin:/sbin",
        "SDKROOT": sdk,
        "CARGO_HOME": str(state / "cargo"),
        "RUSTUP_HOME": str(state / "rustup"),
        "CARGO_TARGET_DIR": str(state / "target"),
        "RUNNER_TOOL_CACHE": str(state / "tool-cache"),
        # The Mac has other work to do, and every linker takes gigabytes.
        "CARGO_BUILD_JOBS": AT_ONCE,
        "RUST_TEST_THREADS": AT_ONCE,
    }


def install_software(state: Path) -> Path:
    """GitHub's current runner for this Mac, checked against the checksum GitHub names."""
    offered = next(d for d in github("actions/runners/downloads")
                   if (d["os"], d["architecture"]) == ("osx", "arm64"))
    checksum = offered["sha256_checksum"]
    software = state / "software" / checksum
    if software.exists():
        return software
    log(f"downloading {offered['filename']}")
    shutil.rmtree(software.parent, ignore_errors=True)
    unpacked = software.with_suffix(".partial")
    unpacked.mkdir(parents=True)
    archive = unpacked.with_suffix(".tar.gz")
    with urllib.request.urlopen(offered["download_url"], timeout=60) as response, archive.open("wb") as file:
        shutil.copyfileobj(response, file)
    found = hashlib.sha256(archive.read_bytes()).hexdigest()
    if found != checksum:
        raise RuntimeError(f"{offered['filename']} has checksum {found}, GitHub names {checksum}")
    subprocess.run(["tar", "-xzf", archive, "-C", unpacked], check=True)
    archive.unlink()
    unpacked.rename(software)
    return software


def free_gb(state: Path) -> float:
    return shutil.disk_usage(state).free / 2**30


def has_room(state: Path) -> bool:
    """Whether the disk has room for a job. If not, the build cache goes first."""
    needed = KEPT_FREE_GB + JOB_GB
    cache = state / "target"
    if free_gb(state) < needed and cache.exists():
        log(f"{free_gb(state):.0f} GB are free, a job needs {needed}: deleting the build cache")
        shutil.rmtree(cache)
    return free_gb(state) >= needed


def prepare_directories(state: Path) -> Path:
    """A new runner directory, home and temporary directory for one job."""
    software = install_software(state)
    for name in ("runner", "home", "tmp"):
        shutil.rmtree(state / name, ignore_errors=True)
    # Not `target`: cargo creates it and marks it as a cache, and only then cleans it.
    for name in ("home", "tmp", "cargo", "rustup", "tool-cache", "logs"):
        (state / name).mkdir(exist_ok=True)
    cache = state / "target"
    if cache.exists():
        size = int(subprocess.run(["du", "-sk", cache], capture_output=True, text=True,
                                  check=True).stdout.split()[0]) / 2**20
        if size > CACHE_LIMIT_GB:
            log(f"the build cache has {size:.0f} GB, starting a new one")
            shutil.rmtree(cache)
    # A clone shares its blocks with the original: no copying.
    subprocess.run(["cp", "-Rc", software, state / "runner"], check=True)
    return state / "runner"


def wait_for_end(process: subprocess.Popen, state: Path, admitted: Path) -> None:
    """Until the runner has ended, or has to: it got no job, or its job fills the disk."""
    started = time.monotonic()
    while process.poll() is None:
        if not admitted.exists() and time.monotonic() - started > PICKUP_SECONDS:
            return
        if free_gb(state) < KEPT_FREE_GB:
            log(f"giving the job up: less than {KEPT_FREE_GB} GB are free")
            return
        time.sleep(1)


def stop(process: subprocess.Popen, state: Path) -> None:
    """Ends the runner and everything it started, also what left its process group.

    One that still runs gets a Ctrl-C first: it then tells GitHub that its job
    has failed. Of a runner that is just gone, GitHub learns much later.
    """
    if process.poll() is None:
        os.killpg(process.pid, signal.SIGINT)
        try:
            process.wait(timeout=SIGN_OFF_SECONDS)
        except subprocess.TimeoutExpired:
            pass
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait(timeout=30)
    subprocess.run(["pkill", "-KILL", "-f", f"^{state}/"], check=False)


def forget_runner(runner_id: int) -> None:
    """Removes a registration, unless GitHub does.

    GitHub removes a runner that had its job itself. Either it already has
    (404), or it still waits for a job whose runner is gone (422) and does it
    when that one is cancelled or given up.
    """
    try:
        github(f"actions/runners/{runner_id}", method="DELETE")
    except subprocess.CalledProcessError as error:
        if "HTTP 404" not in error.stderr and "HTTP 422" not in error.stderr:
            raise


def keep_logs(state: Path, name: str) -> None:
    diagnostics = state / "runner" / "_diag"
    if diagnostics.exists():
        shutil.copytree(diagnostics, state / "logs" / name, dirs_exist_ok=True)
    kept = sorted((entry for entry in (state / "logs").iterdir()), key=lambda entry: entry.stat().st_mtime)
    for old in kept[:-KEPT_LOGS]:
        shutil.rmtree(old)


def run_job(state: Path, run: dict, lasting: set[int]) -> bool:
    """One runner for one job of `run`, from registration to clearing up.

    False if it never got the job: it did not start, the run was cancelled, or
    the admission hook turned a job of another run away.
    """
    runner = prepare_directories(state)
    admitted = runner / ".admitted"
    admission_hook = state / "admit-job.sh"
    cleanup_hook = state / "clean-up-after-job.sh"
    profile = state / "job.sb"
    write_admission_hook(admission_hook, run, admitted)
    write_cleanup_hook(cleanup_hook)
    write_sandbox_profile(profile, lasting)
    name = f"{label_of(run)}-{secrets.token_hex(3)}"
    registration = github("actions/runners/generate-jitconfig", method="POST", body={
        "name": name, "runner_group_id": 1, "labels": [label_of(run)], "work_folder": "_work"})
    environment = job_environment(state)
    environment["ACTIONS_RUNNER_HOOK_JOB_STARTED"] = str(admission_hook)
    environment["ACTIONS_RUNNER_HOOK_JOB_COMPLETED"] = str(cleanup_hook)
    # The runner takes it out of its environment before it starts a job.
    environment["ACTIONS_RUNNER_INPUT_JITCONFIG"] = registration["encoded_jit_config"]
    log(f"runner {name} for {run['event']} of {run['head_branch']}: {run['html_url']}")
    (state / "logs" / name).mkdir()
    started = time.monotonic()
    process = None
    try:
        with (state / "logs" / name / "runner.log").open("w") as output:
            process = subprocess.Popen(
                ["/usr/bin/sandbox-exec", "-f", str(profile), "-D", f"STATE={state}", str(runner / "run.sh")],
                cwd=runner, env=environment, stdin=subprocess.DEVNULL, stdout=output,
                stderr=subprocess.STDOUT, start_new_session=True)
        wait_for_end(process, state, admitted)
        got_job = admitted.exists()
    finally:
        if process is not None:
            stop(process, state)
        forget_runner(registration["runner"]["id"])
        keep_logs(state, name)
    minutes = (time.monotonic() - started) / 60
    log(f"runner {name} {'had its job' if got_job else 'got no job'}, gone after {minutes:.0f} min")
    return got_job


# ── Serving ─────────────────────────────────────────────────────────────


def forget_leftovers() -> None:
    """Removes registrations of an earlier process that could not clear up."""
    for runner in github("actions/runners?per_page=100")["runners"]:
        if runner["name"].startswith(f"{LABEL}-") and not runner["busy"]:
            log(f"removing the registration {runner['name']} left behind")
            forget_runner(runner["id"])


class Switch:
    """The repository variable that sends the macOS jobs to this Mac."""

    def __init__(self) -> None:
        # Not known: an earlier process may have left it behind.
        self.on = None

    def turn(self, on: bool, reason: str) -> None:
        if on is self.on:
            return
        try:
            if on:
                github("actions/variables", method="POST", body={"name": SWITCH, "value": LABEL})
            else:
                github(f"actions/variables/{SWITCH}", method="DELETE")
        except subprocess.CalledProcessError as error:
            # 409: it is there already. 404: it is gone already.
            if ("HTTP 409" if on else "HTTP 404") not in error.stderr:
                raise
        self.on = on
        log(f"{'taking' if on else 'not taking'} the macOS jobs of {REPOSITORY}: {reason}")


def serve(state: Path) -> None:
    with (state / "serving.lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        log(f"working in {state}")
        forget_leftovers()
        switch = Switch()
        try:
            ports = PortWatch()
            while True:
                serve_next(state, ports, switch)
        finally:
            switch.turn(False, "stopped")


def serve_next(state: Path, ports: PortWatch, switch: Switch) -> None:
    """Runs a waiting job, or waits for one until it is time to ask again."""
    try:
        ports.look()
        switch.turn(has_room(state), f"{free_gb(state):.0f} GB are free on the disk")
        run = next_waiting_run() if switch.on else None
        if run is not None and run_job(state, run, ports.lasting()):
            return
    except (subprocess.SubprocessError, OSError) as error:
        if isinstance(error.__context__, SystemExit):
            raise error.__context__  # told to stop, and only the clearing up failed
        # GitHub or the network is away for a moment. `gh` names the reason on
        # stderr; its stdout may hold a registration.
        log(f"trying again: {getattr(error, 'stderr', None) or error}")
    time.sleep(ASK_SECONDS)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("state", type=Path, help="directory of the runner: software, caches, checkout, logs")
    state = parser.parse_args().state.resolve(strict=True)
    if any(character.isspace() for character in str(state)):
        sys.exit("The runner starts scripts by unquoted paths: the directory must not contain a space.")
    # launchd stops a program with SIGTERM: leave through the `finally` blocks.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    serve(state)


if __name__ == "__main__":
    main()
