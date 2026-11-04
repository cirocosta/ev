#!/bin/sh
# exercise boundary checks without resolving or building real crates.
set -eu

write_fake_cargo() {
    cat >"$1" <<'EOF'
#!/bin/sh
set -eu
[ "$#" = 8 ] && [ "$1" = tree ] && [ "$2" = -p ] &&
    [ "$4" = --edges ] && [ "$5" = normal,build,dev ] &&
    [ "$6" = --prefix ] && [ "$7" = none ] && [ "$8" = --all-features ] || exit 90
printf '%s\n' "$3" >> "$CHECK_TEST_LOG"
if [ "$3" = "$CHECK_TEST_TARGET" ]; then
    [ "$CHECK_TEST_MODE" != failure ] || exit 42
fi
case "$3" in
    ev-protocol) deps='ev-protocol' ;;
    ev-client) deps='ev-client ev-protocol' ;;
    ev-view-ui) deps='ev-view-ui ev-protocol ev-mermaid ev-gui ev-gui-util' ;;
    ev-view-editor) deps='ev-view-editor ev-view-ui ev-protocol ev-mermaid ev-gui' ;;
    ev-gui) deps='ev-gui ev-gui-util ev-gui-collections' ;;
    ev-view-document) deps='ev-view-document ev-view-editor ev-view-ui ev-client ev-protocol ev-mermaid ev-visuals ev-validate' ;;
    *) exit 91 ;;
esac
for dep in $deps serde; do
    printf '%s v0.1.0\n' "$dep"
done
if [ "$3" = "$CHECK_TEST_TARGET" ] && [ "$CHECK_TEST_MODE" = forbidden ]; then
    # cargo tree without a depth limit includes indirect dependencies too.
    printf 'third-party v0.1.0\n%s v0.1.0 (*)\n' "$CHECK_TEST_DEP"
fi
EOF
    chmod +x "$1"
}

fail_case() {
    printf 'FAIL %s: %s\n' "$1" "$2"
    cat "$work/output"
    exit 1
}

# run_case NAME TARGET MODE DEP STATUS: fake cargo misbehaves only for TARGET.
run_case() {
    local name="$1" expected="$5" status=0
    CHECK_TEST_TARGET=$2
    CHECK_TEST_MODE=$3
    CHECK_TEST_DEP=$4
    export CHECK_TEST_TARGET CHECK_TEST_MODE CHECK_TEST_DEP
    : >"$CHECK_TEST_LOG"
    sh "$root/scripts/check-crates.sh" >"$work/output" 2>&1 || status=$?
    [ "$status" -eq "$expected" ] || fail_case "$name" "expected status $expected, got $status"
    if [ "$CHECK_TEST_MODE" = forbidden ]; then
        grep -F "depends on $CHECK_TEST_DEP" "$work/output" >/dev/null ||
            fail_case "$name" 'missing dependency diagnostic'
    fi
    printf 'PASS %s\n' "$name"
}

# reject_deps PREFIX TARGET DEP...: TARGET must fail when it reaches each DEP.
reject_deps() {
    local prefix="$1" target="$2" dep
    shift 2
    for dep; do
        run_case "$prefix-rejects-$dep" "$target" forbidden "$dep" 1
    done
}

main() {
    local crate
    root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
    work=$(mktemp -d "${TMPDIR:-/tmp}/ev-check-crates-test.XXXXXX")
    trap 'rm -rf "$work"' EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    mkdir -p "$work/bin"
    write_fake_cargo "$work/bin/cargo"
    PATH="$work/bin:$PATH"
    CHECK_TEST_LOG="$work/cargo.log"
    export PATH CHECK_TEST_LOG

    run_case allowed-graphs '' allowed '' 0
    [ "$(wc -l <"$CHECK_TEST_LOG" | tr -d ' ')" = 6 ] || {
        echo 'FAIL allowed-graphs: not all six crates checked'
        exit 1
    }
    for crate in ev-protocol ev-client ev-view-ui ev-view-editor ev-view-document ev-gui; do
        run_case "$crate-cargo-failure" "$crate" failure '' 42
        run_case "$crate-server-dependency" "$crate" forbidden ev-server 1
    done
    reject_deps ui ev-view-ui ev-view ev-view-document ev-view-editor ev-client ev-visuals ev-validate
    reject_deps editor ev-view-editor ev-view ev-view-document ev-client ev-visuals ev-validate
    run_case document-rejects-application ev-view-document forbidden ev-view 1
    reject_deps gui ev-gui ev-view ev-view-ui ev-protocol ev-client
    run_case protocol-rejects-client ev-protocol forbidden ev-client 1
    run_case client-rejects-ui ev-client forbidden ev-view-ui 1
}

main "$@"
