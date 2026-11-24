#!/bin/sh
# Run TLC on every model here, or on the configurations named: each guarded
# configuration must finish with no error, and each broken one
# (MODULE.BUG.cfg, except the liveness check) must fail with the violation
# its "\* expect: ..." line names, such as "Invariant Safe is violated". Any
# other failure (an invalid configuration, a missing module, a checker
# crash) is a failure of the check, not the expected one.
# Needs java and TLA2TOOLS, the path of tla2tools.jar (v1.7.4 was used).
set -eu
: "${TLA2TOOLS:?set TLA2TOOLS to the path of tla2tools.jar}"
here=$(cd "$(dirname "$0")" && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
if [ $# -eq 0 ]; then
	set -- "$here"/*.cfg
fi
status=0
for config in "$@"; do
	dir=$(cd "$(dirname "$config")" && pwd)
	name=$(basename "$config" .cfg)
	module=${name%%.*}
	variant=${name#"$module"}
	log="$scratch/$name.log"
	java -XX:+UseParallelGC -cp "$TLA2TOOLS" tlc2.TLC -workers 1 \
		-metadir "$scratch/$name" -config "$config" "$dir/$module.tla" >"$log" 2>&1 || true
	expect=$(sed -n 's/^\\\* expect: //p' "$config")
	case $variant in
	"" | .live)
		expected="no error"
		if [ -n "$expect" ]; then
			expected="no expect line in a guarded configuration"
			found=""
		else
			found=$(grep -o 'Model checking completed. No error has been found' "$log" | head -n 1 || true)
			[ -n "$found" ] && found="no error"
		fi
		;;
	*)
		expected=${expect:-"an expect line naming the violation"}
		found=""
		if [ -n "$expect" ] && grep -q "^Error: $expect\.\$" "$log"; then
			found=$expect
		fi
		;;
	esac
	states=$(grep -o '[0-9,]* distinct states found' "$log" | tail -n 1 || true)
	if [ "$found" = "$expected" ]; then
		printf '%-28s ok   %s; %s\n' "$name" "$expected" "$states"
	else
		status=1
		printf '%-28s FAIL expected %s\n' "$name" "$expected"
		cat "$log"
	fi
done
exit $status
