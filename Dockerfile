# The server and its tools, a static program on Alpine.
#   docker build -t mindoodb-rs-server .
ARG RUST_VERSION=1.97.1
# Debian, although the program is for Alpine: the compiler takes much longer with musl's allocator.
FROM rust:${RUST_VERSION}-slim AS build
RUN apt-get update && apt-get install -y --no-install-recommends musl-tools make && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY . .
# The toolchain of the image, whatever rust-toolchain.toml says.
RUN rm -f rust-toolchain.toml && T=$(uname -m)-unknown-linux-musl && rustup target add "$T" \
  && cargo build --release --locked --target "$T" -p mdb-server -p mdb \
  && mkdir /out && cp "target/$T/release/mdb-server" "target/$T/release/mdb" /out/

FROM alpine:3.23
# install.sh update removes images of earlier versions by this label.
LABEL org.opencontainers.image.title=mindoodb-rs-server
RUN addgroup -S app && adduser -S app -G app
COPY --from=build /out/ /usr/local/bin/
USER app
EXPOSE 1661
VOLUME /data
ENTRYPOINT ["mdb-server", "/data", "1661", "0.0.0.0"]
