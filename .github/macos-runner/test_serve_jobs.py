"""What may run on the Mac, what a job can do there and what it leaves behind.

    /usr/bin/python3 -m unittest discover -s .github/macos-runner
"""
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from collections.abc import Iterable
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from unittest import mock

import serve_jobs

WORKFLOWS = Path(__file__).resolve().parents[1] / "workflows"


def workflow_run(**changes) -> dict:
    """A run of the owner's branch, as the API records it."""
    person = {"login": serve_jobs.OWNER}
    return {"id": 123, "event": "pull_request", "head_branch": "feat/x", "actor": person,
            "triggering_actor": person, "head_repository": {"full_name": serve_jobs.REPOSITORY}, **changes}


class TrustTest(unittest.TestCase):
    def test_the_owners_runs_are_trusted(self):
        for event in ("push", "pull_request", "schedule", "workflow_dispatch"):
            self.assertIsNone(serve_jobs.distrust_reason(workflow_run(event=event)), event)

    def test_all_other_runs_are_not(self):
        stranger = {"login": "stranger"}
        for case, changes in {
            "a fork": {"head_repository": {"full_name": "stranger/myceliums"}, "actor": stranger,
                       "triggering_actor": stranger},
            "the owner pushed to the branch of a fork": {"head_repository": {"full_name": "stranger/myceliums"}},
            "a deleted fork": {"head_repository": None},
            "the owner restarted the run of someone else": {"actor": stranger},
            "someone else restarted the owner's run": {"triggering_actor": stranger},
            "Dependabot": {"actor": {"login": "dependabot[bot]"}, "triggering_actor": {"login": "dependabot[bot]"}},
            "the owner updated a Dependabot branch": {"head_branch": "dependabot/cargo/serde-2"},
            "an event that runs for strangers": {"event": "pull_request_target"},
            "a comment": {"event": "issue_comment"},
        }.items():
            self.assertIsNotNone(serve_jobs.distrust_reason(workflow_run(**changes)), case)

    def test_only_trusted_waiting_runs_of_this_mac_get_a_runner(self):
        def job(status, label):
            return {"jobs": [{"status": status, "labels": [label]}]}
        runs = [workflow_run(id=6, status="queued"),
                workflow_run(id=5, status="queued", head_repository=None),
                workflow_run(id=4, status="in_progress"),
                workflow_run(id=3, status="in_progress"),
                workflow_run(id=2, status="in_progress"),
                workflow_run(id=1, status="completed")]
        answers = {"actions/runs?per_page=50": {"workflow_runs": runs},
                   "actions/runs/2/jobs?per_page=100": job("queued", "macos-latest"),
                   "actions/runs/3/jobs?per_page=100": job("queued", "myceliums-macos-2"),
                   "actions/runs/4/jobs?per_page=100": job("in_progress", "myceliums-macos-4"),
                   "actions/runs/6/jobs?per_page=100": job("queued", "myceliums-macos-6")}
        with mock.patch.object(serve_jobs, "github", answers.__getitem__):
            self.assertEqual(serve_jobs.next_waiting_run()["id"], 6)

    def test_the_workflows_ask_for_the_mac_under_one_condition(self):
        """A second wording could send jobs here that this Mac refuses: they would wait for a day."""
        conditions = {}
        for path in sorted(WORKFLOWS.glob("*.yml")):
            for expression in re.findall(r"\$\{\{(.*?)\}\}", path.read_text(), re.DOTALL):
                if f"vars.{serve_jobs.SWITCH}" in expression:
                    asks_for_mac = expression.split("|| 'macos-latest'")[0].split("|| matrix.os")[0]
                    words = " ".join(asks_for_mac.replace("matrix.os == 'macos-latest' &&", "").split())
                    conditions.setdefault(words, []).append(path.name)
        self.assertEqual(len(conditions), 1, conditions)


class AdmissionTest(unittest.TestCase):
    def admit(self, repository: str, run_id: str) -> tuple[int, bool]:
        """Exit code of the hook in a job of that run, and whether it was admitted."""
        with tempfile.TemporaryDirectory() as directory:
            hook, admitted = Path(directory, "hook.sh"), Path(directory, "admitted")
            serve_jobs.write_admission_hook(hook, workflow_run(id=123), admitted)
            # The runner starts it as `bash -e <file>`; the step after it is the job's.
            job = subprocess.run(["bash", "-c", f"bash -e '{hook}'; exit 99"], capture_output=True,
                                 env={"GITHUB_REPOSITORY": repository, "GITHUB_RUN_ID": run_id,
                                      "PATH": os.environ["PATH"]}, start_new_session=True)
            return job.returncode, admitted.exists()

    def test_the_expected_run_is_admitted(self):
        self.assertEqual(self.admit(serve_jobs.REPOSITORY, "123"), (99, True))

    def test_the_job_of_another_run_is_killed_before_its_first_step(self):
        self.assertEqual(self.admit(serve_jobs.REPOSITORY, "124"), (-9, False))
        self.assertEqual(self.admit("stranger/myceliums", "123"), (-9, False))


class CleanupTest(unittest.TestCase):
    def clean_up(self, workspace: str, cargo: str) -> tuple[int, list[str]]:
        """Exit code of the hook after a job, and how it called the job's cargo."""
        with tempfile.TemporaryDirectory() as directory:
            hook, calls = Path(directory, "hook.sh"), Path(directory, "calls")
            calls.touch()
            program = Path(directory, "cargo")
            program.write_text(cargo.format(calls=calls))
            program.chmod(0o700)
            serve_jobs.write_cleanup_hook(hook)
            # The runner starts it as `bash -e <file>`, and a failing hook fails the job.
            job = subprocess.run(["bash", "-e", hook], capture_output=True, cwd=directory,
                                 env={"GITHUB_WORKSPACE": workspace, "PATH": f"{directory}:{os.environ['PATH']}"})
            return job.returncode, calls.read_text().splitlines()

    def test_what_a_job_built_from_this_repository_goes(self):
        with tempfile.TemporaryDirectory() as checkout:
            code, calls = self.clean_up(checkout, '#!/bin/bash\necho "$(pwd -P) $*" >> "{calls}"\n')
            where = Path(checkout).resolve()
        self.assertEqual(calls, [f"{where} clean --workspace --profile dev",
                                 f"{where} clean --workspace --profile release"])
        self.assertEqual(code, 0)

    def test_a_job_with_nothing_to_clean_does_not_fail(self):
        self.assertEqual(self.clean_up("/no/checkout", '#!/bin/bash\necho "$*" >> "{calls}"\n'), (0, []))
        self.assertEqual(self.clean_up("/", "#!/bin/bash\nexit 101\n"), (0, []))


class RoomTest(unittest.TestCase):
    """The disk has 30 GB free with a build cache of 5 GB, or as many as a test says."""

    def has_room(self, free: int, cache: int) -> tuple[bool, bool]:
        """Whether a job may come, and whether the build cache is still there."""
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory)
            (state / "target" / "debug").mkdir(parents=True)

            def free_gb(_: Path) -> int:
                return free if (state / "target").exists() else free + cache

            with mock.patch.multiple(serve_jobs, free_gb=free_gb, log=mock.DEFAULT):
                return serve_jobs.has_room(state), (state / "target").exists()

    def test_a_job_must_leave_the_disk_its_free_space(self):
        needed = serve_jobs.KEPT_FREE_GB + serve_jobs.JOB_GB
        self.assertEqual(self.has_room(free=needed, cache=5), (True, True))
        # The service gives up its own files before it turns jobs away.
        self.assertEqual(self.has_room(free=needed - 5, cache=5), (True, False))
        self.assertEqual(self.has_room(free=needed - 6, cache=5), (False, False))

    def test_without_room_the_jobs_go_to_github(self):
        with mock.patch.multiple(serve_jobs, github=mock.DEFAULT, log=mock.DEFAULT, next_waiting_run=mock.DEFAULT,
                                 has_room=mock.DEFAULT, ports_in_use=set, ASK_SECONDS=0) as replaced:
            switch, ports = serve_jobs.Switch(), serve_jobs.PortWatch()
            replaced["next_waiting_run"].return_value = None
            for room in (True, True, False, False, True):
                replaced["has_room"].return_value = room
                serve_jobs.serve_next(Path("/"), ports, switch)
            self.assertEqual([call.kwargs["method"] for call in replaced["github"].call_args_list],
                             ["POST", "DELETE", "POST"])
            self.assertEqual(replaced["next_waiting_run"].call_count, 3)

    def test_a_switch_that_is_already_in_place_is_no_error(self):
        def turn(on: bool, status: int) -> None:
            refusal = subprocess.CalledProcessError(1, "gh", stderr=f"gh: no (HTTP {status})")
            with mock.patch.multiple(serve_jobs, github=mock.Mock(side_effect=refusal), log=mock.DEFAULT):
                serve_jobs.Switch().turn(on, "a test")

        turn(True, 409)
        turn(False, 404)
        for on, status in ((True, 403), (False, 409)):
            with self.assertRaises(subprocess.CalledProcessError):
                turn(on, status)


class EndOfJobTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.state = Path(directory.name).resolve()

    def runner(self, script: str) -> subprocess.Popen:
        """A program in place of GitHub's runner. It is up when this returns."""
        process = subprocess.Popen(["bash", "-c", f"{script}\ntouch up; while :; do sleep 0.1; done"],
                                   cwd=self.state, start_new_session=True)
        self.addCleanup(serve_jobs.stop, process, self.state)
        while not (self.state / "up").exists():
            time.sleep(0.01)
        return process

    def wait(self, process: subprocess.Popen, **settings) -> None:
        with mock.patch.multiple(serve_jobs, log=mock.DEFAULT, **settings):
            serve_jobs.wait_for_end(process, self.state, self.state / "admitted")

    def test_a_job_that_fills_the_disk_is_given_up(self):
        (self.state / "admitted").touch()
        process = self.runner("")
        self.wait(process, free_gb=mock.Mock(side_effect=[serve_jobs.KEPT_FREE_GB, serve_jobs.KEPT_FREE_GB - 1]))
        self.assertIsNone(process.poll())  # stop() ends it

    def test_a_runner_without_a_job_is_given_up(self):
        self.wait(self.runner(""), PICKUP_SECONDS=0, free_gb=lambda _: 100)

    def test_a_runner_can_tell_github_before_it_ends(self):
        process = self.runner("trap 'touch told; exit 0' INT")
        serve_jobs.stop(process, self.state)
        self.assertTrue((self.state / "told").exists())
        self.assertEqual(process.returncode, 0)

    def test_a_runner_that_does_not_end_is_killed(self):
        process = self.runner("trap '' INT")
        with mock.patch.object(serve_jobs, "SIGN_OFF_SECONDS", 0.2):
            serve_jobs.stop(process, self.state)
        self.assertEqual(process.returncode, -9)


class RegistrationTest(unittest.TestCase):
    def forget(self, status: int) -> None:
        refusal = subprocess.CalledProcessError(1, "gh", stderr=f"gh: no (HTTP {status})")
        with mock.patch.object(serve_jobs, "github", side_effect=refusal):
            serve_jobs.forget_runner(1)

    def test_a_registration_that_github_removes_itself_is_no_error(self):
        self.forget(404)
        self.forget(422)
        with self.assertRaises(subprocess.CalledProcessError):
            self.forget(403)


class ServingTest(unittest.TestCase):
    def test_a_stop_is_one_even_if_clearing_up_fails(self):
        def stopped_during_a_job(*_):
            try:
                sys.exit(0)
            finally:
                raise OSError("GitHub is away")

        with tempfile.TemporaryDirectory() as state, \
                mock.patch.multiple(serve_jobs, forget_leftovers=mock.DEFAULT, next_waiting_run=mock.DEFAULT,
                                    github=mock.DEFAULT, log=mock.DEFAULT, ports_in_use=set,
                                    has_room=lambda _: True, run_job=stopped_during_a_job) as replaced:
            with self.assertRaises(SystemExit):
                serve_jobs.serve(Path(state))
            self.assertEqual([call.kwargs["method"] for call in replaced["github"].call_args_list],
                             ["POST", "DELETE"])


class ListeningPortsTest(unittest.TestCase):
    def test_reads_ports_of_both_address_families(self):
        output = """Active Internet connections (including servers)
Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)
tcp4       0      0  127.0.0.1.9333         *.*                    LISTEN     
tcp46      0      0  *.8080                 *.*                    LISTEN     
tcp6       0      0  ::1.9333               *.*                    LISTEN     
tcp4       0      0  192.168.1.2.52341      140.82.121.6.443       ESTABLISHED
"""
        self.assertEqual(serve_jobs.listening_ports(output), {8080, 9333})

    def test_a_list_without_our_own_port_does_not_count(self):
        empty = subprocess.CompletedProcess("netstat", 0, stdout="", stderr="")
        with mock.patch.object(serve_jobs.subprocess, "run", return_value=empty), self.assertRaises(OSError):
            serve_jobs.ports_in_use()


class PortWatchTest(unittest.TestCase):
    def test_a_program_is_lasting_once_it_has_listened_for_an_hour(self):
        def lasting_at(minute: int, in_use: set[int]) -> set[int]:
            with mock.patch.object(serve_jobs, "ports_in_use", return_value=in_use), \
                    mock.patch.object(serve_jobs.time, "monotonic", return_value=minute * 60):
                ports.look()
                return ports.lasting()

        with mock.patch.object(serve_jobs, "ports_in_use", return_value={49163}):
            ports = serve_jobs.PortWatch()
        # The first one may have listened for days when the watch began.
        self.assertEqual(lasting_at(0, {49163, 55446}), {49163})
        self.assertEqual(lasting_at(30, {49163}), {49163})
        # Another program has the port now: its hour begins here.
        self.assertEqual(lasting_at(40, {49163, 55446}), {49163})
        self.assertEqual(lasting_at(99, {49163, 55446}), {49163})
        self.assertEqual(lasting_at(100, {49163, 55446}), {49163, 55446})
        self.assertEqual(lasting_at(101, {55446}), {55446})


@unittest.skipUnless(sys.platform == "darwin", "the sandbox is macOS's")
class SandboxTest(unittest.TestCase):
    """What a job can and cannot do, tried out with the profile a job gets."""

    @classmethod
    def setUpClass(cls):
        class Service(BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.end_headers()

            def log_message(self, *_):
                pass

        def serve(ports: Iterable[int] = (0,)) -> HTTPServer:
            for port in ports:
                try:
                    service = HTTPServer(("127.0.0.1", port), Service)
                except OSError:  # in use
                    continue
                threading.Thread(target=service.serve_forever, daemon=True).start()
                return service
            raise OSError("no port is free")

        cls.running_program = serve()
        # Where the runner has its directory, outside of everything that is denied by name.
        cls.directory = tempfile.TemporaryDirectory(dir="/Users/Shared")
        cls.state = Path(cls.directory.name).resolve()
        for name in ("home", "tmp"):
            (cls.state / name).mkdir()
        ports = serve_jobs.PortWatch()
        other_test_run = serve()
        ports.look()
        serve_jobs.write_sandbox_profile(cls.state / "job.sb", ports.lasting())
        # Started during the job: servers of its tests on any free port, one of
        # them on a port that was in use when the job began, and a program on a
        # port of its own, as a browser or a database has it.
        cls.stop(other_test_run)
        cls.server_on_a_given_up_port = serve([other_test_run.server_port])
        cls.jobs_server = serve()
        cls.later_program = serve(range(20000, 20100))

    @staticmethod
    def stop(service: HTTPServer) -> None:
        service.shutdown()
        service.server_close()

    @classmethod
    def tearDownClass(cls):
        for service in (cls.running_program, cls.server_on_a_given_up_port, cls.jobs_server, cls.later_program):
            cls.stop(service)
        cls.directory.cleanup()

    def outcomes(self, commands: dict[str, str]) -> dict[str, bool]:
        """Which of the commands succeed in a job. One job tries all of them."""
        job = subprocess.run(
            ["/usr/bin/sandbox-exec", "-f", self.state / "job.sb", "-D", f"STATE={self.state}",
             "/bin/bash", "-c", 'for command; do /bin/bash -c "$command" > /dev/null 2>&1; echo $?; done', "job",
             *commands.values()],
            cwd=self.state / "tmp", env=serve_jobs.job_environment(self.state), stdin=subprocess.DEVNULL,
            capture_output=True, text=True, timeout=300, start_new_session=True)
        codes = job.stdout.split()
        self.assertEqual(len(codes), len(commands), job.stderr)
        return {what: code == "0" for what, code in zip(commands, codes)}

    def test_a_job_can_build(self):
        get = {server: f"curl -sf -m 5 http://127.0.0.1:{server.server_port}/"
               for server in (self.jobs_server, self.server_on_a_given_up_port)}
        outcomes = self.outcomes({
            "write in its directory": "touch x",
            "use temporary files": 'd=$(mktemp -d) && cp /bin/ls "$d/x" && cp "$d/x" y && rm -r "$d"',
            "commit": "git init -q g && cd g && git -c user.name=a -c user.email=a@b commit -q --allow-empty -m x",
            "learn that it is outside a repository": "git rev-parse 2>&1 | grep -q 'not a git repository'",
            "connect by TLS": "curl -sf --retry 2 -m 20 https://api.github.com/zen",
            "compile and run": "echo 'int main(){return 0;}' > a.c && cc a.c -o a && ./a",
            "start its tools without a search for them":
                "for tool in cc git python3; do $tool --version 2>&1 | grep xcrun && exit 1; done; true",
            "end a process it started": "sleep 30 & kill $!",
            "connect to a server it started": get[self.jobs_server],
            "connect to one that got the port of a program that ended": get[self.server_on_a_given_up_port],
        })
        self.assertEqual([what for what, possible in outcomes.items() if not possible], [])

    def test_a_job_cannot_reach_the_person_who_owns_the_mac(self):
        home = Path.home()
        get = {program: f"curl -sf -m 5 http://127.0.0.1:{program.server_port}/"
               for program in (self.running_program, self.later_program)}
        for command in get.values():
            self.assertEqual(subprocess.run(command.split()).returncode, 0)
        outcomes = self.outcomes({
            "list the home directory": f"ls '{home}'",
            "read a file in it": f"head -c 1 '{home}/.zshrc' || head -c 1 '{home}/.gitconfig'",
            "write into it": f"touch '{home}/.sandbox-test' && rm '{home}/.sandbox-test'",
            "list the volumes": "ls /Volumes",
            "list the account's temporary files": "ls /private/var/folders/*/*/T",
            "write to /private/tmp": "touch /private/tmp/sandbox-test && rm /private/tmp/sandbox-test",
            "list the keychain": f"security dump-keychain '{home}/Library/Keychains/login.keychain-db' | grep -q class",
            "find a password in it": "security find-generic-password -l 'gh:github.com'",
            "start something outside the sandbox": "launchctl submit -l sandbox-test -- /usr/bin/true",
            "control another application": "osascript -e 'tell application \"Finder\" to get name of startup disk'",
            "signal another process": f"kill -0 {os.getpid()}",
            "read the environment of another process": f"sysctl -n kern.procargs2.{os.getpid()}",
            "connect to a program that listens": get[self.running_program],
            "connect to a program that starts during the job": get[self.later_program],
        })
        self.assertEqual([what for what, possible in outcomes.items() if possible], [])


if __name__ == "__main__":
    unittest.main()
