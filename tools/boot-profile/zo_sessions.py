#!/usr/bin/env python3
"""Conversations for the real zo of a measured window (measure.sh --full-shape).

usage: zo_sessions.py <fresh folder> <MB per conversation>

Writes, under the folder it is given and nowhere else, ten stored
conversations of that size, a settings file, and `env`: the environment, one
NAME=value a line, that keeps a zo started with it inside this folder — its
own store and state, a provider address nobody answers, a dummy key, and no
keychain, account file or model list of the person's.
"""
import json
import os
import sys

CONVERSATIONS = 10
MODEL = "claude-sonnet-5-6"
# One message's text: a tool's long answer, the bulk of a long conversation.
MESSAGE_BYTES = 8 * 1024
WORDS = "the build step finished and its output was read again before the next edit "


def conversation(number, size):
    ident = f"00000000-0000-4000-8000-{number:012}"
    yield ident, {"type": "session_meta", "version": 1, "session_id": ident,
                  "created_at_ms": 1, "updated_at_ms": 1}
    body = (WORDS * (MESSAGE_BYTES // len(WORDS) + 1))[:MESSAGE_BYTES]
    for at in range(size // MESSAGE_BYTES):
        yield ident, {"type": "message", "turn_index": at // 2,
                      "message": {"role": "assistant" if at % 2 else "user",
                                  "blocks": [{"type": "text", "text": f"{at} {body}"}]}}


def main():
    root, size = os.path.abspath(sys.argv[1]), int(sys.argv[2]) * 1024 * 1024
    for name in ("config", "state", "store/sessions", "store/session-prefs"):
        os.makedirs(os.path.join(root, name))
    with open(os.path.join(root, "config/settings.json"), "w") as held:
        json.dump({"smart": {"autoClassifier": "off"}, "mcpServers": {}}, held)
    for at in range(CONVERSATIONS):
        # The even numbers: measure.sh gives the odd ones to the claude stand-in.
        lines = list(conversation(2 * at, size))
        ident = lines[0][0]
        with open(os.path.join(root, "store/sessions", f"{ident}.jsonl"), "w") as held:
            for _, line in lines:
                held.write(json.dumps(line) + "\n")
        with open(os.path.join(root, "store/session-prefs", f"{ident}.json"), "w") as held:
            json.dump({"model": MODEL}, held)
    env = {"ZO_CONFIG_HOME": f"{root}/config", "ZO_SESSION_ROOT": f"{root}/store",
           "ZO_STATE_DIR": f"{root}/state", "ZO_DISABLE_MODEL_DISCOVERY": "1",
           "ZO_DISABLE_KEYCHAIN": "1", "ZO_DISABLE_EXTERNAL_CREDENTIALS": "1",
           "ZO_CLAUDE_HOME": "", "ZO_CODEX_HOME": "",
           "ANTHROPIC_BASE_URL": "http://127.0.0.1:9", "ANTHROPIC_API_KEY": "test-dummy-key"}
    with open(os.path.join(root, "env"), "w") as held:
        held.writelines(f"{name}={value}\n" for name, value in env.items())


if __name__ == "__main__":
    main()
