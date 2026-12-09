FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e

RUN apt-get update \
    && apt-get install --yes --no-install-recommends openssh-client netcat-openbsd \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 1000 tunnel \
    && useradd --uid 1000 --gid 1000 --create-home tunnel

COPY --chmod=0755 tunnel.sh /usr/local/bin/tunnel.sh

USER tunnel
ENTRYPOINT ["/usr/local/bin/tunnel.sh"]
