# The Decky CLI builds this image, then runs it with the repository at /plugin, this folder at
# /backend and the plugin's bin/ at /backend/out.
FROM rust:1.100.1-alpine
RUN apk add --no-cache musl-dev
ENTRYPOINT ["/backend/entrypoint.sh"]
