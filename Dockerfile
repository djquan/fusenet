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

# Debian ships the standalone 7zz binary without the non-free RAR codec. Copy the
# executable itself, never a shell wrapper. Keep the libraries beside the Debian
# licence files and source package versions for this particular image.
FROM rust:${RUST_VERSION}-bookworm AS archive-tools
RUN apt-get update \
 && apt-get install -y --no-install-recommends 7zip util-linux libsmartcols1 libstdc++6 \
 && install -D /usr/bin/7zz /out/usr/bin/7z \
 && install -D /usr/bin/prlimit /out/usr/bin/prlimit \
 && for lib in libsmartcols.so.1 libstdc++.so.6; do \
      install -D "$(ldconfig -p | awk -v lib="$lib" '$1 == lib {print $NF; exit}')" "/out/usr/lib/$lib" || exit 1; \
    done \
 && for pkg in 7zip util-linux libsmartcols1 libstdc++6; do \
      install -Dm644 "/usr/share/doc/$pkg/copyright" "/out/usr/share/doc/fusenet/archive/$pkg/copyright" || exit 1; \
    done \
 && cp -a /usr/share/common-licenses /out/usr/share/ \
 && dpkg-query -W -f='${source:Package} ${source:Version}\n' 7zip util-linux libsmartcols1 libstdc++6 \
      > /out/usr/share/doc/archive-sources

# The probe reads a pipe. No networking, playlists, file protocol or external codecs.
FROM rust:${RUST_VERSION}-bookworm AS media-probe
ARG CARGO_BUILD_JOBS=5
WORKDIR /source
RUN sed -i 's/^Types: deb$/Types: deb deb-src/' /etc/apt/sources.list.d/debian.sources \
 && apt-get update \
 && apt-get source ffmpeg \
 && cd ffmpeg-*/ \
 && ./configure --disable-everything --disable-autodetect --disable-network --disable-doc \
      --disable-x86asm --disable-ffmpeg --disable-ffplay --disable-avdevice --disable-avfilter \
      --disable-swresample --disable-swscale --enable-ffprobe --enable-protocol=pipe \
      --enable-demuxer=matroska,mov,avi,mpegts,mpegvideo,asf,mpegps \
      --enable-parser=h264,hevc,aac,ac3,dca,mpegvideo,mpegaudio,vp9,av1 \
      --enable-decoder=h264,hevc,vp9,mpeg2video,aac,ac3,dca \
 && make -j"${CARGO_BUILD_JOBS:-5}" ffprobe \
 && install -D ffprobe /out/usr/bin/ffprobe \
 && install -Dm644 COPYING.LGPLv2.1 /out/usr/share/doc/ffmpeg/COPYING.LGPLv2.1 \
 && install -Dm644 debian/copyright /out/usr/share/doc/ffmpeg/copyright \
 && dpkg-parsechangelog -S Version > /out/usr/share/doc/ffmpeg/source-version

FROM gcr.io/distroless/cc-debian12:nonroot AS runtime
COPY --from=archive-tools /out/ /
COPY --from=media-probe /out/ /

FROM rust:${RUST_VERSION}-bookworm AS build
ARG CARGO_BUILD_JOBS
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
ENV CARGO_PROFILE_RELEASE_STRIP=symbols
RUN cargo build --release --locked -p fusenet-cli
RUN install -D target/release/fusenet /out/usr/local/bin/fusenet \
 && install -d -m 0700 /out/config

FROM runtime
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
