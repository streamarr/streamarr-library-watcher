FROM rust:1.100.1-trixie@sha256:197e079cca950a0a98a9f397bc58ba4a2f5880904437a92cd43c02bf42245401 AS build
WORKDIR /src
COPY rust-toolchain.toml Cargo.toml Cargo.lock ./
COPY .cargo .cargo
COPY src src
RUN cargo build --release --locked

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
ARG REVISION=unknown
LABEL org.opencontainers.image.source="https://github.com/streamarr/streamarr-library-watcher" \
      org.opencontainers.image.revision="${REVISION}"
COPY --from=build /src/target/release/streamarr-library-watcher /usr/local/bin/streamarr-library-watcher
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/streamarr-library-watcher"]
