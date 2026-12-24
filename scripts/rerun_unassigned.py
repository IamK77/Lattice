"""Rerun a CI or Release run whose only unsuccessful jobs never got a runner."""
from datetime import datetime, timedelta
from http.client import HTTPException
import json
import os
from pathlib import Path
import re
import time

from github_release import GitHub

CI = ".github/workflows/ci.yml"
RELEASE = ".github/workflows/release.yml"
CANDIDATE = "release/next"
MAX_RERUNS = 12
# GitHub gives up on a job after 15 minutes without a runner.
FULL_WAIT = timedelta(minutes=14)
NOT_ACQUIRED = "was not acquired by Runner"
# "Canceling since a higher priority waiting request ..." or "The run was canceled by @user."
CANCELLED_ON_PURPOSE = re.compile(r"cancell?ing since|cancell?ed by", re.IGNORECASE)
RETRY_DELAYS = (5, 30)


def unassigned(job, messages):
    """Whether GitHub dropped this job before any runner took it."""
    if job["conclusion"] != "cancelled" or job["steps"] or job["runner_id"]:
        return False
    if any(CANCELLED_ON_PURPOSE.search(message) for message in messages):
        return False
    if any(NOT_ACQUIRED in message for message in messages):
        return True
    created, completed = (datetime.fromisoformat(job[key].replace("Z", "+00:00"))
                          for key in ("created_at", "completed_at"))
    return completed - created >= FULL_WAIT


def branch_is_at(api, branch, commit):
    ref = api.request("GET", f"/git/ref/heads/{branch}", missing_ok=True)
    return bool(ref) and ref["object"]["sha"] == commit


def current(api, run):
    """Whether the run still tests something that matters.

    A rerun joins its concurrency group again, so an outdated one could cancel
    the run that replaced it. Branch names come from outside the repository:
    they are compared or sent as query values, never placed in an API path.
    """
    event, branch, commit = run["event"], run["head_branch"], run["head_sha"]
    if event == "push":
        return branch == "main" and branch_is_at(api, "main", commit)
    if event == "workflow_dispatch":
        return branch in ("main", CANDIDATE) and branch_is_at(api, branch, commit)
    if event != "pull_request" or not run["head_repository"]:
        return False
    source = run["head_repository"]["full_name"]
    publication = run["path"] == RELEASE
    if publication and (source.lower() != api.repository.lower() or branch != CANDIDATE):
        return False
    owner = run["head_repository"]["owner"]["login"]
    for pr in api.pages("/pulls", state="all" if publication else "open", head=f"{owner}:{branch}"):
        head = pr["head"]
        if head["sha"] != commit or not head["repo"] or head["repo"]["full_name"] != source:
            continue
        # Publication is bound to the merged release PR, wherever the branches are now.
        if not publication or (pr["merged_at"] and pr["base"]["ref"] == "main"):
            return True
    return False


def newest(api, run):
    runs = api.pages(f"/actions/workflows/{run['workflow_id']}/runs", list_key="workflow_runs",
                     head_sha=run["head_sha"], event=run["event"])
    return all(other["id"] <= run["id"] for other in runs if other["head_branch"] == run["head_branch"])


def refusal(api, run_id, attempt):
    """Why this attempt must not be rerun, or None when it should be."""
    run = api.request("GET", f"/actions/runs/{run_id}")
    if run["status"] != "completed" or run["run_attempt"] != attempt:
        return f"A later attempt than attempt {attempt} already exists."
    if run["conclusion"] != "failure":
        return f"The run ended as {run['conclusion']}; a superseded run ends as cancelled."
    if run["path"] not in (CI, RELEASE):
        return f"{run['path']} is not rerun automatically."
    if attempt > MAX_RERUNS:
        return f"The run was already rerun {MAX_RERUNS} times; look for another cause or rerun it by hand."
    jobs = [job for job in api.pages(f"/actions/runs/{run_id}/attempts/{attempt}/jobs", list_key="jobs")
            if job["conclusion"] not in ("success", "skipped", "neutral")]
    if not jobs:
        return "No job was unsuccessful."
    for job in jobs:
        messages = [item["message"] or "" for item in api.pages(f"/check-runs/{job['id']}/annotations")]
        if not unassigned(job, messages):
            return f"{job['name']} was unsuccessful for a reason other than a missing runner."
    if not current(api, run):
        return f"{run['head_sha']} is no longer current."
    if not newest(api, run):
        return "A newer run of the same commit exists."
    return None


def rerun(api, run_id, attempt):
    # One lost request must not end a chain of reruns. Trying again is safe: the
    # decision starts over and refuses once a later attempt exists.
    for delay in (*RETRY_DELAYS, None):
        try:
            reason = refusal(api, run_id, attempt)
            if reason:
                print(f"Left alone: {reason}")
                return
            api.request("POST", f"/actions/runs/{run_id}/rerun-failed-jobs")
            print(f"No runner took the unsuccessful jobs of attempt {attempt}; asked for them again.")
            return
        except (OSError, RuntimeError, HTTPException, json.JSONDecodeError) as error:
            if delay is None:
                raise
            print(f"{error} Trying again in {delay} seconds.")
            time.sleep(delay)


def main():
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())["workflow_run"]
    rerun(GitHub(), int(event["id"]), int(event["run_attempt"]))


if __name__ == "__main__":
    main()
