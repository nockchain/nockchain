#!/bin/bash
source .env
export RUST_LOG
export MINIMAL_LOG_FORMAT
nockchain --fakenet \
    --bind-public-grpc-addr 127.0.0.1:5555 \
    --bind-private-grpc-port 5556 \
    --bind /ip4/127.0.0.1/udp/3006/quic-v1
