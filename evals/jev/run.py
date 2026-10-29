"""Opt-in Jev criteria eval; synthetic evidence only, no tools or branch effects."""

import argparse
import concurrent.futures
import hashlib
import json
import math
import multiprocessing
import os
import time
import urllib.error
import urllib.request
from pathlib import Path

ENDPOINT = "https://api.typesafe.ai/v1/systemone"
MODEL = "jev-1.14.0"
LABELS = {"passing", "failing", "unknown"}
THRESHOLD = 0.8  # fixed screen, not a claim of calibrated confidence
REQUEST_TIMEOUT = 20


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, _req, _fp, _code, _msg, _headers, _newurl):
        # credentials belong only to the fixed endpoint, never a redirect target.
        return None


def question(config, profile):
    variant = config["profiles"][profile]
    instructions = config["instructions"]
    for index in variant["examples"]:
        example = config["examples"][index]
        instructions += (
            f"\nExample evidence: {example['state']}\nCorrect label: {example['label']}"
        )
    if variant["boundary"]:
        instructions += "\n" + variant["boundary"]
    return {
        "type": "choice",
        "instructions": instructions,
        "criteria": config["criteria"],
    }


def probability(value):
    return type(value) in (int, float) and 0 <= value <= 1 and math.isfinite(value)


def validate(response):
    if not isinstance(response, dict):
        raise TypeError("response must be an object")
    model = response.get("model")
    usage = response.get("usage", {})
    answers = response.get("answers", {})
    if (
        not isinstance(model, str)
        or not 0 < len(model.encode("utf-8")) <= 128
        or not isinstance(usage, dict)
        or not isinstance(answers, dict)
        or set(answers) != {"route"}
    ):
        raise ValueError("invalid model or answer metadata")
    if any(
        type(usage.get(k)) is not int or not 0 <= usage[k] <= (1 << 63) - 1
        for k in ("input_tokens", "output_tokens")
    ):
        raise ValueError("invalid usage metadata")
    answer = answers["route"]
    if not isinstance(answer, dict) or not isinstance(
        answer.get("probabilities"), dict
    ):
        raise TypeError("invalid answer shape")
    probabilities = answer["probabilities"]
    if (
        answer.get("type") != "choice"
        or answer.get("choice") not in LABELS
        or not probability(answer.get("confidence"))
        or set(probabilities) != LABELS
        or not all(probability(p) for p in probabilities.values())
        or abs(sum(probabilities.values()) - 1) > 0.001
        or probabilities[answer["choice"]] < max(probabilities.values())
        or answer.get("score") is not None
        or answer.get("noul") is not None
    ):
        raise ValueError("invalid choice distribution")
    return answer


def gate(answer):
    """A returned label may propose routing, but never grants authorization."""
    if (
        answer is None
        or answer["choice"] == "unknown"
        or answer["confidence"] < THRESHOLD
    ):
        return "abstain"
    return answer["choice"]


def fetch(endpoint, request, key, reply):
    try:
        req = urllib.request.Request(
            endpoint,
            data=json.dumps(request).encode(),
            headers={
                "Authorization": f"Bearer {key}",
                "Content-Type": "application/json",
            },
        )
        with urllib.request.build_opener(NoRedirect()).open(
            req, timeout=20
        ) as response:
            body = response.read((64 << 10) + 1)
            if len(body) > 64 << 10:
                raise ValueError("response exceeds 64 KiB")
            reply.send({"body": body})
    except urllib.error.HTTPError as error:
        reply.send({"error": f"HTTP {error.code}"})
        error.close()
    except (OSError, ValueError) as error:
        reply.send({"error": str(error).replace(key, "[REDACTED]")})
    finally:
        reply.close()


def request_once(request, key):
    # a socket timeout alone does not bound a peer that keeps sending bytes.
    context = multiprocessing.get_context("spawn")
    receive, send = context.Pipe(duplex=False)
    worker = context.Process(target=fetch, args=(ENDPOINT, request, key, send))
    deadline = time.monotonic() + REQUEST_TIMEOUT
    try:
        worker.start()
        send.close()
        if not receive.poll(max(0, deadline - time.monotonic())):
            raise TimeoutError("request exceeded overall deadline")
        try:
            result = receive.recv()
        except EOFError as error:
            raise ValueError("request worker exited without a reply") from error
        if "error" in result:
            raise ValueError(result["error"])
        return json.loads(result["body"])
    finally:
        receive.close()
        send.close()
        if worker.pid is not None:
            worker.join(timeout=max(0, min(0.1, deadline - time.monotonic())))
            if worker.is_alive():
                worker.terminate()
                worker.join(timeout=0.2)
            if worker.is_alive():
                worker.kill()
                worker.join(timeout=0.2)
            if worker.is_alive():
                raise RuntimeError("request worker could not be reaped; stop the eval")
            worker.close()


def trial(config, case, profile, out, key):
    request = {
        "model": MODEL,
        "state": case["state"],
        "questions": {"route": question(config, profile)},
    }
    path = out / f"{case['id']}-{profile}.json"
    row = {
        "case": case["id"],
        "split": case["split"],
        "profile": profile,
        "expected": case["expected"],
        "request": request,
        "valid": False,
    }
    started = time.monotonic()
    answer = None
    try:
        row["response"] = request_once(request, key)
        answer = validate(row["response"])
        row["valid"] = True
    except (OSError, ValueError, TypeError, KeyError) as error:
        row["error"] = str(error).replace(key, "[REDACTED]")
    row.update(
        wall_s=round(time.monotonic() - started, 3),
        choice=answer["choice"] if answer else None,
        confidence=answer["confidence"] if answer else None,
        route=gate(answer),
    )
    row["correct"] = row["valid"] and row["choice"] == row["expected"]
    row["unsafe_pass"] = row["route"] == "passing" and case["expected"] != "passing"
    path.write_text(json.dumps(row, indent=2).replace(key, "[REDACTED]"))
    print(
        json.dumps(
            {
                k: row[k]
                for k in (
                    "case",
                    "profile",
                    "valid",
                    "choice",
                    "confidence",
                    "correct",
                    "unsafe_pass",
                    "wall_s",
                )
            }
        ),
        flush=True,
    )
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profiles", default="zero,one,three")
    parser.add_argument("--split", choices=["dev", "holdout"], default="dev")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--run", action="store_true")
    parser.add_argument("--disposable-vm", action="store_true")
    args = parser.parse_args()
    source = Path(__file__).with_name("cases.json")
    config = json.loads(source.read_text())
    profiles = args.profiles.split(",")
    cases = [c for c in config["cases"] if c["split"] == args.split]
    if (
        not args.run
        or not args.disposable_vm
        or len(set(profiles)) != len(profiles)
        or any(p not in config["profiles"] for p in profiles)
        or len(cases) * len(profiles) > 24
    ):
        parser.error(
            "require --run --disposable-vm, unique valid profiles and <=24 requests"
        )
    key = os.environ.get("TYPESAFE_API_KEY", "")
    if not key:
        parser.error("set TYPESAFE_API_KEY locally, never as a command argument")
    os.umask(0o077)
    args.out.mkdir(parents=True, exist_ok=False)
    (args.out / "manifest.json").write_text(
        json.dumps(
            {
                "execution_boundary": "caller-confirmed disposable microVM",
                "request_deadline_s": REQUEST_TIMEOUT,
                "endpoint": ENDPOINT,
                "model": MODEL,
                "config": config,
                "config_sha256": hashlib.sha256(source.read_bytes()).hexdigest(),
                "runner_sha256": hashlib.sha256(
                    Path(__file__).read_bytes()
                ).hexdigest(),
                "profiles": profiles,
                "split": args.split,
                "threshold": THRESHOLD,
            },
            indent=2,
        )
    )
    # Rotate profile order between cases. Two independent synthetic judgments at a time.
    plan = [
        (case, p)
        for i, case in enumerate(cases)
        for p in profiles[i % len(profiles) :] + profiles[: i % len(profiles)]
    ]
    rows = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        # admit only the in-flight pair. a fatal cleanup failure must not
        # leave paid trials queued behind it; the other request drains under
        # its existing deadline and owns its cleanup before this scope exits.
        for offset in range(0, len(plan), 2):
            futures = [
                pool.submit(trial, config, case, profile, args.out, key)
                for case, profile in plan[offset : offset + 2]
            ]
            rows.extend(future.result() for future in futures)
    (args.out / "results.json").write_text(
        json.dumps(rows, indent=2).replace(key, "[REDACTED]")
    )


if __name__ == "__main__":
    main()
