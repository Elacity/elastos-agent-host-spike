FROM --platform=linux/amd64 rust:1.95.0-bookworm@sha256:4c2fd73ef19c5ef9d54bee03b06b2839a392604fbfcd578ed948b71b37c1d7fb

RUN rustup target add wasm32-unknown-unknown
ENV SOURCE_DATE_EPOCH=0 CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true TZ=UTC LC_ALL=C LANG=C

RUN useradd --create-home --user-group --uid 10001 builder \
    && install -d -o builder -g builder /workspace /vendor /target
USER builder
WORKDIR /workspace
