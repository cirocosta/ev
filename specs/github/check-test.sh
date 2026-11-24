#!/bin/sh
# Checks check.sh itself, on a scratch copy of the models: a broken
# configuration that fails for another reason than its named violation
# (a typo in the invariant, a missing module, a wrong expect line) must
# fail the check, and the untouched configuration must pass it.
# Needs what check.sh needs.
set -eu
: "${TLA2TOOLS:?set TLA2TOOLS to the path of tla2tools.jar}"
here=$(cd "$(dirname "$0")" && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
status=0

# runs check.sh on one configuration of a fresh copy after `change`.
try() {
	want=$1 label=$2 config=$3 change=$4
	copy="$scratch/$label"
	mkdir "$copy"
	cp "$here"/*.tla "$here"/*.cfg "$here/check.sh" "$copy/"
	(cd "$copy" && sh -c "$change")
	if sh "$copy/check.sh" "$copy/$config" >"$copy/out" 2>&1; then
		got=pass
	else
		got=fail
	fi
	if [ "$got" = "$want" ]; then
		printf '%-36s ok   (check.sh %s)\n' "$label" "$got"
	else
		status=1
		printf '%-36s FAIL check.sh %s, expected %s\n' "$label" "$got" "$want"
		cat "$copy/out"
	fi
}

try pass control GitHubWrite.abort.cfg true
try fail invariant-typo GitHubWrite.abort.cfg \
	"sed 's/^INVARIANT Safe\$/INVARIANT MissingInvariant/' GitHubWrite.abort.cfg >x && mv x GitHubWrite.abort.cfg"
try fail missing-module Missing.abort.cfg "cp GitHubWrite.abort.cfg Missing.abort.cfg"
try fail wrong-expectation GitHubWrite.abort.cfg \
	"sed 's/^\\\\\\* expect: .*/\\\\* expect: Invariant TypeOK is violated/' GitHubWrite.abort.cfg >x && mv x GitHubWrite.abort.cfg"
exit $status
