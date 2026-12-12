ARG RUST_IMAGE=rust:1.100.1-alpine
FROM ${RUST_IMAGE} AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
RUN cargo build --release --bin dowserd --example target

FROM alpine:3.24
RUN apk add --no-cache curl jq
COPY --from=build /src/target/release/dowserd /usr/local/bin/dowserd
COPY --from=build /src/target/release/examples/target /usr/local/bin/target
COPY e2e/run.sh /run.sh
ENTRYPOINT ["sh", "/run.sh"]
