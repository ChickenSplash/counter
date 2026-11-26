# syntax=docker/dockerfile:1

FROM rust:1-alpine AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
# Cache mounts keep downloaded crates and compiled dependencies between builds.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/counter /counter
RUN mkdir /data

FROM scratch
WORKDIR /app
COPY --from=build /counter /app/counter
COPY public /app/public
COPY --from=build --chown=1000:1000 /data /data
USER 1000:1000
ENV PORT=3000 DATA_DIR=/data PUBLIC_DIR=/app/public
EXPOSE 3000
ENTRYPOINT ["/app/counter"]
