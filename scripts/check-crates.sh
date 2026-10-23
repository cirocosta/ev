#!/bin/sh
# clients and portable contracts must not acquire server or GUI dependencies.
set -eu
cargo tree -p ev-protocol --edges normal,build,dev --prefix none |
    awk '$1 ~ /^ev-/ && $1 != "ev-protocol" { print "protocol depends on " $1 > "/dev/stderr"; bad=1 } END { exit bad }'
cargo tree -p ev-client --edges normal,build,dev --prefix none |
    awk '$1 ~ /^ev-/ && $1 != "ev-client" && $1 != "ev-protocol" { print "client depends on " $1 > "/dev/stderr"; bad=1 } END { exit bad }'
