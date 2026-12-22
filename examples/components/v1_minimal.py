#!/usr/bin/env python3
"""The least a component in its own process has to do: the lines of bridge
protocol v1 as they were in December 2026, and nothing newer.

One tool, `echo`. Kept as it is on purpose: tests run it against every later
core, to show that a component written then still works.
"""
import json
import sys


def say(line):
    print(json.dumps(line), flush=True)


for line in sys.stdin:
    message = json.loads(line)
    if "stop" in message:
        break
    if "deliver" not in message:
        continue  # hello, cancel, and whatever a later version adds
    event = message["deliver"]["event"]
    call = event["payload"]
    say({"notice": {"working": call["call"]}})
    say({"emit": {
        "port": "outcome",
        "type": "core.tool.exec_completed",
        "causes": [event["id"]],
        "payload": {
            "call": call["call"],
            "status": "ok",
            "result": call["arguments"].get("text"),
        },
    }})
    say({"processed": True})
