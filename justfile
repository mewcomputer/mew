# mew — justfile

set dotenv-load := true
set positional-arguments := true

# Default recipe: build the binary
build:
    cargo build --release -p mew

# Run all tests
test:
    cargo test --all

# Alias for the Rust test recipe (clearer when both Rust and JS exist).
test-rs:
    cargo test --all

# Run tests with verbose output
test-v:
    cargo test --all -- --nocapture

# Install JS/TS dependencies for the pnpm workspace (root + all members).
# Required once on first checkout; subsequent runs are cheap no-ops.
install-js:
    pnpm install

# Run the client, React UI and headless Electron tests.
test-js:
    pnpm --filter @mew/web-client test
    pnpm --filter mew-web-ui test
    pnpm --filter @mew/electron test:unit

# Run the evaluation runner's deterministic tests.
test-evals:
    python3 -B -m unittest discover -s evals/tests

# Run Rust, JavaScript and evaluation runner tests.
test-all: test-rs test-js test-evals

# Build the TypeScript library (produces dist/ with .d.ts + .js).
build-js:
    pnpm --filter @mew/web-client build

# Build the assets embedded by the desktop host and exercised by its tests.
build-ui: build-js
    pnpm --filter mew-web-ui build

# Kills lingering daemon processes.
kill-daemon:
    #!/usr/bin/env bash
    set -euo pipefail
    pids=$(pgrep -f "target/debug/mew daemon" 2>/dev/null || true)
    if [ -n "$pids" ]; then
        echo "killing mew daemon: $pids"
        echo "$pids" | xargs kill 2>/dev/null || true
    fi
    rm -f /tmp/mew.sock 2>/dev/null || true

# Dev mode: run Vite's dev server with hot-module reload.
dev-ui:
    pnpm --filter mew-web-ui dev

# Run the Electron client with the shared embedded UI and Rust host.
desktop-electron-dev *args: theme-codegen build-js
    pnpm --filter mew-web-ui build
    cargo build -p mew --features iroh
    MEW_DESKTOP_PROFILE=debug node "{{justfile_directory()}}/apps/mew-electron/package.cjs"
    "{{justfile_directory()}}/target/debug/bundle/macos/mew-electron.app/Contents/MacOS/mew-electron" "$@"

# Build the Electron app with the shared embedded UI and Rust host.
desktop-electron-build: theme-codegen build-js
    pnpm --filter mew-web-ui build
    cargo build --release -p mew --features iroh
    MEW_DESKTOP_PROFILE=release node "{{justfile_directory()}}/apps/mew-electron/package.cjs"

# Build and install the Electron app into /Applications.
desktop-electron-install: desktop-electron-build
    #!/usr/bin/env bash
    set -euo pipefail
    destination="/Applications/mew.app"
    if ps -axo command= | awk -v prefix="$destination/Contents/" 'index($0, prefix) == 1 { found = 1 } END { exit !found }'; then
        echo "close $destination before installing" >&2
        exit 1
    fi
    app="{{justfile_directory()}}/target/release/bundle/macos/mew-electron.app"
    stage=$(mktemp -d /Applications/.mew-install.XXXXXX)
    trap 'rm -rf "$stage"' EXIT
    ditto "$app" "$stage/mew.app"
    if [ -e "$destination" ]; then
        mv "$destination" "$stage/previous.app"
    fi
    if ! mv "$stage/mew.app" "$destination"; then
        if [ -e "$stage/previous.app" ]; then
            mv "$stage/previous.app" "$destination" || { trap - EXIT; echo "previous app retained at $stage/previous.app" >&2; }
        fi
        exit 1
    fi
    echo "✓ installed $destination"

# Stop mew daemon processes, including desktop sidecars.
stop-all-daemons:
    #!/usr/bin/env bash
    set -euo pipefail
    pids=$(ps -axo pid=,command= | awk '$2 ~ /(^|\/)mew$/ { for (i = 3; i <= NF; i++) if ($i == "daemon") { print $1; break } }')
    tcp_pids=$(lsof -ti :25566 2>/dev/null || true)
    all_pids=$(printf '%s\n%s\n' "$pids" "$tcp_pids" | awk 'NF && !seen[$1]++ { print $1 }')
    if [ -z "$all_pids" ]; then
        echo "no mew daemon processes found"
        exit 0
    fi
    echo "stopping mew processes: $(echo "$all_pids" | tr '\n' ' ')"
    echo "$all_pids" | xargs kill -TERM 2>/dev/null || true
    sleep 1
    remaining=$(printf '%s\n' "$all_pids" | while read -r pid; do kill -0 "$pid" 2>/dev/null && echo "$pid"; done)
    if [ -n "$remaining" ]; then
        echo "force-stopping: $(echo "$remaining" | tr '\n' ' ')"
        echo "$remaining" | xargs kill -KILL 2>/dev/null || true
    fi
    rm -f /tmp/mew.sock 2>/dev/null || true
    echo "✓ mew daemons stopped"

# Remove all build artifacts: Vite dist, TypeScript library dist, and
# Vite/turbo caches. Useful when switching branches or after dependency
# changes that confuse incremental builds.
clean-web:
    rm -rf mew-web-ui/dist mew-web-client/dist
    rm -rf mew-web-ui/node_modules/.vite

# Run clippy on Rust and type-check TypeScript. CI-style gate without tests.
lint-all: clippy
    pnpm --filter @mew/web-client exec tsc --noEmit

# Architecture guard: enforce dispatch invariants.
# - No messages.push outside mew-tui/src/app.rs in crates/mew/src
# - No Action/SlashResult match arms outside runtime/dispatch.rs
# - No todo!()/unimplemented!() in crates/mew/src
arch-check:
    #!/usr/bin/env bash
    set -euo pipefail
    # No messages.push in crates/mew/src outside mew-tui's app.rs.
    # Scoped to mew/src only — other crates have legitimate messages.push
    # calls on their own message types.
    if grep -rnF '.messages.push(' crates/mew/src --include='*.rs' \
        | grep -v 'mew-tui/src/app.rs' ; then
        echo "ERROR: messages.push outside app.rs in crates/mew/src" ; exit 1
    fi
    # No Action/SlashResult match-ARM lines outside runtime/dispatch.rs.
    # Matches arm-style lines (e.g. `Action::Quit =>` or
    # `mew_tui::events::Action::Submit(_) =>`) but NOT constructions
    # or type annotations.
    # NOTE: chat_with_daemon is now rewired to use handle_action.
    # The primary guard is deny(clippy::wildcard_enum_match_arm) in dispatch.rs.
    # Exclude lines within #[cfg(test)] modules (they construct actions, not dispatch).
    if grep -rnE '^\s*(mew_tui::)?(events::)?(Action|SlashResult)::[^;]*=>' \
        crates/mew/src --include='*.rs' \
        | grep -v 'runtime/dispatch.rs' \
        | grep -v '^\s*//' \
        | grep -v '=> Action::' \
        | grep -v '=> unreachable!' \
        | grep -v 'InsertNamespaceMention' \
        | grep -v 'CancelMostRecentSubagent' \
        | grep -v 'SetPermissionMode(_)' ; then
        echo "ERROR: Action/SlashResult match arms outside runtime/dispatch.rs" ; exit 1
    fi
    # No todo!() / unimplemented!() in crates/mew/src
    if grep -rn 'todo!()' crates/mew/src --include='*.rs' ; then
        echo "ERROR: todo!() in crates/mew/src" ; exit 1
    fi
    if grep -rn 'unimplemented!()' crates/mew/src --include='*.rs' ; then
        echo "ERROR: unimplemented!() in crates/mew/src" ; exit 1
    fi
    # No hardcoded ratatui colors in non-test mew-tui source outside theme.rs.
    # Syntect is allowed to produce Color::Rgb from highlighter output.
    # status.rs and chat.rs contain inline #[cfg(test)] modules that legitimately
    # use arbitrary Color:: values; those files are excluded at file level.
    if grep -rnE 'Color::(Rgb|Cyan|Green|Yellow|Red|DarkGray|Gray|Black|White|Blue|Magenta|LightCyan|LightGreen|LightRed|LightYellow|LightBlue|LightMagenta)' \
        crates/mew-tui/src --include='*.rs' \
        | grep -v 'crates/mew-tui/src/theme.rs' \
        | grep -v 'crates/mew-tui/src/ui/status.rs' \
        | grep -v 'crates/mew-tui/src/ui/chat.rs' ; then
        echo "ERROR: hardcoded Color:: in non-test mew-tui source outside theme.rs" ; exit 1
    fi
    # ratatui-mdstream may produce Color::Rgb in the syntect highlighter; other
    # hardcoded colors must be inside #[cfg(test)] modules. Inline test modules
    # span multiple lines, so we exclude files whose only Color:: usage is tests.
    if grep -rnE 'Color::(Rgb|Cyan|Green|Yellow|Red|DarkGray|Gray|Black|White|Blue|Magenta|LightCyan|LightGreen|LightRed|LightYellow|LightBlue|LightMagenta)' \
        crates/ratatui-mdstream/src --include='*.rs' \
        | grep -v 'highlight/syntect.rs' \
        | grep -v 'crates/ratatui-mdstream/src/inline.rs' \
        | grep -v 'crates/ratatui-mdstream/src/table.rs' \
        | grep -v 'crates/ratatui-mdstream/src/wrap.rs' ; then
        echo "ERROR: hardcoded Color:: in ratatui-mdstream outside tests/syntect" ; exit 1
    fi

# Regenerate theme CSS/Rust constants/syntect theme from the manifest.
theme-codegen:
    cargo run -p mew-tui --bin theme_codegen

# Check that generated theme files are up-to-date. Builds the binary first so
# `just ci` doesn't fail when the binary doesn't exist yet.
theme-codegen-check:
    cargo build -p mew-tui --bin theme_codegen
    cargo run -p mew-tui --bin theme_codegen -- --check

# CI-ready check: format, clippy, unit/integration tests (Rust + JS), site build.
ci: build-ui fmt clippy arch-check theme-codegen-check test-all
    pnpm --filter site build

mew *args: build
    cargo run -p mew -- "$@"

# Build and run mew. All args after "run" are forwarded to the binary.
# Usage: just run --model deepseek-v4-flash "hello world"
run *args: build
    cargo run -p mew -- run "$@"

# Install to ~/.cargo/bin
install:
    cargo install --path crates/mew

# Install to /usr/local/bin (requires sudo)
install-system: build
    sudo cp target/release/mew /usr/local/bin/mew

# Clean build artifacts
clean:
    cargo clean

# Format all Rust code
fmt:
    cargo fmt

# Run clippy
clippy:
    cargo clippy --all -- -D warnings

# Record a new provider fixture (set MEW_RECORD=1 and provider creds)
record:
    MEW_RECORD=1 cargo test -p mew-provider-openai

# Show module dependencies
deps:
    cargo tree

# Update dependencies
tidy:
    cargo update

# Generate a Homebrew formula from a GitHub release.
# Usage: just generate-homebrew-formula v0.2.0
generate-homebrew-formula version:
    scripts/generate-homebrew-formula.sh {{version}}

site-dev:
    pnpm --filter site dev

# Build mew-mobile-core for iOS (device + simulator), generate Swift
# bindings via uniffi-bindgen, and create an XCFramework for Xcode.
# Requires: rustup target add aarch64-apple-ios aarch64-apple-ios-sim
ios-core:
    #!/usr/bin/env bash
    set -euo pipefail
    cd "{{justfile_directory()}}"
    # Match the app's iOS deployment target. Without this, rustc builds with a
    # legacy target (~iOS 10) and emits the old LC_VERSION_MIN_IPHONEOS load
    # command. Mixed into an iOS 17 app, that inconsistent platform metadata
    # makes modern iOS (26+) mis-initialize libdispatch's OS_object classes, and
    # the app aborts in libxpc's initializer at launch before main() runs.
    export IPHONEOS_DEPLOYMENT_TARGET=17.0
    IOS_DIR="mew-ios/MewMobileCore"
    FRAMEWORK_DIR="${IOS_DIR}/XCFramework"
    BINDINGS_DIR="${IOS_DIR}/Sources/MewMobileCore"

    echo "── Building for aarch64-apple-ios (device) ──"
    cargo build -p mew-mobile-core --release --target aarch64-apple-ios

    echo "── Building for aarch64-apple-ios-sim (simulator) ──"
    cargo build -p mew-mobile-core --release --target aarch64-apple-ios-sim

    # Build the host cdylib too: uniffi-bindgen extracts the FFI contract from
    # it below. Without this the bindings are generated from a stale (or
    # missing) target/release/libmew_mobile_core.dylib and drift out of sync
    # with the freshly built iOS .a files, which breaks the build and can crash
    # the app at runtime on an FFI contract mismatch.
    echo "── Building host cdylib (bindings source) ──"
    cargo build -p mew-mobile-core --release

    echo "── Generating Swift bindings ──"
    mkdir -p "${BINDINGS_DIR}"
    cargo run -p mew-mobile-core --release --bin uniffi-bindgen -- generate \
        --library target/release/libmew_mobile_core.dylib \
        --language swift --metadata-no-deps --out-dir "${BINDINGS_DIR}"

    # SwiftPM binary targets need module.modulemap (not <name>.modulemap)
    cp "${BINDINGS_DIR}/mew_mobile_coreFFI.modulemap" "${BINDINGS_DIR}/module.modulemap" 2>/dev/null || true

    echo "── Creating XCFramework ──"
    # Use a temp headers dir so the xcframework only gets FFI headers (not the .swift)
    HEADERS_TMP=$(mktemp -d)
    cp "${BINDINGS_DIR}/mew_mobile_coreFFI.h" "${HEADERS_TMP}/"
    cp "${BINDINGS_DIR}/mew_mobile_coreFFI.modulemap" "${HEADERS_TMP}/"
    cp "${HEADERS_TMP}/mew_mobile_coreFFI.modulemap" "${HEADERS_TMP}/module.modulemap"
    rm -rf "${FRAMEWORK_DIR}/mew_mobile_core.xcframework"
    xcodebuild -create-xcframework \
        -library "target/aarch64-apple-ios/release/libmew_mobile_core.a" \
        -headers "${HEADERS_TMP}" \
        -library "target/aarch64-apple-ios-sim/release/libmew_mobile_core.a" \
        -headers "${HEADERS_TMP}" \
        -output "${FRAMEWORK_DIR}/mew_mobile_core.xcframework"
    rm -rf "${HEADERS_TMP}"

    echo ""
    echo "✓ mew-mobile-core built for iOS"
    echo "  Bindings:  ${BINDINGS_DIR}/mew_mobile_core.swift"
    echo "  Framework: ${FRAMEWORK_DIR}/mew_mobile_core.xcframework"

ios-test:
    cd mew-ios && xcodebuild -project mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17' test
