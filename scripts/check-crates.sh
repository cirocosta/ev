#!/bin/sh
# clients, portable contracts, and reusable viewer crates have one-way dependencies.
set -eu

# check_crate CRATE LABEL ALLOWED: ALLOWED is a regex of the ev crates CRATE may reach.
check_crate() (
    # capture first so Cargo failures cannot be hidden by the awk pipeline.
    tree=$(cargo tree --locked -p "$1" --edges normal,build,dev --prefix none --all-features)
    printf '%s\n' "$tree" | awk -v label="$2" -v allowed="^($3)\$" '
        $1 ~ /^ev-/ && $1 !~ allowed { print label " depends on " $1; bad = 1 }
        END { exit bad }' >&2
)

check_crate ev-protocol protocol 'ev-protocol'
check_crate ev-client client 'ev-client|ev-protocol'
check_crate ev-dictation dictation 'ev-dictation|ev-voice|ev-provider|ev-protocol'
# the data plane never draws. codecs and SVG preparation share the fonts.
check_crate ev-visuals visuals 'ev-visuals|ev-fonts'
check_crate ev-raster raster 'ev-raster|ev-mermaid|ev-visuals|ev-fonts'
check_crate ev-live live 'ev-live|ev-client|ev-protocol|ev-gauge'
# ev-desk is the application: it may depend on any crate (its tests start the
# real ev-server), so it has no rule.
# ev-edit: the buffer, highlighting, and the editor and preview widgets, built on the toolkit.
check_crate ev-edit edit 'ev-edit|ev-ui|ev-draw|ev-host|ev-gauge|ev-fonts'
# the language never reaches ev: its hosts depend on it, not the reverse.
check_crate ev-lisp lisp 'ev-lisp'
