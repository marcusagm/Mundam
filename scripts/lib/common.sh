#!/usr/bin/env bash
# Shared helpers for the macOS/Linux setup scripts. Meant to be sourced, not executed.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TAURI_DIR="$REPO_ROOT/src-tauri"
PDFIUM_VERSION="8125"

SKIP_SYSTEM=0
RUN_CHECK=0
ASSUME_YES=0
WARNINGS=()

parse_args() {
    for arg in "$@"; do
        case "$arg" in
            --skip-system) SKIP_SYSTEM=1 ;;
            --check) RUN_CHECK=1 ;;
            -y|--yes) ASSUME_YES=1 ;;
            -h|--help)
                cat <<EOF
Usage: scripts/setup.sh [options]

  --skip-system   Do not install system packages (only check, fetch and configure)
  --check         Run 'cargo check' at the end to validate the native build
  -y, --yes       Non-interactive: assume "yes" for package manager prompts
  -h, --help      Show this help
EOF
                exit 0
                ;;
            *) echo "Unknown option: $arg (use --help)" >&2; exit 2 ;;
        esac
    done
}

log()  { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
ok()   { printf '\033[1;32m ✓\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m ! %s\033[0m\n' "$*"; WARNINGS+=("$*"); }
die()  { printf '\033[1;31m ✗ %s\033[0m\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

confirm() {
    [ "$ASSUME_YES" = 1 ] && return 0
    local reply
    read -r -p "$1 [Y/n] " reply
    [[ -z "$reply" || "$reply" =~ ^[Yy] ]]
}

ensure_rust() {
    log "Checking Rust toolchain"
    if ! have cargo && [ -f "$HOME/.cargo/env" ]; then
        # shellcheck disable=SC1091
        . "$HOME/.cargo/env"
    fi
    if ! have cargo; then
        confirm "Rust (rustup) is not installed. Install it now?" || die "Rust is required."
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
        # shellcheck disable=SC1091
        . "$HOME/.cargo/env"
    fi
    ok "$(rustc --version)"
}

ensure_node() {
    log "Checking Node.js"
    local major
    if ! node_is_ready; then
        [ "$SKIP_SYSTEM" = 0 ] || die "Node.js >= 18 and npm are required. Re-run without --skip-system to install them."
        install_node
        hash -r
    fi
    have node || die "Node.js was not found after installation. Check your PATH."
    major="$(node -p 'process.versions.node.split(".")[0]')"
    [ "$major" -ge 18 ] || die "Node.js >= 18 is required (found $(node --version)). Install a newer Node.js LTS using nvm/fnm; your distribution package may be outdated or shadowed in PATH."
    have npm || die "npm not found."
    ok "node $(node --version), npm $(npm --version)"
}

node_is_ready() {
    local major
    have node && have npm || return 1
    major="$(node -p 'process.versions.node.split(".")[0]')" || return 1
    [[ "$major" =~ ^[0-9]+$ ]] && [ "$major" -ge 18 ]
}

install_node() {
    local yes_flag="" noconfirm=""
    if [ "$ASSUME_YES" = 1 ]; then yes_flag="-y"; noconfirm="--noconfirm"; fi
    log "Installing Node.js and npm"
    case "$(uname -s)" in
        Darwin)
            have brew || die "Homebrew is required to install Node.js: https://brew.sh"
            brew install node
            ;;
        Linux)
            if have apt-get; then
                $SUDO apt-get install $yes_flag nodejs npm
            elif have dnf; then
                $SUDO dnf install $yes_flag nodejs npm
            elif have pacman; then
                $SUDO pacman -S --needed $noconfirm nodejs npm
            elif have zypper; then
                $SUDO zypper install $yes_flag nodejs npm
            else
                die "No supported package manager found to install Node.js. Install Node.js LTS and npm using nvm/fnm."
            fi
            ;;
        *) die "Automatic Node.js installation is not supported on this OS." ;;
    esac
}

install_node_deps() {
    log "Installing frontend dependencies from package-lock.json"
    (cd "$REPO_ROOT" && npm ci)
    ok "npm dependencies installed from the lockfile"
}

# Checks the file format and, on macOS, the architecture needed by this shell.
is_native_binary() {
    local f="$1" magic
    [ -f "$f" ] || return 1
    case "$(uname -s)" in
        Linux)
            magic="$(head -c 4 "$f" | od -An -tx1 | tr -d ' \n')"
            [ "$magic" = "7f454c46" ]
            ;;
        Darwin) lipo "$f" -verify_arch "$(uname -m)" >/dev/null 2>&1 ;;
        *) return 1 ;;
    esac
}

# Copies a system tool into src-tauri/<dir>/<name> (used for dev runs and bundling).
stage_tool() {
    local name="$1" dest_dir="$2" required="$3" src dest
    dest="$TAURI_DIR/$dest_dir/$name"
    mkdir -p "$TAURI_DIR/$dest_dir"
    src="$(command -v "$name" || true)"
    if [ -n "$src" ] && { [ "$(uname -s)" != Darwin ] || is_native_binary "$src"; }; then
        cp -f "$src" "$dest"
        # Tauri copies the resource mode and must be able to refresh it on rebuild.
        chmod u+w,a+x "$dest"
        ok "Updated $name from $src"
        return 0
    fi
    if is_native_binary "$dest" && "$dest" -version >/dev/null 2>&1; then
        chmod u+w,a+x "$dest"
        ok "$name already staged in src-tauri/$dest_dir (no system copy found)"
        return 0
    fi
    [ "$required" = required ] && die "No native $name found in PATH or staged resources."
    warn "$name not found; related features will be unavailable."
}

stage_ffmpeg() {
    local platform="$1"
    local ffmpeg_path="$TAURI_DIR/resources/ffmpeg/$platform/ffmpeg"
    local metadata_dir="$TAURI_DIR/resources/build-info"
    local metadata_path="$metadata_dir/ffmpeg-$platform.txt"
    log "Staging FFmpeg / FFprobe"
    stage_tool ffmpeg "resources/ffmpeg/$platform" required
    stage_tool ffprobe "resources/ffmpeg/$platform" required
    mkdir -p "$metadata_dir"
    {
        echo "--- ffmpeg -version ---"
        "$ffmpeg_path" -version 2>&1
        echo "--- ffprobe -version ---"
        "$TAURI_DIR/resources/ffmpeg/$platform/ffprobe" -version 2>&1
        echo "--- ffmpeg -L ---"
        "$ffmpeg_path" -L 2>&1
        echo "--- ffmpeg -buildconf ---"
        "$ffmpeg_path" -buildconf 2>&1
    } > "$metadata_path"
    warn "Review src-tauri/resources/build-info/ffmpeg-$platform.txt before redistribution; FFmpeg license and source obligations depend on this exact build."
}

# Assimp's macOS executable and runtime library must match the setup architecture.
stage_macos_assimp() (
    local source_tool="$1" resource_dir="$2" staging_dir source_library
    local library_name="libassimp.6.dylib"
    if is_native_binary "$resource_dir/bin/assimp" &&
        is_native_binary "$resource_dir/lib/$library_name" &&
        "$resource_dir/bin/assimp" version >/dev/null 2>&1; then
        chmod u+w,a+x "$resource_dir/bin/assimp"
        chmod u+w "$resource_dir/lib/$library_name"
        ok "assimp already staged with its native library"
        return 0
    fi
    if [ ! -f "$resource_dir/bin/assimp" ] && [ -z "$source_tool" ]; then
        warn "assimp CLI not found; 3D model previews (OBJ/FBX/DAE...) will be unavailable."
        return 0
    fi
    is_native_binary "$source_tool" ||
        die "No native Assimp found in PATH. Install Assimp for $(uname -m)."
    source_library="$(dirname "$source_tool")/../lib/$library_name"
    is_native_binary "$source_library" ||
        die "No native $library_name found alongside $source_tool."

    staging_dir="$(mktemp -d "$resource_dir/.assimp.XXXXXX")"
    trap 'rm -rf "$staging_dir"' EXIT
    mkdir -p "$staging_dir/bin" "$staging_dir/lib"
    cp -L "$source_tool" "$staging_dir/bin/assimp"
    cp -L "$source_library" "$staging_dir/lib/$library_name"
    chmod u+w,a+x "$staging_dir/bin/assimp"
    chmod u+w "$staging_dir/lib/$library_name"
    "$staging_dir/bin/assimp" version >/dev/null 2>&1 ||
        die "Assimp could not run with the staged library."

    mkdir -p "$resource_dir/bin" "$resource_dir/lib"
    mv -f "$staging_dir/lib/$library_name" "$resource_dir/lib/$library_name"
    mv -f "$staging_dir/bin/assimp" "$resource_dir/bin/assimp"
    ok "Staged assimp and its native library from $source_tool"
)

# Assimp is optional (3D model conversion). The app looks for resources/assimp/<platform>/bin/assimp.
stage_assimp() {
    local platform="$1" dest src
    log "Staging Assimp"
    dest="$TAURI_DIR/resources/assimp/$platform/bin/assimp"
    mkdir -p "$TAURI_DIR/resources/assimp/$platform/bin"
    src="$(command -v assimp || true)"
    if [ "$platform" = macos ]; then
        stage_macos_assimp "$src" "$TAURI_DIR/resources/assimp/macos"
        return
    fi
    if is_native_binary "$dest"; then
        ok "assimp already staged"
    elif [ -n "$src" ]; then
        cp -f "$src" "$dest"
        chmod +x "$dest"
        ok "Staged assimp from $src"
    else
        warn "assimp CLI not found; 3D model previews (OBJ/FBX/DAE...) will be unavailable."
    fi
}

# PDFium is downloaded from bblanchon/pdfium-binaries (not available in package managers).
ensure_pdfium() {
    local lib_name="$1" file="$2" lib_subdir="$3" dest version_file tmp
    log "Checking PDFium"
    dest="$TAURI_DIR/resources/pdfium/$lib_name"
    version_file="$TAURI_DIR/resources/pdfium/PDFIUM_VERSION"
    mkdir -p "$TAURI_DIR/resources/pdfium"
    if is_native_binary "$dest" && [ -f "$version_file" ] && [ "$(tr -d '\r\n' < "$version_file")" = "$PDFIUM_VERSION" ]; then
        ok "PDFium already present"
        return 0
    fi
    tmp="$(mktemp -d)"
    log "Downloading PDFium ($file, chromium/$PDFIUM_VERSION)"
    curl -fL "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F${PDFIUM_VERSION}/${file}" -o "$tmp/$file" \
        || { rm -rf "$tmp"; die "Failed to download PDFium."; }
    tar -xzf "$tmp/$file" -C "$tmp"
    cp -f "$tmp/$lib_subdir/$lib_name" "$dest"
    printf '%s\n' "$PDFIUM_VERSION" > "$version_file"
    rm -rf "$tmp"
    ok "PDFium chromium/$PDFIUM_VERSION installed at src-tauri/resources/pdfium/$lib_name"
}

ensure_soundfont() {
    log "Checking SoundFont (MIDI preview)"
    if ls "$TAURI_DIR"/resources/soundfonts/*.sf2 >/dev/null 2>&1; then
        ok "SoundFont present"
    else
        warn "No .sf2 in src-tauri/resources/soundfonts; MIDI preview will be unavailable."
    fi
}

finish() {
    if [ "$RUN_CHECK" = 1 ]; then
        log "Running cargo check --locked"
        (cd "$TAURI_DIR" && cargo check --locked)
    fi
    echo
    if [ "${#WARNINGS[@]}" -gt 0 ]; then
        printf '\033[1;33mSetup finished with warnings:\033[0m\n'
        for w in "${WARNINGS[@]}"; do echo "  - $w"; done
    else
        printf '\033[1;32mSetup finished successfully.\033[0m\n'
    fi
    echo
    echo "Next step:  npm run tauri dev"
    echo 'For cargo commands in this terminal, run: source "${CARGO_HOME:-$HOME/.cargo}/env" (or open a new terminal).'
}
