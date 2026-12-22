# Browser engines remain pinned; the distro encoder is only a test publisher,
# not an additional Plamenu runtime service or production dependency.
FROM mcr.microsoft.com/playwright@sha256:6e51ecafc37cbc4a35e851b5610767561f89e7f0de7d2e91032b74a24f854199
# Only Ubuntu's signed repositories are needed; the base image's unrelated
# NodeSource repository must not gate installing this distro encoder.
# The disposable browser trust setup calls accessibility-nss-trust.py.
RUN apt-get -o Dir::Etc::sourcelist=/etc/apt/sources.list.d/ubuntu.sources -o Dir::Etc::sourceparts=- -o Acquire::Retries=1 -o Acquire::http::Timeout=30 update \
    && apt-get -o Dir::Etc::sourcelist=/etc/apt/sources.list.d/ubuntu.sources -o Dir::Etc::sourceparts=- -o Acquire::Retries=1 -o Acquire::http::Timeout=30 install -y --no-install-recommends ffmpeg pulseaudio python3 \
    && rm -rf /var/lib/apt/lists/*
