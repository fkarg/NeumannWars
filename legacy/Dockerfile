FROM rust:1.100.1-slim-trixie AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
COPY web/ web/
RUN cargo build --release --locked

COPY legacy/ legacy/
COPY scripts/build_newtonwars_core.sh scripts/
COPY --from=newtonwars LICENSE *.c *.h /newtonwars/
RUN scripts/build_newtonwars_core.sh /newtonwars target/newtonwars-core

FROM debian:trixie-slim
COPY --from=build /build/target/release/neumannwars /usr/local/bin/neumannwars
USER 65532:65532
EXPOSE 3490/tcp 8080/tcp
COPY --from=build /build/target/newtonwars-core /usr/local/bin/newtonwars-core
COPY --from=build /newtonwars/LICENSE /usr/share/doc/newtonwars/LICENSE
ENTRYPOINT ["/usr/local/bin/neumannwars", "--newtonwars-core", "/usr/local/bin/newtonwars-core", "--bots", "[::]:3490", "--web", "0.0.0.0:8080"]
