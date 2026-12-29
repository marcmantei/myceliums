"""Checks that a packaged `myc` works on this machine, before anybody gets it.

    python3 .github/release/check_package.py myc-aarch64-apple-darwin.tar.gz 0.4.0
    python3 .github/release/check_package.py target/debug/myc 0.4.0

Unpacks the archive into an empty directory and uses the program the way people
and agents do, on a small project with known answers: the version, an analysis,
who calls what, the search by meaning (downloads the smallest model, 91 MB, and
runs it) and the MCP server. Only the new directory is written to.
"""

import json
import os
import pathlib
import subprocess
import sys
import tarfile
import tempfile

# The caller of `total_price` is known, and only the meaning of the question
# below leads to `reduced_for_loyalty`.
PROJECT = {
    "shop/prices.py": '''\
def total_price(items):
    """Adds up what the items cost."""
    return sum(item.price for item in items)


def reduced_for_loyalty(amount, years):
    """Returning customers pay less: two percent per year, at most ten."""
    return amount * (1 - min(years * 0.02, 0.1))
''',
    "shop/orders.py": '''\
from shop.prices import reduced_for_loyalty, total_price


def place_order(customer, items):
    amount = reduced_for_loyalty(total_price(items), customer.years)
    return {"customer": customer.name, "amount": amount}
''',
    "shop/parcels.py": '''\
def print_label(parcel):
    """Prints the address label of a parcel."""
    return f"{parcel.street}, {parcel.city}"


def weigh(parcel):
    """Weight of a parcel in grams."""
    return sum(item.grams for item in parcel.items)
''',
    ".myceliums.toml": '[embedding]\nmodel = "all-minilm-l6-v2"\n',
}
QUESTION = "discount for people who have been buying for a long time"

CORE_TOOLS = {
    "analyze",
    "explain_symbol",
    "explore_code",
    "find_callees",
    "find_callers",
    "find_dead_code",
    "impact_of_change",
    "list_repos",
    "search_code",
    "trace_flow",
}


class Failed(Exception):
    """A check that the program did not pass."""


class Program:
    """The unpacked `myc`, run in the sample project with a home of its own."""

    def __init__(self, path, directory):
        self.path = path
        self.project = directory / "project"
        home = directory / "home"
        home.mkdir()
        self.environment = {
            name: value
            for name, value in os.environ.items()
            if not name.startswith("MYCELIUMS_")
        }
        self.environment["HOME"] = str(home)
        self.environment["MYCELIUMS_DATA_DIR"] = str(home / "data")

    def run(self, *arguments):
        """What `myc arguments` prints on stdout."""
        done = subprocess.run(
            [str(self.path), *arguments],
            cwd=self.project,
            env=self.environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            universal_newlines=True,
            timeout=900,
        )
        if done.returncode != 0:
            raise Failed(
                f"`myc {' '.join(arguments)}` ended with {done.returncode}:\n"
                f"{done.stdout}{done.stderr}"
            )
        return done.stdout

    def ask_server(self, *requests):
        """The results of the MCP `requests` (method, parameters), in order."""
        lines = [
            {
                "id": 0,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": {"name": "check_package", "version": "1"},
                },
            },
            {"method": "notifications/initialized"},
        ]
        for number, (method, parameters) in enumerate(requests, 1):
            lines.append({"id": number, "method": method, "params": parameters})
        server = subprocess.Popen(
            [str(self.path), "mcp"],
            cwd=self.project,
            env=self.environment,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            universal_newlines=True,
        )
        try:
            for line in lines:
                server.stdin.write(json.dumps({"jsonrpc": "2.0", **line}) + "\n")
            server.stdin.flush()
            answers = {}
            while len(answers) <= len(requests):
                line = server.stdout.readline()
                if not line:
                    raise Failed("the MCP server ended before it answered")
                message = json.loads(line)
                if "error" in message:
                    raise Failed(f"the MCP server answered {message['error']}")
                if "result" in message:
                    answers[message["id"]] = message["result"]
            return [answers[number] for number in range(1, len(requests) + 1)]
        finally:
            server.stdin.close()
            try:
                server.wait(timeout=30)
            except subprocess.TimeoutExpired:
                server.kill()
                raise Failed("the MCP server did not end with its client") from None


def expect(wanted, answer):
    if wanted not in answer:
        raise Failed(f"{wanted!r} is missing in:\n{answer}")


def check_version(myc, version):
    expect(f"myc {version}", myc.run("--version"))


def check_analysis(myc, _version):
    expect("Calls:", myc.run("analyze", "."))


def check_callers(myc, _version):
    expect("place_order", myc.run("callers", "total_price"))


def check_search_by_meaning(myc, _version):
    first = myc.run("semantic-search", QUESTION, "--limit", "1")
    expect("reduced_for_loyalty", first)


def check_server(myc, _version):
    call = {"name": "find_callers", "arguments": {"symbol_name": "total_price"}}
    tools, callers = myc.ask_server(("tools/list", {}), ("tools/call", call))
    offered = {tool["name"] for tool in tools["tools"]}
    if offered != CORE_TOOLS:
        raise Failed(f"the MCP server offers {sorted(offered)}")
    expect("place_order", json.dumps(callers))


CHECKS = {
    "says its version": check_version,
    "analyzes a project": check_analysis,
    "knows who calls a function": check_callers,
    "finds code by its meaning": check_search_by_meaning,
    "answers an agent over MCP": check_server,
}


def unpack(archive, directory):
    """The program in `archive`, which holds nothing else, or `archive` itself
    if it is the program."""
    if not tarfile.is_tarfile(archive):
        return pathlib.Path(archive).resolve()
    with tarfile.open(archive) as files:
        names = files.getnames()
        if names != ["myc"]:
            raise Failed(f"{archive} holds {names}")
        with open(directory / "myc", "wb") as program:
            program.write(files.extractfile("myc").read())
    (directory / "myc").chmod(0o755)
    return directory / "myc"


def main(archive, version):
    with tempfile.TemporaryDirectory(prefix="check-package-") as directory:
        directory = pathlib.Path(directory).resolve()
        for name, text in PROJECT.items():
            path = directory / "project" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        subprocess.run(["git", "init", "--quiet", str(directory / "project")], check=True)
        try:
            myc = Program(unpack(archive, directory), directory)
            for name, check in CHECKS.items():
                check(myc, version)
                print(f"ok  {name}", flush=True)
        except Failed as failure:
            print(f"FAILED  {failure}", file=sys.stderr)
            return 1
    print(f"{pathlib.Path(archive).name} works on this machine.")
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    sys.exit(main(sys.argv[1], sys.argv[2]))
