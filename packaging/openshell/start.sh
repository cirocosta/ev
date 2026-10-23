#!/bin/sh
# refuse incompatible runtimes before creating state or accepting clients.
set -eu
/usr/local/bin/ev-openshell-check
mkdir -p /sandbox/home /sandbox/config /sandbox/repo
exec /usr/local/bin/ev serve --tailscale=false --listen 127.0.0.1:7448
