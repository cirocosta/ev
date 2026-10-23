FROM ubuntu:24.04

RUN apt-get update && apt-get install -y --no-install-recommends \
        bash ca-certificates curl git ripgrep \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 1500 ev \
    && useradd --uid 1500 --gid ev --home-dir /sandbox/home ev \
    && install -d -o ev -g ev /sandbox

COPY --chmod=0755 ev /usr/local/bin/ev
COPY --chmod=0755 ev-openshell-check /usr/local/bin/ev-openshell-check
COPY --chmod=0755 start.sh /usr/local/bin/ev-openshell-start
ENV HOME=/sandbox/home \
    EV_HOME=/sandbox/config \
    EV_STATE=/sandbox/state \
    EV_PROVIDER=openrouter \
    EV_ROUTINES=off \
    EV_MEMORY=off
WORKDIR /sandbox
USER ev

# OpenShell takes an explicit command; CMD also supports image inspection.
CMD ["/usr/local/bin/ev-openshell-start"]
