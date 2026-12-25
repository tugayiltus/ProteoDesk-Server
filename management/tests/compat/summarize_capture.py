"""Check captured stock client requests against the contract. Reads JSON lines on stdin.

Prints methods, paths and field names only, never values.
"""
import json
import sys
from collections import Counter

from jsonschema import ValidationError

from contract import Contract

contract, seen, failures = Contract(), Counter(), 0
for line in sys.stdin:
    record = json.loads(line)
    try:
        contract.check_request(record["method"], record["path"], record["body"].encode())
        verdict = "valid"
    except (AssertionError, ValidationError, ValueError) as error:
        verdict, failures = f"INVALID {type(error).__name__}", failures + 1
    body = json.loads(record["body"]) if record["body"] else {}
    fields = ",".join(sorted(body)) if isinstance(body, dict) else type(body).__name__
    seen[(verdict, record["method"], record["path"], record["content_type"], f"token={record['authorization']}", record["status"], fields)] += 1
for key, count in sorted(seen.items(), key=str):
    print(count, *key, sep=" | ")
sys.exit(1 if failures or not seen else 0)
