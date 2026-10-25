#!/bin/sh
# clients, portable contracts, and reusable viewer crates have one-way dependencies.
set -eu
# capture first so Cargo failures cannot be hidden by the awk pipeline.
tree=$(cargo tree -p ev-protocol --edges normal,build,dev --prefix none --all-features)
printf '%s\n' "$tree" |
    awk '$1 ~ /^ev-/ && $1 != "ev-protocol" { print "protocol depends on " $1 > "/dev/stderr"; bad=1 } END { exit bad }'
tree=$(cargo tree -p ev-client --edges normal,build,dev --prefix none --all-features)
printf '%s\n' "$tree" |
    awk '$1 ~ /^ev-/ && $1 != "ev-client" && $1 != "ev-protocol" { print "client depends on " $1 > "/dev/stderr"; bad=1 } END { exit bad }'
tree=$(cargo tree -p ev-view-ui --edges normal,build,dev --prefix none --all-features)
printf '%s\n' "$tree" |
    awk '$1 ~ /^ev-/ && $1 != "ev-view-ui" && $1 != "ev-protocol" && $1 != "ev-mermaid" && $1 !~ /^ev-gui/ { print "view-ui depends on " $1 > "/dev/stderr"; bad=1 } END { exit bad }'
tree=$(cargo tree -p ev-view-editor --edges normal,build,dev --prefix none --all-features)
printf '%s\n' "$tree" |
    awk '$1 ~ /^ev-/ && $1 != "ev-view-editor" && $1 != "ev-view-ui" && $1 != "ev-protocol" && $1 != "ev-mermaid" && $1 !~ /^ev-gui/ { print "view-editor depends on " $1 > "/dev/stderr"; bad=1 } END { exit bad }'
tree=$(cargo tree -p ev-view-document --edges normal,build,dev --prefix none --all-features)
printf '%s\n' "$tree" |
    awk '$1 ~ /^ev-/ && $1 != "ev-view-document" && $1 != "ev-view-editor" && $1 != "ev-view-ui" && $1 != "ev-client" && $1 != "ev-protocol" && $1 != "ev-mermaid" && $1 != "ev-visuals" && $1 != "ev-validate" && $1 !~ /^ev-gui/ { print "view-document depends on " $1 > "/dev/stderr"; bad=1 } END { exit bad }'
# the UI framework is a foundation: it depends on no other ev crate.
tree=$(cargo tree -p ev-gui --edges normal,build,dev --prefix none --all-features)
printf '%s\n' "$tree" |
    awk '$1 ~ /^ev-/ && $1 !~ /^ev-gui/ { print "gui depends on " $1 > "/dev/stderr"; bad=1 } END { exit bad }'
