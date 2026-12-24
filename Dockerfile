# The node, the gateway and the standalone miner. The web apps have their own images: apps/Dockerfile.
FROM rust:1.90-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY genesis.json ./genesis.json
COPY networks ./networks
RUN cargo build --release --locked

FROM debian:bookworm-slim
LABEL org.opencontainers.image.source=https://github.com/onurislam/weyaChain \
      org.opencontainers.image.description="A WeyaChain node. Without any setting it joins the testnet." \
      org.opencontainers.image.licenses=AGPL-3.0-only
RUN useradd --system --uid 10001 --create-home node && mkdir -p /data && chown node:node /data
COPY --from=builder /app/target/release/weyachain-node /usr/local/bin/weyachain-node
COPY --from=builder /app/genesis.json /app/genesis.json
# Without any setting the node joins the testnet. The devnet finds its genesis in /app.
ENV CHAIN_DATA=/data/chain.json
# RPC stays on loopback unless RPC_BIND says otherwise.
ENV RPC_BIND=127.0.0.1:8081
VOLUME ["/data"]
USER node
EXPOSE 8081 9090 19090
ENTRYPOINT ["/usr/local/bin/weyachain-node"]
CMD ["node"]
