#!/usr/bin/env bash
# run only in an explicitly owned disposable Linux VM; never a shared daemon.
set -euo pipefail
if [[ $# -lt 3 || $# -gt 4 || ${EV_COW_EXPERIMENT:-} != 1 || $(id -u) != 0 ]]; then
    echo "usage: EV_COW_EXPERIMENT=1 $0 LAB_BINARY LIVE_TEST_BINARY NEW_OUTPUT_DIRECTORY [TEST_FILTER]" >&2
    exit 2
fi
binary=$(realpath "$1")
tests=$(realpath "$2")
[[ -x $binary && -x $tests ]]
mkdir -- "$3"
output=$(realpath "$3")
mkdir "$output/work"
[[ $(findmnt -n -o FSTYPE -T "$output/work") == ext4 ]]
{
    date -u
    uname -a
    cat /etc/os-release
    lscpu
    free -b
    containerd --version
    runc --version
    git --version
    python3 --version
    findmnt -T "$output/work"
    df -B1 "$output/work"
    df -i "$output/work"
    sha256sum "$binary" "$tests"
    printf 'samples=%s\n' "${EV_COW_SAMPLES:-30}"
    if [[ -n ${EV_COW_SOURCE_ARCHIVE:-} ]]; then
        sha256sum "$EV_COW_SOURCE_ARCHIVE"
        printf 'operator_source_commit=%s\n' "${EV_COW_SOURCE_COMMIT:-}"
        "$EV_COW_CARGO" --version
    fi
} | tee "$output/environment.txt"
"$tests" --list | tee "$output/tests.txt"
for name in fundamentals crashes daemon_restart runtime_roots file_apis creation parallel_retention rust_builds; do
    grep -Fxq "$name: test" "$output/tests.txt"
done
if [[ $# == 4 ]]; then
    case "$4" in
        fundamentals|crashes|daemon_restart|runtime_roots|file_apis|creation|parallel_retention|rust_builds) ;;
        *) echo "unknown test filter" >&2; exit 2 ;;
    esac
fi
args=(--ignored --nocapture --test-threads=1)
if [[ $# == 4 ]]; then args+=("$4");
elif [[ -z ${EV_COW_SOURCE_ARCHIVE:-} ]]; then args+=(--skip rust_builds); fi
# pipefail preserves a failed test runner even when evidence capture succeeds.
EV_COW_ROOT="$output/work" EV_COW_BINARY="$binary" \
    "$tests" "${args[@]}" 2>&1 | tee "$output/raw.log"
{
    df -B1 "$output/work"
    df -i "$output/work"
    findmnt -rn -o TARGET | grep -F "$output/work" || true
    find "$output/work" -mindepth 1 -maxdepth 1 -printf '%f\n'
} | tee "$output/after.txt"
