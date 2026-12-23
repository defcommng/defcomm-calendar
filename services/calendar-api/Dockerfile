FROM rust:1.100-bookworm AS builder
WORKDIR /workspace
ENV CARGO_TARGET_DIR=/workspace/target
COPY services/calendar-api/Cargo.toml services/calendar-api/Cargo.toml
COPY services/calendar-api/Cargo.lock services/calendar-api/Cargo.lock
COPY services/calendar-api/src services/calendar-api/src
COPY packages/database/migrations packages/database/migrations
WORKDIR /workspace/services/calendar-api
RUN cargo build --locked --release

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home calendar
COPY --from=builder /workspace/target/release/calendar-api /usr/local/bin/calendar-api
USER calendar
ENV API_HOST=0.0.0.0
ENV API_PORT=4100
EXPOSE 4100
ENTRYPOINT ["/usr/local/bin/calendar-api"]
