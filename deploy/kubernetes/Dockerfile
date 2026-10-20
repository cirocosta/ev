FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends bash git ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 1000 ev \
    && useradd --uid 1000 --gid 1000 --create-home --shell /bin/bash ev

COPY --chmod=0755 bin/ev-linux /usr/local/bin/ev

USER 1000:1000
WORKDIR /home/ev
CMD ["ev", "pod-worker", "--help"]
