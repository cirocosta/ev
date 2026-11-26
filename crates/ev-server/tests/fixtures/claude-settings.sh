#!/bin/sh
set -eu
model=
effort=
while [ "$#" -gt 0 ]; do
    case "$1" in
    --model)
        model="$2"
        shift
        ;;
    --effort)
        effort="$2"
        shift
        ;;
    esac
    shift
done
IFS= read -r initialize
printf '%s\n' '{"type":"control_response","response":{"request_id":"ev-initialize","subtype":"success"}}'
IFS= read -r request
printf '%s %s\n' "$model" "$effort" >>launches
if [ ! -f started ]; then
    : >started
    # the started marker disappears if the test drops its temporary directory.
    while [ ! -f release ] && [ -f started ]; do /bin/sleep 0.01; done
    test -f release
fi
printf '%s\n' '{"type":"result","subtype":"success"}'
