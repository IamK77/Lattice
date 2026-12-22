#!/usr/bin/env python3
"""A tool that searches the conversation it is part of.

Shows the bridge feature `history.read` (docs/contracts/06): it asks the core
for events instead of opening the ledger's files. Its manifest needs
"bridgeFeatures": ["history.read"]. One tool, `Recall`, with the arguments
`query` and `limit`; it returns the newest messages that contain the query.
"""
import json
import sys

SPOKEN = ["core.input.user_message", "core.output.reply"]
readable = False
asked = 0


class Cancelled(Exception):
    pass


def say(line):
    print(json.dumps(line), flush=True)


def read(**request):
    """Ask the core, and wait for the answer to this very request."""
    global asked
    asked += 1
    say({"read": {"req": asked, **request}})
    for line in sys.stdin:
        message = json.loads(line)
        if "cancel" in message:
            raise Cancelled
        if "stop" in message:
            sys.exit()
        result = message.get("readResult", {})
        if result.get("req") == asked:
            if "error" in result:
                raise LookupError(result["error"]["message"])
            return result
    sys.exit()


def recall(query, limit):
    if not readable:
        raise LookupError("this version of Lattice does not let components read history")
    found = []
    page = read(op="page", types=SPOKEN)["events"]
    while page and len(found) < limit:
        for event in reversed(page):
            text = event["payload"].get("text") or ""
            if query.lower() in text.lower() and len(found) < limit:
                found.append({"event": event["id"], "text": text})
        page = read(op="page", types=SPOKEN, before=page[0]["seq"])["events"]
    return found


for line in sys.stdin:
    message = json.loads(line)
    if "hello" in message:
        readable = "history.read" in message["hello"].get("features", [])
    if "stop" in message:
        break
    if "deliver" not in message:
        continue
    event = message["deliver"]["event"]
    call = event["payload"]
    arguments = call.get("arguments") or {}
    answer = {"call": call.get("call"), "status": "ok"}
    try:
        answer["result"] = recall(str(arguments.get("query", "")), int(arguments.get("limit", 5)))
    except Cancelled:
        answer["status"] = "cancelled"
    except (LookupError, ValueError) as error:
        answer["status"] = "error"
        answer["error"] = {"code": "recall.failed", "message": str(error), "blame": "environment"}
    say({"emit": {
        "port": "outcome",
        "type": "core.tool.exec_completed",
        "causes": [event["id"]],
        "payload": answer,
    }})
    say({"processed": True})
