# fusenet serve as a container image: `docker build -t fusenet .`
#
#   build   the pinned toolchain compiles a release binary against Debian 12's glibc
#   run     distroless cc (glibc, libgcc, CA certificates), as the user `nonroot` (65532)
#
# The compiler is the `channel` of rust-toolchain.toml; packaging/test-image.sh fails when the two
# differ. `docker build --build-arg CARGO_BUILD_JOBS=4 .` limits the compile. Nothing here needs
# BuildKit.
#
#   docker run -d --name fusenet --restart on-failure --stop-timeout 30 \
#     -p 7272:7272 --ulimit nofile=65536:65536 \
#     -v fusenet-config:/config -v /srv/downloads:/downloads ghcr.io/djquan/fusenet
#
# The first run makes /config/config.toml and prints a setup token: `docker logs fusenet`.

ARG RUST_VERSION=1.100.1

FROM rust:${RUST_VERSION}-bookworm AS build
ARG CARGO_BUILD_JOBS
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
ENV CARGO_PROFILE_RELEASE_STRIP=symbols
RUN cargo build --release --locked -p fusenet-cli
RUN install -D target/release/fusenet /out/usr/local/bin/fusenet \
 && install -d -m 0700 /out/config

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /out/usr/local/bin/fusenet /usr/local/bin/fusenet
COPY LICENSE THIRD-PARTY-NOTICES /usr/share/doc/fusenet/
COPY --from=build --chown=65532:65532 /out/config /config
ENV FUSENET_CONFIG=/config/config.toml
# glibc's malloc, as packaging/README.md ("Memory") says and the systemd unit sets too.
ENV MALLOC_ARENA_MAX=1
ENV MALLOC_TRIM_THRESHOLD_=131072
USER 65532:65532
VOLUME /config
EXPOSE 7272
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
  CMD ["/usr/local/bin/fusenet", "health"]
ENTRYPOINT ["/usr/local/bin/fusenet"]
CMD ["serve"]
