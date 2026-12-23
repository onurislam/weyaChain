# Builds the WebAssembly modules of the apps. Everything that could change a byte is fixed:
# compiler version, platform, paths and dependencies. Run it through scripts/build-wasm.sh.
FROM --platform=linux/amd64 rust:1.90.0-bookworm AS build
RUN rustup target add wasm32-unknown-unknown
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo rustc --lib --crate-type cdylib --target wasm32-unknown-unknown --locked --profile wasm --features wallet-module \
    && cargo rustc --lib --crate-type cdylib --target wasm32-unknown-unknown --locked --profile wasm-search --features search-module

FROM scratch
COPY --from=build /app/target/wasm32-unknown-unknown/wasm/weyachain.wasm /wallet/weya-core.wasm
COPY --from=build /app/target/wasm32-unknown-unknown/wasm-search/weyachain.wasm /miner/weya-search.wasm
