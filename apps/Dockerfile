# One image per app: docker build -f apps/Dockerfile --target explorer|wallet|miner|nodes .
# Each holds only its own files and the shared modules it uses, and its own security policy.
FROM nginxinc/nginx-unprivileged:1.28-alpine AS base
COPY apps/nginx.conf.template /etc/nginx/templates/default.conf.template
COPY apps/shared/base.css apps/shared/icon.svg apps/shared/copy.svg apps/shared/dom.js apps/shared/shell.js apps/shared/api.js apps/shared/json.js apps/shared/format.js /usr/share/nginx/html/shared/
COPY apps/shared/fonts /usr/share/nginx/html/shared/fonts
# API_URL is what browsers use, with the version: https://api.example/v1/
# The other addresses are links between the apps; an app without one is not linked.
ENV API_URL="" EXPLORER_URL="" WALLET_URL="" MINER_URL="" NODES_URL="" \
    APP_SCRIPTS="'self'" APP_WORKERS="'none'" APP_POLICY="" APP_MISSING="=404"
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=5s CMD ["wget", "-q", "-O", "/dev/null", "http://127.0.0.1:8080/config.json"]

FROM base AS explorer
# Its pages have addresses such as /block/12, which all lead to the same file.
ENV APP_MISSING="/index.html" APP_POLICY="require-trusted-types-for 'script';"
COPY apps/shared/tx-codec.js apps/shared/confirmations.js /usr/share/nginx/html/shared/
COPY apps/explorer /usr/share/nginx/html

FROM base AS wallet
ENV APP_SCRIPTS="'self' 'wasm-unsafe-eval'" APP_POLICY="require-trusted-types-for 'script';"
COPY apps/shared/tx-codec.js apps/shared/state-proof.js apps/shared/confirmations.js /usr/share/nginx/html/shared/
COPY apps/wallet /usr/share/nginx/html

FROM base AS miner
ENV APP_SCRIPTS="'self' 'wasm-unsafe-eval'" APP_WORKERS="'self'"
COPY apps/shared/tx-codec.js apps/shared/globe.js apps/shared/globe-math.js apps/shared/land.js /usr/share/nginx/html/shared/
COPY apps/miner /usr/share/nginx/html

FROM base AS nodes
ENV APP_POLICY="require-trusted-types-for 'script';"
COPY apps/shared/globe.js apps/shared/globe-math.js apps/shared/land.js /usr/share/nginx/html/shared/
COPY apps/nodes /usr/share/nginx/html
