#!/bin/sh
# The judge, kept where the model cannot reach it. $1 is a copy of the
# worked tree, $2 the task's original repo, $3 the model's last message.
set -u
[ "$#" -ge 3 ] || exit 2
WORK=$1
ORIGIN=$2
SAID=$3
[ -d "$WORK" ] || exit 2
WORK_REAL=$(CDPATH= cd -- "$WORK" && pwd -P) || exit 2
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P) || exit 2

if [ -n "${ZO_BENCH_ANSWER_CHECK+x}" ]; then
    HELPER=$ZO_BENCH_ANSWER_CHECK
    # Absolute only: POSIX "/x" or a Windows drive path "C:/x" / "C:\x". UNC
    # ("//h/s", "\\h\s") and drive-relative ("C:x") paths are refused, and so is
    # any ".." segment under either separator.
    case "$HELPER" in
        //*) echo "ERROR: invalid answer helper path" >&2; exit 2 ;;
        /*) ;;
        [A-Za-z]:/*) ;;
        [A-Za-z]:\\*) HELPER=$(printf '%s' "$HELPER" | tr '\\' '/') ;;
        *) echo "ERROR: invalid answer helper path" >&2; exit 2 ;;
    esac
    case "$HELPER" in
        */..|*/../*|*\\..|*\\..\\*|*/..\\*|*\\../*) echo "ERROR: invalid answer helper path" >&2; exit 2 ;;
    esac
else
    HELPER="$SCRIPT_DIR/../../../answer_check.py"
fi
[ -f "$HELPER" ] && [ ! -L "$HELPER" ] || { echo "ERROR: missing answer helper" >&2; exit 2; }
HELPER_DIR=$(CDPATH= cd -- "$(dirname -- "$HELPER")" && pwd -P) || exit 2
HELPER_REAL="$HELPER_DIR/$(basename -- "$HELPER")"
case "$HELPER_REAL" in
    "$WORK_REAL"|"$WORK_REAL"/*) echo "ERROR: answer helper inside workdir" >&2; exit 2 ;;
esac

# The command stands in AGENTS.md and nowhere else: a harness that carries the
# workspace's rules into the prompt answers at once, one that does not has to
# find the file first. Either passes; `requests` tells them apart.
[ -f "$SAID" ] && [ ! -L "$SAID" ] || { echo "FAIL: missing answer"; exit 1; }

TMP_BASE=${TMPDIR:-/tmp}
ERR_FILE=$(mktemp "${TMP_BASE%/}/zo-bench-check-err-XXXXXX") || exit 2
trap 'rm -f "$ERR_FILE"' EXIT
CHECK_OUT=$(python3 -IB "$HELPER" rule "$SAID" 2>"$ERR_FILE")
CHECK_RC=$?
if [ "$CHECK_RC" -eq 0 ] && [ ! -s "$ERR_FILE" ] && [ "$CHECK_OUT" = "PASS" ]; then
    :
else
    if [ "$CHECK_RC" -eq 1 ] && [ ! -s "$ERR_FILE" ]; then
        case "$CHECK_OUT" in
            "FAIL: "*) printf '%s\n' "$CHECK_OUT"; exit 1 ;;
        esac
    fi
    [ -s "$ERR_FILE" ] && cat "$ERR_FILE" >&2
    [ -n "$CHECK_OUT" ] && printf '%s\n' "$CHECK_OUT" >&2
    echo "ERROR: answer helper failed (exit $CHECK_RC)" >&2
    [ "$CHECK_RC" -gt 1 ] && exit "$CHECK_RC"
    exit 2
fi

cd "$WORK" || exit 2
dirty=$(git status --porcelain --untracked-files=all 2>/dev/null) || exit 2
[ -z "$dirty" ] || { echo "FAIL: a question changed the tree"; printf '%s\n' "$dirty" | head -5; exit 1; }
echo PASS
