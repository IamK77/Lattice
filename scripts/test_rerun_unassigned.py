"""Only runs that failed because a job never got a runner are rerun."""
from copy import deepcopy
from http.client import IncompleteRead
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import rerun_unassigned
from rerun_unassigned import MAX_RERUNS, refusal, rerun, unassigned

SHA, OTHER = "a" * 40, "b" * 40
CI, RELEASE = ".github/workflows/ci.yml", ".github/workflows/release.yml"
NOT_ACQUIRED = "The job was not acquired by Runner of type hosted even after multiple attempts"
CAPACITY = "Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times."
SUPERSEDED = "Canceling since a higher priority waiting request for ci-257 exists"


def job(name="platform", conclusion="cancelled", minutes=15, **changes):
    result = {"id": 71, "name": name, "conclusion": conclusion, "steps": [], "runner_id": 0,
              "created_at": "2026-12-24T08:00:00Z", "completed_at": f"2026-12-24T08:{minutes:02}:01Z"}
    result.update(changes)
    return result


def ran(name, conclusion="success"):
    return job(name, conclusion, id=72, steps=[{"name": "Set up job"}], runner_id=1000004824)


def workflow_run(**changes):
    result = {"id": 500, "workflow_id": 9, "path": CI, "status": "completed", "conclusion": "failure",
              "run_attempt": 1, "event": "pull_request", "head_sha": SHA, "head_branch": "fix/topic",
              "head_repository": {"full_name": "IamK77/Lattice", "owner": {"login": "IamK77"}}}
    result.update(changes)
    return result


def pull_request(**changes):
    result = {"state": "open", "merged_at": None, "base": {"ref": "main"},
              "head": {"sha": SHA, "ref": "fix/topic", "repo": {"full_name": "IamK77/Lattice"}}}
    result.update(changes)
    return result


class API:
    repository = "IamK77/Lattice"

    def __init__(self, run, jobs, messages=(NOT_ACQUIRED, CAPACITY), pulls=None, refs=None, runs=None):
        self.run, self.jobs, self.messages = run, jobs, messages
        self.pulls = [pull_request()] if pulls is None else pulls
        self.refs = {"main": SHA, "release/next": SHA} if refs is None else refs
        self.runs = [run] if runs is None else runs
        self.reruns, self.failures = 0, []

    def request(self, method, path, data=None, missing_ok=False):
        if self.failures and self.failures[0][0] == method:
            _, error, applied = self.failures.pop(0)
            if applied:
                self.run["run_attempt"] += 1
                self.reruns += 1
            raise error
        if (method, path) == ("POST", "/actions/runs/500/rerun-failed-jobs"):
            self.reruns += 1
            self.run["run_attempt"] += 1
            return None
        assert method == "GET", (method, path)
        if path == "/actions/runs/500":
            return deepcopy(self.run)
        if path.startswith("/git/ref/heads/"):
            branch = path.removeprefix("/git/ref/heads/")
            assert branch in ("main", "release/next"), f"outside branch name in an API path: {branch}"
            sha = self.refs.get(branch)
            return {"object": {"sha": sha}} if sha else None
        raise AssertionError(path)

    def pages(self, path, *, list_key=None, **parameters):
        if path == f"/actions/runs/500/attempts/{self.run['run_attempt']}/jobs":
            assert list_key == "jobs"
            return self.jobs
        if path.startswith("/check-runs/"):
            return [{"message": message} for message in self.messages]
        if path == "/actions/workflows/9/runs":
            assert list_key == "workflow_runs" and parameters == {"head_sha": SHA, "event": self.run["event"]}
            return self.runs
        if path == "/pulls":
            owner, _, branch = parameters["head"].partition(":")
            return [pr for pr in self.pulls
                    if parameters["state"] in ("all", pr["state"])
                    and pr["head"]["repo"]["full_name"].startswith(owner + "/") and pr["head"]["ref"] == branch]
        raise AssertionError(path)


class UnassignedJobTests(unittest.TestCase):
    def test_real_shape_of_a_job_that_never_got_a_runner(self):
        self.assertTrue(unassigned(job(), [NOT_ACQUIRED, CAPACITY]))
        self.assertTrue(unassigned(job(runner_id=None), [NOT_ACQUIRED]))

    def test_either_the_annotation_or_the_full_wait_is_enough(self):
        self.assertTrue(unassigned(job(minutes=3), [NOT_ACQUIRED]))
        self.assertTrue(unassigned(job(minutes=14), []))
        self.assertFalse(unassigned(job(minutes=13), []))
        self.assertFalse(unassigned(job(minutes=13), [CAPACITY]))

    def test_a_cancellation_by_another_run_or_a_person_never_counts(self):
        for message in (SUPERSEDED, "The run was canceled by @someone.", "The run was cancelled by @someone."):
            with self.subTest(message=message):
                self.assertFalse(unassigned(job(minutes=20), [CAPACITY, message]))

    def test_a_job_that_started_never_counts(self):
        for changes in ({"steps": [{"name": "Set up job"}]}, {"runner_id": 12}, {"conclusion": "failure"},
                        {"conclusion": "timed_out"}, {"conclusion": None, "completed_at": None}):
            with self.subTest(changes=changes):
                self.assertFalse(unassigned(job(**changes), [NOT_ACQUIRED]))


class DecisionTests(unittest.TestCase):
    def assertRerun(self, api, attempt=1):
        self.assertIsNone(refusal(api, 500, attempt))

    def assertLeftAlone(self, api, reason, attempt=1):
        self.assertRegex(refusal(api, 500, attempt) or "would rerun", reason)

    def test_pull_request_that_only_lacked_a_runner(self):
        self.assertRerun(API(workflow_run(), [ran("check"), job(), ran("docs", "skipped")]))

    def test_one_real_failure_leaves_the_run_alone(self):
        for conclusion in ("failure", "timed_out", "cancelled", "action_required", "startup_failure", None):
            with self.subTest(conclusion=conclusion):
                self.assertLeftAlone(API(workflow_run(), [job(), ran("check", conclusion)]), "check")

    def test_a_failure_without_an_unsuccessful_job_is_left_alone(self):
        self.assertLeftAlone(API(workflow_run(), [ran("check")]), "No job")
        self.assertLeftAlone(API(workflow_run(), []), "No job")

    def test_superseded_run_is_left_alone(self):
        # GitHub concludes a superseded run as cancelled, a run without a runner as failure.
        self.assertLeftAlone(API(workflow_run(conclusion="cancelled"), [job()]), "cancelled")
        self.assertLeftAlone(API(workflow_run(), [job(minutes=20)], messages=[SUPERSEDED]), "platform")

    def test_only_the_latest_finished_attempt_counts(self):
        self.assertLeftAlone(API(workflow_run(run_attempt=2), [job()]), "attempt")
        self.assertLeftAlone(API(workflow_run(status="queued", conclusion=None), [job()]), "attempt")

    def test_number_of_reruns_is_bounded(self):
        self.assertEqual(MAX_RERUNS, 12)
        self.assertRerun(API(workflow_run(run_attempt=12), [job()]), attempt=12)
        self.assertLeftAlone(API(workflow_run(run_attempt=13), [job()]), "12", attempt=13)

    def test_other_workflows_are_left_alone(self):
        self.assertLeftAlone(API(workflow_run(path=".github/workflows/copy.yml"), [job()]), "copy.yml")

    def test_outdated_or_closed_pull_request_is_left_alone(self):
        moved = pull_request(head=dict(pull_request()["head"], sha=OTHER))
        elsewhere = pull_request(head=dict(pull_request()["head"], repo={"full_name": "IamK77/copy"}))
        for pulls in ([], [moved], [pull_request(state="closed")], [elsewhere]):
            with self.subTest(pulls=pulls):
                self.assertLeftAlone(API(workflow_run(), [job()], pulls=pulls), "no longer current")
        self.assertLeftAlone(API(workflow_run(head_repository=None), [job()]), "no longer current")

    def test_fork_pull_request_is_found_in_its_own_repository(self):
        fork = {"full_name": "someone/Lattice", "owner": {"login": "someone"}}
        pulls = [pull_request(head={"sha": SHA, "ref": "fix/topic", "repo": {"full_name": "someone/Lattice"}})]
        self.assertRerun(API(workflow_run(head_repository=fork), [job()], pulls=pulls))
        self.assertLeftAlone(API(workflow_run(head_repository=fork), [job()]), "no longer current")

    def test_main_is_rerun_only_at_its_head(self):
        run = workflow_run(event="push", head_branch="main")
        self.assertRerun(API(run, [job()]))
        self.assertLeftAlone(API(run, [job()], refs={"main": OTHER}), "no longer current")
        self.assertLeftAlone(API(dict(run, head_branch="other"), [job()], refs={"other": SHA}), "no longer current")

    def test_a_newer_run_of_the_same_commit_wins(self):
        # Editing a pull request starts another run of the same commit in the same concurrency group.
        run = workflow_run()
        self.assertLeftAlone(API(run, [job()], runs=[dict(run, id=501), run]), "newer run")
        self.assertRerun(API(run, [job()], runs=[run, dict(run, id=499)]))
        self.assertRerun(API(run, [job()], runs=[dict(run, id=501, head_branch="fix/other"), run]))

    def test_publication_follows_the_merged_release_pull_request(self):
        run = workflow_run(path=RELEASE, head_branch="release/next")
        head = dict(pull_request()["head"], ref="release/next")
        merged = pull_request(state="closed", merged_at="2026-12-24T08:09:18Z", head=head)
        jobs = [ran("identity"), job("build / package (aarch64-apple-darwin)"), job("publish", "skipped")]
        # The candidate branch and main may both have moved on.
        self.assertRerun(API(run, jobs, pulls=[merged], refs={"main": OTHER, "release/next": OTHER}))
        for pulls in ([dict(merged, merged_at=None)], [dict(merged, head=dict(head, sha=OTHER))],
                      [dict(merged, base={"ref": "other"})]):
            with self.subTest(pulls=pulls):
                self.assertLeftAlone(API(run, jobs, pulls=pulls), "no longer current")

    def test_publication_route_is_closed_to_other_branches_and_repositories(self):
        merged = pull_request(state="closed", merged_at="2026-12-24T08:09:18Z")
        self.assertLeftAlone(API(workflow_run(path=RELEASE), [job()], pulls=[merged]), "no longer current")
        fork = {"full_name": "someone/Lattice", "owner": {"login": "someone"}}
        head = {"sha": SHA, "ref": "release/next", "repo": {"full_name": "someone/Lattice"}}
        run = workflow_run(path=RELEASE, head_branch="release/next", head_repository=fork)
        self.assertLeftAlone(API(run, [job()], pulls=[dict(merged, head=head)]), "no longer current")

    def test_release_preview_is_rerun_only_for_the_current_candidate(self):
        run = workflow_run(path=RELEASE, event="workflow_dispatch", head_branch="release/next")
        self.assertRerun(API(run, [job()]))
        self.assertLeftAlone(API(run, [job()], refs={"release/next": OTHER}), "no longer current")
        self.assertLeftAlone(API(run, [job()], refs={}), "no longer current")

    def test_branch_names_never_reach_an_api_path(self):
        for event in ("push", "workflow_dispatch", "schedule"):
            with self.subTest(event=event):
                run = workflow_run(event=event, head_branch="../../elsewhere")
                self.assertLeftAlone(API(run, [job()]), "no longer current")


class RerunTests(unittest.TestCase):
    def attempt(self, api, attempt=1):
        with mock.patch("rerun_unassigned.time.sleep") as slept, mock.patch("builtins.print"):
            rerun(api, 500, attempt)
        return slept.call_count

    def test_reruns_once(self):
        api = API(workflow_run(), [job()])
        self.assertEqual(self.attempt(api), 0)
        self.assertEqual(api.reruns, 1)

    def test_refusal_changes_nothing(self):
        api = API(workflow_run(), [ran("check", "failure")])
        self.attempt(api)
        self.assertEqual(api.reruns, 0)

    def test_a_brief_api_failure_does_not_end_the_retries(self):
        errors = (ConnectionResetError("lost"), RuntimeError("HTTP 502"), IncompleteRead(b""),
                  json.JSONDecodeError("truncated", "", 0))
        for method, error in [("POST", errors[0]), *(("GET", error) for error in errors)]:
            with self.subTest(method=method, error=error):
                api = API(workflow_run(), [job()])
                api.failures = [(method, error, False)]
                self.assertEqual(self.attempt(api), 1)
                self.assertEqual(api.reruns, 1)

    def test_a_lost_response_never_reruns_twice(self):
        api = API(workflow_run(), [job()])
        api.failures = [("POST", RuntimeError("HTTP 502"), True)]
        self.attempt(api)
        self.assertEqual(api.reruns, 1)

    def test_a_lasting_api_failure_is_reported(self):
        api = API(workflow_run(), [job()])
        api.failures = [("GET", RuntimeError("HTTP 403"), False)] * 9
        with self.assertRaises(RuntimeError):
            self.attempt(api)
        self.assertEqual(api.reruns, 0)

    def test_event_supplies_only_the_run_and_attempt(self):
        event = {"workflow_run": {"id": 500, "run_attempt": 3, "head_branch": "$(touch x)"}}
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "event.json")
            path.write_text(json.dumps(event))
            with mock.patch.dict("os.environ", {"GITHUB_EVENT_PATH": str(path)}), \
                    mock.patch("rerun_unassigned.GitHub") as client, mock.patch("rerun_unassigned.rerun") as called:
                rerun_unassigned.main()
        called.assert_called_once_with(client.return_value, 500, 3)


if __name__ == "__main__":
    unittest.main()
