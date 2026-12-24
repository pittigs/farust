#!/usr/bin/env python3
"""`/claim` and `/unclaim` on issues (CONTRIBUTING.md, "Claim before you start").

    claim_command.py command   answer one issue comment (env: BODY, AUTHOR, ISSUE, COMMENT_ID)
    claim_command.py release   give back claims older than STALE_DAYS that no open pull request mentions

Both need GH_TOKEN and REPO (owner/name) and talk to GitHub through the `gh` CLI. The comment's text and
author arrive as environment variables and are only compared and passed as API fields, never run.
"""

import datetime as dt
import json
import os
import subprocess
import sys

# An issue with one of these labels is not claimed as a whole.
NOT_CLAIMABLE = {"tracker", "proposal", "not claimable"}
# For this long after an issue is filed only its author can claim it.
AUTHOR_HEAD_START = dt.timedelta(hours=1)
# A claim without an open pull request that mentions the issue is released after this many days.
STALE_DAYS = 5
# Open issues one person can hold at a time.
MAX_CLAIMS = 8
AGENT_PREFIX = "\U0001f916 Agent:"


def api(method, path, fields=None, paginate=False):
    """Call the GitHub API; returns the decoded JSON (None for an empty body)."""
    cmd = ["gh", "api", "-X", method, path]
    if paginate:
        cmd += ["--paginate", "--slurp"]
    stdin = None
    if fields is not None:
        cmd += ["--input", "-"]
        stdin = json.dumps(fields)
    out = subprocess.run(cmd, input=stdin, capture_output=True, text=True)
    if out.returncode != 0:
        raise RuntimeError(f"gh api {method} {path}: {out.stderr.strip()}")
    if not out.stdout.strip():
        return None
    data = json.loads(out.stdout)
    if paginate:
        return [item for page in data for item in page]
    return data


def parse_command(body):
    """`/claim` or `/unclaim` when the comment's first line is exactly that command, else None."""
    lines = body.strip().splitlines()
    first = lines[0].strip() if lines else ""
    if first.startswith(AGENT_PREFIX):
        first = first[len(AGENT_PREFIX) :].strip()
    return first if first in ("/claim", "/unclaim") else None


def parse_time(stamp):
    return dt.datetime.fromisoformat(stamp.replace("Z", "+00:00"))


def claim_refusal(issue, author, held, now):
    """Why `author` cannot claim `issue` right now, or None when they can. `held` = open issues they hold."""
    if issue.get("pull_request"):
        return "Claims are for issues. A pull request already belongs to its author."
    if issue["state"] != "open":
        return "This issue is closed."
    labels = {label["name"].lower() for label in issue.get("labels", [])}
    blocked = sorted(labels & NOT_CLAIMABLE)
    if blocked:
        return (
            f"This issue is labelled `{blocked[0]}` and is not claimed as a whole. "
            "Claim one of the issues it lists, or open one for the part you take."
        )
    holders = [a["login"] for a in issue.get("assignees", [])]
    if author in holders:
        return "You already hold this issue."
    if holders:
        return f"This issue is taken by `{holders[0]}`. Pick another, or ask in this thread."
    filer = issue["user"]
    in_head_start = now - parse_time(issue["created_at"]) < AUTHOR_HEAD_START
    if in_head_start and filer["login"] != author and filer.get("type") != "Bot":
        return "For the first hour only the person who filed an issue can claim it. Try again a little later."
    if held >= MAX_CLAIMS:
        return f"You already hold {held} open issues (the limit is {MAX_CLAIMS}). Finish or `/unclaim` one first."
    return None


def is_stale(assigned_at, now, has_open_pr):
    return not has_open_pr and now - assigned_at > dt.timedelta(days=STALE_DAYS)


def reply(repo, issue, text):
    api("POST", f"repos/{repo}/issues/{issue}/comments", {"body": text})


def cmd_command():
    repo, issue_no = os.environ["REPO"], os.environ["ISSUE"]
    author, body = os.environ["AUTHOR"], os.environ.get("BODY", "")
    command = parse_command(body)
    if command is None:
        return
    issue = api("GET", f"repos/{repo}/issues/{issue_no}")
    holders = [a["login"] for a in issue.get("assignees", [])]
    if command == "/unclaim":
        if author not in holders:
            reply(repo, issue_no, "You do not hold this issue, so there is nothing to give back.")
            return
        api("DELETE", f"repos/{repo}/issues/{issue_no}/assignees", {"assignees": [author]})
        reply(repo, issue_no, f"`{author}` gave this issue back. It is free to claim.")
        return
    open_assigned = api("GET", f"repos/{repo}/issues?state=open&assignee={author}&per_page=100", paginate=True)
    held = sum(1 for i in open_assigned if not i.get("pull_request"))
    refusal = claim_refusal(issue, author, held, dt.datetime.now(dt.timezone.utc))
    if refusal:
        reply(repo, issue_no, refusal)
        return
    result = api("POST", f"repos/{repo}/issues/{issue_no}/assignees", {"assignees": [author]})
    if author not in [a["login"] for a in (result or {}).get("assignees", [])]:
        reply(repo, issue_no, "GitHub did not accept the assignment. A maintainer will look at it.")
        return
    reply(
        repo,
        issue_no,
        f"`{author}` has claimed this issue. Open a pull request (a draft is fine) that says `Fixes #{issue_no}` "
        f"within {STALE_DAYS} days, or the claim is released. `/unclaim` gives it back.",
    )


def cmd_release():
    repo = os.environ["REPO"]
    now = dt.datetime.now(dt.timezone.utc)
    issues = api("GET", f"repos/{repo}/issues?state=open&assignee=*&per_page=100", paginate=True)
    for issue in issues:
        if issue.get("pull_request"):
            continue
        number = issue["number"]
        timeline = api("GET", f"repos/{repo}/issues/{number}/timeline?per_page=100", paginate=True)
        has_open_pr = any(
            event.get("event") == "cross-referenced"
            and (event.get("source", {}).get("issue") or {}).get("pull_request")
            and event["source"]["issue"].get("state") == "open"
            for event in timeline
        )
        for holder in [a["login"] for a in issue.get("assignees", [])]:
            assigned = [
                parse_time(event["created_at"])
                for event in timeline
                if event.get("event") == "assigned" and (event.get("assignee") or {}).get("login") == holder
            ]
            if not assigned or not is_stale(max(assigned), now, has_open_pr):
                continue
            api("DELETE", f"repos/{repo}/issues/{number}/assignees", {"assignees": [holder]})
            reply(
                repo,
                number,
                f"The claim of `{holder}` is released: {STALE_DAYS} days passed without an open pull request "
                "that mentions this issue. It is free to claim again with `/claim`.",
            )
            print(f"released #{number} from {holder}")


def main():
    mode = sys.argv[1] if len(sys.argv) > 1 else ""
    if mode == "command":
        cmd_command()
    elif mode == "release":
        cmd_release()
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
