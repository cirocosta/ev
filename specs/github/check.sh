#!/bin/sh
# Run TLC on every model here: each guarded configuration must pass, and
# each broken one (MODULE.BUG.cfg, except the liveness check) must fail.
# Needs java and TLA2TOOLS, the path of tla2tools.jar (v1.7.4 was used).
set -eu
: "${TLA2TOOLS:?set TLA2TOOLS to the path of tla2tools.jar}"
here=$(cd "$(dirname "$0")" && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
status=0
for config in "$here"/*.cfg; do
	name=$(basename "$config" .cfg)
	module=${name%%.*}
	variant=${name#"$module"}
	log="$scratch/$name.log"
	if java -XX:+UseParallelGC -cp "$TLA2TOOLS" tlc2.TLC -workers 1 \
		-metadir "$scratch/$name" -config "$config" "$here/$module.tla" >"$log" 2>&1; then
		result=pass
	else
		result=fail
	fi
	expected=pass
	case $variant in "" | .live) ;; *) expected=fail ;; esac
	states=$(grep -o '[0-9,]* distinct states found' "$log" | tail -n 1 || true)
	violated=$(grep -o 'Invariant [A-Za-z]* is violated\|Temporal properties were violated' "$log" | head -n 1 || true)
	printf '%-28s %-4s (expected %s) %s %s\n' "$name" "$result" "$expected" "$states" "$violated"
	if [ "$result" != "$expected" ]; then
		status=1
		tail -n 40 "$log"
	fi
done
exit $status
