FROM rust:1.100.1-slim-trixie AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
COPY web/ web/
RUN cargo build --release --locked

FROM debian:trixie-slim
COPY --from=build /build/target/release/neumannwars /usr/local/bin/neumannwars
USER 65532:65532
EXPOSE 3490/tcp 8080/tcp
ENTRYPOINT ["/usr/local/bin/neumannwars", "--bots", "0.0.0.0:3490", "--web", "0.0.0.0:8080"]
