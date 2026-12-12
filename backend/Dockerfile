# The Decky CLI builds this image, then runs it with the repository at /plugin, this folder at
# /backend and the plugin's bin/ at /backend/out.
FROM rust:1.100.1-alpine
RUN apk add --no-cache musl-dev
ARG ABOUT=cargo-about-0.9.3-x86_64-unknown-linux-musl
RUN wget -q https://github.com/EmbarkStudios/cargo-about/releases/download/0.9.3/$ABOUT.tar.gz \
    && echo "3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4  $ABOUT.tar.gz" | sha256sum -c - \
    && tar xzf $ABOUT.tar.gz -C /usr/local/bin --strip-components 1 $ABOUT/cargo-about \
    && rm $ABOUT.tar.gz
ENTRYPOINT ["/backend/entrypoint.sh"]
