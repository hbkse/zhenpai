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

FROM debian:bookworm-slim
# Inter is the font of the /stats pictures. The Noto fonts cover names it has no letters for.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
        fonts-inter fonts-noto-core fonts-noto-cjk fonts-noto-color-emoji \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 zhenpai
COPY --from=build /app/target/release/zhenpai /usr/local/bin/zhenpai
USER zhenpai
EXPOSE 5757
CMD ["zhenpai"]
