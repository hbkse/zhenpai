# zhenpai: Rust Discord bot. Built by Railway from the repo root.
# Railway runs `zhenpai migrate` as the pre-deploy command, then `zhenpai`.

FROM rust:1.100-bookworm AS build
WORKDIR /app

# Build dependencies first so they are cached between source-only changes.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src

COPY src src
COPY migrations migrations
COPY .sqlx .sqlx
# Queries are checked against the committed .sqlx data; no database at build time.
ENV SQLX_OFFLINE=true
RUN touch src/main.rs && cargo build --release --locked

# Claude Code, which /claude runs. This is the binary from Anthropic's npm package. To update it,
# change the version and the checksum (sha256sum of the .tgz).
FROM rust:1.100-bookworm AS claude
ARG CLAUDE_VERSION=2.1.358
ARG CLAUDE_SHA256=2da49c7c61ec87f27789f9f2e0cbd40b39a1dffa156f10df74c3e674cd83368a
RUN curl -fsSL -o /tmp/claude.tgz \
        "https://registry.npmjs.org/@anthropic-ai/claude-code-linux-x64/-/claude-code-linux-x64-$CLAUDE_VERSION.tgz" \
    && echo "$CLAUDE_SHA256  /tmp/claude.tgz" | sha256sum -c - \
    && tar -xzf /tmp/claude.tgz -C /usr/local/bin --strip-components=1 package/claude \
    && claude --version

FROM debian:bookworm-slim
# Inter is the font of the /stats pictures. The Noto fonts cover names it has no letters for.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
        fonts-inter fonts-noto-core fonts-noto-cjk fonts-noto-color-emoji \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 zhenpai
COPY --from=claude /usr/local/bin/claude /usr/local/bin/claude
COPY --from=build /app/target/release/zhenpai /usr/local/bin/zhenpai
USER zhenpai
EXPOSE 5757
CMD ["zhenpai"]
