#!/usr/bin/env python3
"""
Mine real aggregate patterns from Google's android_control dataset (via Hugging Face
`smolagents/android-control`) into compact, privacy-safe skill priors for Octodroid.

Never retains screenshots or raw user input text. Outputs aggregate action distributions,
common action sequences (bigrams/trigrams), median step counts, and common apps per domain.
"""

from __future__ import annotations

import argparse
import collections
import json
import statistics
import urllib.request
from pathlib import Path

DOMAIN_KEYWORDS: dict[str, list[str]] = {
    "messaging": ["message", "sms", "whatsapp", "telegram", "chat", "send", "reply", "mail", "gmail", "email", "inbox"],
    "settings-permissions": ["settings", "wifi", "wi-fi", "bluetooth", "battery", "permission", "display", "brightness", "sound", "volume", "airplane", "hotspot", "dark", "notification"],
    "search-discovery": ["search", "find", "lookup", "browse", "filter", "compare", "price", "cart", "shop", "buy", "store", "product", "schedule", "flight", "hotel", "cruise", "restaurant", "youtube", "map"],
    "text-input-forms": ["contact", "save", "add", "create", "form", "note", "calendar", "event", "reminder", "alarm", "timer", "register", "login", "fill", "enter", "type"],
    "media-files": ["photo", "camera", "gallery", "image", "video", "music", "play", "download", "upload", "file", "pdf", "record"],
    "universal-navigation": ["open", "go", "navigate", "scroll", "back", "home", "menu", "tab", "check", "view", "show"],
}

HF_ROWS_URL = (
    "https://datasets-server.huggingface.co/rows"
    "?dataset=smolagents/android-control&config=default&split={split}&offset={offset}&length={length}"
)


def classify_goal(goal: str) -> str:
    g = goal.lower()
    best_domain = "universal-navigation"
    best_hits = 0
    for domain, kws in DOMAIN_KEYWORDS.items():
        if domain == "universal-navigation":
            continue
        hits = sum(1 for kw in kws if kw in g)
        if hits > best_hits:
            best_hits = hits
            best_domain = domain
    return best_domain


def fetch_episodes(split: str, total: int, chunk: int = 5) -> list[dict]:
    episodes: list[dict] = []
    offset = 0
    while len(episodes) < total:
        length = min(chunk, total - len(episodes))
        url = HF_ROWS_URL.format(split=split, offset=offset, length=length)
        req = urllib.request.Request(url, headers={"User-Agent": "octodroid-skill-miner/1.0"})
        with urllib.request.urlopen(req, timeout=45) as resp:
            payload = json.loads(resp.read().decode("utf-8"))
        rows = payload.get("rows", [])
        if not rows:
            break
        for entry in rows:
            r = entry.get("row", {})
            # Drop screenshots immediately — never store image payloads or typed text.
            actions = []
            for a in r.get("actions") or []:
                actions.append(
                    {
                        "action_type": str(a.get("action_type") or "").strip().lower(),
                        "app_name": str(a.get("app_name") or "").strip() if a.get("app_name") else "",
                        "direction": str(a.get("direction") or "").strip().lower() if a.get("direction") else "",
                    }
                )
            episodes.append(
                {
                    "episode_id": r.get("episode_id"),
                    "goal": str(r.get("goal") or "").strip(),
                    "actions": actions,
                }
            )
        offset += len(rows)
        print(f"fetched {len(episodes)}/{total} episodes (offset={offset})", flush=True)
    return episodes


def mine_priors(episodes: list[dict], split: str) -> dict:
    by_domain: dict[str, list[dict]] = collections.defaultdict(list)
    for ep in episodes:
        dom = classify_goal(ep["goal"])
        by_domain[dom].append(ep)

    domains_out: dict[str, dict] = {}
    for domain in sorted(DOMAIN_KEYWORDS.keys()):
        eps = by_domain.get(domain, [])
        if not eps:
            continue
        action_counts: collections.Counter[str] = collections.Counter()
        seq2_counts: collections.Counter[str] = collections.Counter()
        seq3_counts: collections.Counter[str] = collections.Counter()
        app_counts: collections.Counter[str] = collections.Counter()
        lengths: list[int] = []

        for ep in eps:
            seq = [a["action_type"] for a in ep["actions"] if a["action_type"]]
            lengths.append(len(seq))
            for a in ep["actions"]:
                if a["action_type"]:
                    action_counts[a["action_type"]] += 1
                if a["app_name"]:
                    app_counts[a["app_name"]] += 1
            for i in range(len(seq) - 1):
                seq2_counts[f"{seq[i]} -> {seq[i+1]}"] += 1
            for i in range(len(seq) - 2):
                seq3_counts[f"{seq[i]} -> {seq[i+1]} -> {seq[i+2]}"] += 1

        total_actions = max(1, sum(action_counts.values()))
        domains_out[domain] = {
            "episodes": len(eps),
            "medianSteps": round(float(statistics.median(lengths)), 1) if lengths else 0.0,
            "avgSteps": round(float(statistics.mean(lengths)), 1) if lengths else 0.0,
            "actionShare": {
                k: round(v / total_actions, 3) for k, v in action_counts.most_common(6)
            },
            "topBigrams": [k for k, _ in seq2_counts.most_common(4)],
            "topTrigrams": [k for k, _ in seq3_counts.most_common(3)],
            "commonApps": [k for k, _ in app_counts.most_common(5)],
        }

    return {
        "source": "smolagents/android-control",
        "split": split,
        "totalEpisodes": len(episodes),
        "domains": domains_out,
    }


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--split", default="train")
    parser.add_argument("--count", type=int, default=20)
    parser.add_argument("--chunk", type=int, default=5)
    parser.add_argument(
        "--out",
        default="desktop/assets/android_control_skill_priors.json",
    )
    args = parser.parse_args()

    episodes = fetch_episodes(args.split, args.count, args.chunk)
    priors = mine_priors(episodes, args.split)
    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(priors, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {out_path} ({len(episodes)} episodes across {len(priors['domains'])} domains)")


if __name__ == "__main__":
    main()
