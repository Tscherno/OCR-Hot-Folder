# OCR Hot Folder – container image (self-contained: no external OCR programs)
# Build:  docker build -t ocr-hotfolder .
# Run:    docker run -d -p 8080:8080 -e HF_PASSWORD=a-long-password -v ./data:/data ocr-hotfolder
#         then open http://localhost:8080

FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY assets assets
RUN cargo build --release --locked
# Licence texts of all libraries, fonts and tables that are part of the program.
RUN cd /usr/local/cargo/registry/src/*/ && find . -type f ! -name '*.rs' \( -iname '*licen[cs]e*' -o -iname 'copying*' -o -iname 'notice*' \) \
    -exec sh -c 'for f; do printf "\n===== %s\n\n" "$f"; cat "$f"; done' _ {} + > /THIRD-PARTY-LICENSES.txt

FROM debian:bookworm-slim
ARG HF_JAVA=0
# tzdata: without it TZ is ignored and every schedule runs in UTC, the default.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tini tzdata && \
    if [ "$HF_JAVA" = "1" ]; then apt-get install -y --no-install-recommends openjdk-17-jre-headless; fi && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/ocr-hotfolder /usr/local/bin/ocr-hotfolder
# Recognition models (PaddleOCR PP-OCRv3/v5, Apache-2.0), run in-process.
COPY models /opt/ocr-hotfolder/models
COPY LICENSE /usr/share/doc/ocr-hotfolder/
COPY --from=build /THIRD-PARTY-LICENSES.txt /usr/share/doc/ocr-hotfolder/
ENV HF_DATA_DIR=/data \
    HF_MODELS_DIR=/opt/ocr-hotfolder/models \
    HF_PORT=8080 \
    HF_BIND=0.0.0.0 \
    HF_NO_BROWSER=1
VOLUME ["/data"]
EXPOSE 8080
# The program checks itself (/bin/sh is dash here and has no /dev/tcp).
# SIGTERM (docker stop) lets the running document finish, see HF_STOP_TIMEOUT.
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s CMD ["ocr-hotfolder", "--healthcheck"]
ENTRYPOINT ["tini", "--", "ocr-hotfolder"]
