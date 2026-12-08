FROM rust:1.100.0-bookworm@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94 AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY src/ src/
RUN cargo build --locked --release

FROM scratch AS linux-binary
COPY --from=build /build/target/release/smokey /smokey

FROM mcr.microsoft.com/azurelinux/distroless/base:3.0@sha256:84b96d08965f8a5ecd638076e9dc2e3e11ba306b980a6ab8882dd8110b08170a
COPY --from=linux-binary /smokey /smokey
COPY LICENSE-MIT LICENSE-APACHE /licenses/
USER 65532:65532
ENTRYPOINT ["/smokey"]
CMD ["--help"]
