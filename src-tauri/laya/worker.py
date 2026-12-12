"""Resident, pipe-only worker. Run inside the networkless Inkwell sandbox."""

import json
import resource
import sys

resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
sys.path.append("/packages")

import laya
import torch

if laya.__version__ != "0.6.0":
    raise RuntimeError("Incorrect Laya release")

torch.set_num_threads(min(torch.get_num_threads(), 6))
LABELS = ("Urgent", "Opportunities", "Advertisements", "Junk", "Other")
agent = laya.Agent("/english", device="cpu", expected_sha256=json.loads(sys.argv[1]))


def classify(messages, prompt, criteria):
    questions = {
        "category": {
            "type": "choice",
            "instructions": f"Which category best matches this email? {prompt}",
            "criteria": dict(zip(LABELS, criteria, strict=True)),
        }
    }
    states = [f"From: {sender}\nSubject: {subject}\n{body}" for sender, subject, body in messages]
    # The English encoder has 512 tokens total. Leave at least 188 for email
    # even when all five option descriptions hit Laya's 48-token cap.
    results = agent.predict_batch(states, questions, head_max_len=320)
    return [LABELS.index(result["answers"]["category"]["choice"]) for result in results]


print("ready", flush=True)
for line in sys.stdin:
    print(json.dumps(classify(*json.loads(line))), flush=True)
    del line
