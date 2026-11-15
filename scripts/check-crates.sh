#!/bin/sh
# clients, portable contracts, and reusable viewer crates have one-way dependencies.
set -eu

# check_crate CRATE LABEL ALLOWED: ALLOWED is a regex of the ev crates CRATE may reach.
check_crate() {
    # capture first so Cargo failures cannot be hidden by the awk pipeline.
    local tree
    tree=$(cargo tree -p "$1" --edges normal,build,dev --prefix none --all-features)
    printf '%s\n' "$tree" | awk -v label="$2" -v allowed="^($3)\$" '
        $1 ~ /^ev-/ && $1 !~ allowed { print label " depends on " $1 > "/dev/stderr"; bad = 1 }
        END { exit bad }'
}

check_crate ev-protocol protocol 'ev-protocol'
check_crate ev-client client 'ev-client|ev-protocol'
check_crate ev-dictation dictation 'ev-dictation|ev-voice|ev-provider|ev-protocol'
# the data plane never draws; drawing and the host do not know each other.
check_crate ev-gauge gauge 'ev-gauge'
# ev-fonts is the bundled typefaces as bytes: no dependencies at all.
check_crate ev-fonts fonts 'ev-fonts'
# ev-raster holds the image codecs, resvg and the diagram rasterizer, apart
# from ev-draw, which draws only pixels it is given. The check counts normal,
# build and dev edges alike, so it allows ev-draw to reach ev-raster and
# ev-fonts (today only its tests and the decode perf case do) but cannot tell
# a dev edge from a normal one.
check_crate ev-raster raster 'ev-raster|ev-mermaid|ev-visuals'
check_crate ev-draw draw 'ev-draw|ev-gauge|ev-raster|ev-fonts|ev-mermaid|ev-visuals'
check_crate ev-host host 'ev-host|ev-gauge'
# ev-canvas draws SVG trees on the GPU and owns neither windows nor text; its
# tests and perf cases draw ev-raster's diagrams to compare with resvg.
check_crate ev-canvas canvas 'ev-canvas|ev-gauge|ev-raster|ev-mermaid|ev-visuals'
# ev-ui reaches ev-raster (and what it needs) only for its images demo.
check_crate ev-ui ui 'ev-ui|ev-draw|ev-host|ev-gauge|ev-raster|ev-mermaid|ev-visuals'
check_crate ev-live live 'ev-live|ev-client|ev-protocol|ev-gauge'
# ev-desk is the application: it may depend on any crate (its tests start the
# real ev-server), so it has no rule.
# ev-edit: the buffer, highlighting, and the editor and preview widgets, built on the toolkit.
check_crate ev-edit edit 'ev-edit|ev-ui|ev-draw|ev-host|ev-gauge'
