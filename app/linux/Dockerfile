# The box the Linux app is built and checked in (app/scripts/linux-box.sh). Debian 12 has the
# oldest glibc (2.36) whose WebKitGTK still gets updates, and an AppImage runs on its build
# machine's glibc or a newer one.
FROM oven/bun:1.4.4 AS bun

FROM rust:1.100.1-bookworm
COPY --from=bun /usr/local/bin/bun /usr/local/bin/bun
RUN ln -s bun /usr/local/bin/bunx && rustup component add rustfmt clippy
# The first group builds the app and its AppImage. The second gives the check a desktop of its
# own: an X server, a Wayland one, a session bus, a keyring, a sound server and a pointer.
RUN apt-get update && apt-get install -y --no-install-recommends \
        libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev libssl-dev \
        patchelf file xdg-utils desktop-file-utils \
        gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav \
    && apt-get install -y --no-install-recommends \
        xvfb xauth openbox xdotool imagemagick x11-utils weston dbus dbus-x11 gnome-keyring libsecret-tools \
        pulseaudio pulseaudio-utils python3 python3-dbus python3-gi tmux git curl jq openssl libnss3-tools \
        fonts-dejavu-core rsync procps \
    && rm -rf /var/lib/apt/lists/*
# The check puts its scratch servers on https under names of this container's own, so the image
# holds a certificate for them that its own store trusts. Nothing else trusts it.
RUN mkdir /check-tls && openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=canopy check" \
        -addext "subjectAltName=DNS:*.canopy.test" -addext "basicConstraints=critical,CA:TRUE" \
        -keyout /check-tls/key.pem -out /check-tls/cert.pem 2>/dev/null \
    && chmod 644 /check-tls/* && cp /check-tls/cert.pem /usr/local/share/ca-certificates/canopy-check.crt \
    && update-ca-certificates
RUN useradd -m -u 1000 box && mkdir -p /src /target /cargo && chown box /src /target /cargo
ENV CARGO_HOME=/cargo CARGO_TARGET_DIR=/target/app APPIMAGE_EXTRACT_AND_RUN=1 LANG=C.UTF-8
USER box
WORKDIR /src
