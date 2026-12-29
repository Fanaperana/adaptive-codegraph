# adaptive-codegraph without a local install:
#   docker run --rm -v "$PWD:/work" ghcr.io/fanaperana/adaptive-codegraph callers my_function
# See the "Docker" section of README.md.

FROM rust:1-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p adaptive-codegraph-cli -p adaptive-codegraph-mcp -p adaptive-codegraph-daemon
# One small index downloads the embedding model, so that the image works
# offline and `docker run --rm` does not download it again each time.
RUN mkdir -p /probe /model \
 && echo 'pub fn probe() {}' > /probe/lib.rs \
 && ACG_MODEL_DIR=/model target/release/adaptive-codegraph-cli --base /probe index \
 && test -n "$(find /model -name '*.onnx')" \
 && chmod -R a+rX /model

FROM debian:trixie-slim
LABEL org.opencontainers.image.source="https://github.com/Fanaperana/adaptive-codegraph" \
      org.opencontainers.image.description="Code graph for AI agents: callers, impact, context and search over your repository" \
      org.opencontainers.image.licenses="MIT"
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libstdc++6 && rm -rf /var/lib/apt/lists/*
COPY --from=build /model /model
COPY --from=build /src/target/release/adaptive-codegraph-cli /usr/local/bin/adaptive-codegraph
COPY --from=build /src/target/release/adaptive-codegraph-mcp /src/target/release/adaptive-codegraph-daemon /usr/local/bin/
COPY docker-entrypoint.sh /usr/local/bin/
ENV ACG_MODEL_DIR=/model
WORKDIR /work
ENTRYPOINT ["sh", "/usr/local/bin/docker-entrypoint.sh"]
CMD ["--help"]
