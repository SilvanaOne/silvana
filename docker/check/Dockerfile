# The tools for the checks. The repo is mounted into it, so this image holds no code.
FROM rust:1.100.1-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f

RUN rustup component add clippy rustfmt && \
    rustup target add aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu

RUN apt-get update && \
    apt-get install -y --no-install-recommends \
    clang \
    cmake \
    g++-x86-64-linux-gnu \
    gcc-x86-64-linux-gnu \
    libprotobuf-dev \
    protobuf-compiler && \
    rm -rf /var/lib/apt/lists/*
