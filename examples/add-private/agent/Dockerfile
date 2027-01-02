# Built from the root of the repository, because the agent is a part of its workspace: see `make build`
FROM rust:1.100.1-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f AS builder

RUN apt-get update && \
    apt-get install -y --no-install-recommends \
    libprotobuf-dev \
    protobuf-compiler && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /build

# All members of the workspace, because Cargo.lock covers all of them
COPY Cargo.toml Cargo.lock ./
COPY proto/ ./proto/
COPY crates/ ./crates/
COPY xtask/ ./xtask/
COPY infra/tidb/ ./infra/tidb/
COPY examples/ ./examples/

RUN cargo build --release --locked -p add-private-agent

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=builder /build/target/release/add-private-agent /usr/local/bin/agent
COPY examples/add-private/agent/config.toml ./

ENV RUST_LOG=info
ENTRYPOINT ["agent"]
# The command `agent`: work on the jobs of the coordinator.
CMD ["agent"]
