# The onramp, built from source. From the repository root:
#
#   docker build -t onramp .
#
# The toolchain tag matches rust-toolchain.toml. The image keeps nothing on
# disk and declares no volume: the onramp holds hand-offs in memory only.
FROM rust:1.99.1-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked --bin onramp \
 && cp target/release/onramp /usr/local/bin/onramp

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --gid 1000 onramp \
 && useradd --uid 1000 --gid onramp --no-create-home onramp
COPY --from=build /usr/local/bin/onramp /usr/local/bin/onramp
USER onramp
# Inside a container the onramp listens on every interface; publish the port
# to localhost only, behind a TLS reverse proxy.
ENV ONRAMP_BIND=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/onramp"]
