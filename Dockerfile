FROM rust:1.100.1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY src/ src/
RUN cargo build --locked --release

FROM scratch AS linux-binary
COPY --from=build /build/target/release/smokey /smokey

FROM mcr.microsoft.com/azurelinux/distroless/base:3.0@sha256:84b96d08965f8a5ecd638076e9dc2e3e11ba306b980a6ab8882dd8110b08170a AS runtime
COPY LICENSE-MIT LICENSE-APACHE /licenses/
USER 65532:65532
ENTRYPOINT ["/smokey"]
CMD ["--help"]

FROM runtime AS prebuilt
ARG TARGETARCH
COPY --chmod=0755 prebuilt/linux/${TARGETARCH}/smokey /smokey

FROM runtime AS source
COPY --from=linux-binary /smokey /smokey
