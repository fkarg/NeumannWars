FROM rust:1.100.1-slim-trixie AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
COPY web/ web/
RUN cargo build --release --locked

FROM debian:trixie-slim
COPY --from=build /build/target/release/neumannwars /usr/local/bin/neumannwars
RUN mkdir /data && chown 65532:65532 /data
WORKDIR /data
VOLUME ["/data"]
USER 65532:65532
EXPOSE 3490/tcp 8080/tcp
ENTRYPOINT ["/usr/local/bin/neumannwars", "--bots", "[::]:3490", "--web", "0.0.0.0:8080"]
