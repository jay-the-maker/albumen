# Albumen for Linux and NAS hosts, plus the stdio MCP server image.
#
# Default target: albumen browse on port 47820. The photo folder is /library
# and is meant to be mounted read-only. Albumen state lives in /data.
# MCP target: docker build --target mcp
# Receive target: docker build --target receive
#
# These images build on linux/amd64 and linux/arm64.

FROM rust:1-bookworm AS build

WORKDIR /src
RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake \
    && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY ingest ./ingest
COPY cli ./cli
COPY mcp ./mcp
COPY receive ./receive
COPY bench ./bench
COPY win ./win
RUN cargo build --release --locked -p albumen -p albumen-mcp -p albumen-receive

FROM debian:bookworm-slim AS runtime

# Search shells out to ExifTool, so the runtime image installs the same
# pinned Image-ExifTool 13.59 release as CI, not a distro package.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl perl \
    && rm -rf /var/lib/apt/lists/*
COPY scripts/install-exiftool.sh /tmp/install-exiftool.sh
RUN dir="$(bash /tmp/install-exiftool.sh)" \
    && rm -rf /opt/Image-ExifTool \
    && mv "$dir" /opt/Image-ExifTool \
    && ln -sf /opt/Image-ExifTool/exiftool /usr/local/bin/exiftool \
    && exiftool -ver \
    && rm -rf /tmp/install-exiftool.sh /root/.cache
COPY --from=build /src/target/release/albumen /usr/local/bin/albumen
COPY --from=build /src/target/release/albumen-mcp /usr/local/bin/albumen-mcp

FROM runtime AS mcp

LABEL io.modelcontextprotocol.server.name="io.github.jay-the-maker/albumen"
RUN mkdir -p /library
WORKDIR /library
ENTRYPOINT ["albumen-mcp","--library","/library"]

FROM runtime AS receive

# Headless camera receiver. /library is the append-only destination.
# Existing originals stay in place. Receipts, ledgers, and the generated
# camera password stay in /data.
COPY --from=build /src/target/release/albumen-receive /usr/local/bin/albumen-receive
COPY scripts/receive-entrypoint.sh /usr/local/bin/albumen-receive-entrypoint
RUN useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin albumen \
    && mkdir -p /library /data \
    && chown albumen:albumen /library /data \
    && chmod 755 /usr/local/bin/albumen-receive-entrypoint
ENV ALBUMEN_HOME=/data
ENV ALBUMEN_LIBRARY=/library
ENV ALBUMEN_RECEIVE_USER=camera
ENV ALBUMEN_RECEIVE_WEBDAV=0.0.0.0:8080
EXPOSE 8080
USER albumen
WORKDIR /data
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/health >/dev/null || exit 1
ENTRYPOINT ["albumen-receive-entrypoint"]

FROM runtime AS browse

RUN useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin albumen \
    && mkdir -p /library /data \
    && chown albumen:albumen /data
ENV ALBUMEN_HOME=/data
ENV ALBUMEN_LIBRARY=/library
ENV ALBUMEN_BIND=0.0.0.0
ENV ALBUMEN_PORT=47820
EXPOSE 47820
USER albumen
WORKDIR /data
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD curl -fsS http://127.0.0.1:47820/ >/dev/null || exit 1
ENTRYPOINT ["albumen"]
CMD ["browse", "--no-open"]
