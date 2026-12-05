FROM rust:1.90-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY genesis.json ./genesis.json
COPY networks ./networks
RUN cargo build --release --locked

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends nginx && rm -rf /var/lib/apt/lists/*
RUN useradd --system --uid 10001 --create-home node \
    && mkdir -p /data /run/nginx /var/lib/nginx /var/log/nginx \
    && chown -R node:node /data /run/nginx /var/lib/nginx /var/log/nginx
COPY --from=builder /app/target/release/blockchain-node /usr/local/bin/blockchain-node
COPY --from=builder /app/genesis.json /app/genesis.json
COPY web /usr/share/nginx/html
RUN chown -R node:node /usr/share/nginx/html
COPY nginx.conf /etc/nginx/nginx.conf
ENV CHAIN_DATA=/data/chain.json
ENV GENESIS_CONFIG=/app/genesis.json
# RPC stays on loopback unless RPC_BIND says otherwise (nginx in this image proxies to it).
ENV RPC_BIND=127.0.0.1:8081
VOLUME ["/data"]
USER node
EXPOSE 80 8080
CMD ["/bin/sh", "-c", "nginx -g 'daemon off;' & exec /usr/local/bin/blockchain-node node"]
