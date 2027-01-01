#!/usr/bin/env sh
set -eu

REPO="KPV2004/aiboard-tui"
BIN_NAME="aiboard"
INSTALL_DIR="${PILOTBOARD_INSTALL_DIR:-$HOME/.local/bin}"
REQUESTED_VERSION="${PILOTBOARD_VERSION:-${VERSION:-}}"

say() {
    printf '%s\n' "$*"
}

err() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

need_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        err "required command '$1' not found"
    fi
}

need_cmd curl
need_cmd tar
need_cmd mktemp

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
    Darwin)
        case "$ARCH" in
            arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
            x86_64|amd64)  TARGET="x86_64-apple-darwin" ;;
            *) err "unsupported macOS architecture: $ARCH" ;;
        esac
        ;;
    Linux)
        case "$ARCH" in
            x86_64|amd64) TARGET="x86_64-unknown-linux-gnu" ;;
            *) err "unsupported Linux architecture: $ARCH (prebuilt binaries are x86_64; build from source with 'cargo install --git https://github.com/$REPO.git aiboard-tui')" ;;
        esac
        ;;
    *)
        err "unsupported OS: $OS (on Windows, use install.ps1 or download from GitHub Releases)"
        ;;
esac

if [ -n "$REQUESTED_VERSION" ]; then
    case "$REQUESTED_VERSION" in
        v*) TAG="$REQUESTED_VERSION" ;;
        *)  TAG="v$REQUESTED_VERSION" ;;
    esac
else
    LATEST_URL="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/$REPO/releases/latest")"
    TAG="${LATEST_URL##*/}"
    case "$TAG" in
        v*) ;;
        *) err "could not resolve latest release tag from $LATEST_URL" ;;
    esac
fi

ARCHIVE="pilotboard-${TAG}-${TARGET}.tar.gz"
BASE_URL="https://github.com/$REPO/releases/download/${TAG}"

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT INT TERM

say "Installing PilotBoard ${TAG} (${TARGET})..."
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
curl -fsSL "${BASE_URL}/${ARCHIVE}.sha256" -o "${TMP_DIR}/${ARCHIVE}.sha256"

EXPECTED_SHA="$(awk '{print $1}' "${TMP_DIR}/${ARCHIVE}.sha256")"
if command -v shasum >/dev/null 2>&1; then
    ACTUAL_SHA="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
elif command -v sha256sum >/dev/null 2>&1; then
    ACTUAL_SHA="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
else
    err "neither 'shasum' nor 'sha256sum' found for checksum verification"
fi

if [ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]; then
    err "SHA-256 checksum mismatch for ${ARCHIVE} (expected ${EXPECTED_SHA}, got ${ACTUAL_SHA})"
fi

tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "${TMP_DIR}"
mkdir -p "$INSTALL_DIR"
install -m 755 "${TMP_DIR}/${BIN_NAME}" "${INSTALL_DIR}/${BIN_NAME}"

say "Installed ${BIN_NAME} to ${INSTALL_DIR}/${BIN_NAME}"

case ":$PATH:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
        say ""
        say "Add ${INSTALL_DIR} to your PATH to run '${BIN_NAME}' anywhere:"
        say "  export PATH=\"${INSTALL_DIR}:\$PATH\""
        ;;
esac

"${INSTALL_DIR}/${BIN_NAME}" --version 2>/dev/null || true
