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
check_crate ev-view-ui view-ui 'ev-view-ui|ev-mermaid|ev-gui.*'
check_crate ev-view-editor view-editor 'ev-view-editor|ev-view-ui|ev-mermaid|ev-gui.*'
check_crate ev-view-document view-document 'ev-view-document|ev-view-editor|ev-view-ui|ev-client|ev-protocol|ev-mermaid|ev-visuals|ev-validate|ev-gui.*'
check_crate ev-view-terminal view-terminal 'ev-view-terminal|ev-view-ui|ev-mermaid|ev-gui.*'
check_crate ev-dictation dictation 'ev-dictation|ev-voice|ev-provider|ev-protocol'
# the UI framework is a foundation: it depends on no other ev crate.
check_crate ev-gui gui 'ev-gui.*'
# ev-desk: the data plane never draws; drawing and the host do not know each other.
check_crate ev-gauge gauge 'ev-gauge'
# ev-fonts is the bundled typefaces as bytes: no dependencies at all.
check_crate ev-fonts fonts 'ev-fonts'
# ev-raster holds the image codecs, resvg and the diagram rasterizer, apart
# from ev-draw, which draws only pixels it is given; ev-draw reaches it only
# through dev-dependencies (its tests and the decode perf case); the
# font registration tests load the bundled faces from ev-fonts.
check_crate ev-raster raster 'ev-raster|ev-mermaid|ev-visuals'
check_crate ev-draw draw 'ev-draw|ev-gauge|ev-raster|ev-fonts|ev-mermaid|ev-visuals'
check_crate ev-host host 'ev-host|ev-gauge'
# ev-ui reaches ev-raster (and what it needs) only for its images demo.
check_crate ev-ui ui 'ev-ui|ev-draw|ev-host|ev-gauge|ev-raster|ev-mermaid|ev-visuals'
check_crate ev-live live 'ev-live|ev-client|ev-protocol|ev-gauge'
# ev-desk rasterizes its toolbar icons (SVG) through ev-raster.
check_crate ev-desk desk 'ev-desk|ev-ui|ev-draw|ev-host|ev-live|ev-gauge|ev-client|ev-protocol|ev-raster|ev-fonts|ev-mermaid|ev-visuals'
# ev-edit: the buffer, highlighting, and the editor and preview widgets, built on the toolkit.
check_crate ev-edit edit 'ev-edit|ev-ui|ev-draw|ev-host|ev-gauge'
