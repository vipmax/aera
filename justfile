set shell := ["zsh", "-euo", "pipefail", "-c"]

# List available recipes.
default:
    @just --list

# Run aera quickly for local development (incremental dev build with optimized dependencies).
dev:
    @just _run-app dev

# Run aera with release optimizations and debug symbols for Instruments profiling.
profile:
    @just _run-app profiling

# Run all workspace checks (format, clippy -D warnings, and tests) using a shared target cache.
check *args:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    @just test {{args}}

# Prune stale build hashes, incremental caches, and orphaned .rcgu.o files in target/ (supports Cargo's build/<crate>/<hash> layout).
clean-stale days="3":
    #!/usr/bin/env python3
    import os, pathlib, shutil, sys, time

    target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    if not target.exists():
        print(f"No target directory at {target}")
        sys.exit(0)

    days = float("{{days}}")
    cutoff = time.time() - days * 86400.0

    def dir_size(root: pathlib.Path) -> int:
        seen = set()
        total = 0
        for dp, _, fns in os.walk(root):
            for fn in fns:
                p = os.path.join(dp, fn)
                try:
                    st = os.lstat(p)
                except OSError:
                    continue
                key = (st.st_dev, st.st_ino)
                if key in seen:
                    continue
                seen.add(key)
                total += st.st_blocks * 512
        return total

    def newest_mtime(root: pathlib.Path) -> float:
        try:
            mt = root.stat().st_mtime
        except OSError:
            return 0.0
        for dp, _, fns in os.walk(root):
            for fn in fns:
                try:
                    t = os.lstat(os.path.join(dp, fn)).st_mtime
                    if t > mt:
                        mt = t
                except OSError:
                    pass
        return mt

    def profile_dirs(base: pathlib.Path):
        for child in base.iterdir():
            if not child.is_dir() or child.name in ("tmp", "doc") or child.name.startswith("."):
                continue
            if (child / "build").is_dir() or (child / "incremental").is_dir():
                yield child
            else:
                # Target triple directory (e.g. x86_64-pc-windows-gnu/debug)
                for sub in child.iterdir():
                    if sub.is_dir() and ((sub / "build").is_dir() or (sub / "incremental").is_dir()):
                        yield sub

    before = dir_size(target)
    removed_dirs = 0
    removed_rcgu = 0

    for pdir in list(profile_dirs(target)):
        inc_dir = pdir / "incremental"
        inc_inodes = set()
        if inc_dir.is_dir():
            for entry in list(inc_dir.iterdir()):
                if not entry.is_dir():
                    continue
                if newest_mtime(entry) < cutoff:
                    shutil.rmtree(entry, ignore_errors=True)
                    removed_dirs += 1
                else:
                    for dp, _, fns in os.walk(entry):
                        for fn in fns:
                            try:
                                st = os.lstat(os.path.join(dp, fn))
                                inc_inodes.add((st.st_dev, st.st_ino))
                            except OSError:
                                pass

        build_dir = pdir / "build"
        if build_dir.is_dir():
            for crate_dir in list(build_dir.iterdir()):
                if not crate_dir.is_dir():
                    continue
                for hash_dir in list(crate_dir.iterdir()):
                    if not hash_dir.is_dir():
                        continue
                    # Legacy layout (build/<crate>-<hash>) has no nested hash dirs; check for out/ or fingerprint/
                    if not ((hash_dir / "out").is_dir() or (hash_dir / "fingerprint").is_dir()):
                        continue
                    if newest_mtime(hash_dir) < cutoff:
                        shutil.rmtree(hash_dir, ignore_errors=True)
                        removed_dirs += 1
                        continue
                    out_dir = hash_dir / "out"
                    if out_dir.is_dir():
                        out_entries = list(out_dir.iterdir())
                        latest_artifact_mt = 0.0
                        for f in out_entries:
                            if f.name.endswith(".rcgu.o"):
                                continue
                            try:
                                t = f.lstat().st_mtime
                                if t > latest_artifact_mt:
                                    latest_artifact_mt = t
                            except OSError:
                                pass
                        for f in out_entries:
                            if not f.name.endswith(".rcgu.o"):
                                continue
                            try:
                                st = f.lstat()
                            except OSError:
                                continue
                            is_stale_session = latest_artifact_mt > 0.0 and st.st_mtime < (latest_artifact_mt - 5.0)
                            if is_stale_session and (st.st_dev, st.st_ino) not in inc_inodes:
                                try:
                                    f.unlink()
                                    removed_rcgu += 1
                                except OSError:
                                    pass
                try:
                    if not any(crate_dir.iterdir()):
                        crate_dir.rmdir()
                except OSError:
                    pass

    after = dir_size(target)
    reclaimed = max(0, before - after)
    print(
        f"Cleaned {removed_dirs} stale dirs and {removed_rcgu} orphaned .rcgu.o files "
        f"(older than {days:g}d): {before / 1024**3:.2f} GiB -> {after / 1024**3:.2f} GiB "
        f"(freed {reclaimed / 1024**3:.2f} GiB)"
    )

# Run all workspace tests quickly (uses cargo-nextest if installed, otherwise skips empty doctests).
test *args:
    #!/usr/bin/env zsh
    set -euo pipefail
    if command -v cargo-nextest >/dev/null 2>&1; then
        cargo nextest run --workspace --locked {{args}}
    else
        cargo test --workspace --locked --lib --bins --tests {{args}}
    fi

[private]
_run-app profile="dev":
    #!/usr/bin/env zsh
    set -euo pipefail

    target_dir="${CARGO_TARGET_DIR:-target}"
    if [[ "{{profile}}" == "dev" ]]; then
        cargo build
        profile_dir="debug"
    else
        cargo build --profile "{{profile}}"
        profile_dir="{{profile}}"
    fi

    bin="$target_dir/$profile_dir/aera"
    app_dir="$target_dir/$profile_dir/Aera.app"
    contents_dir="$app_dir/Contents"
    macos_dir="$contents_dir/MacOS"
    resources_dir="$contents_dir/Resources"

    mkdir -p "$macos_dir" "$resources_dir"
    rm -f "$macos_dir/aera"
    cp -c "$bin" "$macos_dir/aera" 2>/dev/null || cp "$bin" "$macos_dir/aera"
    chmod 755 "$macos_dir/aera"
    if [[ ! -f "$resources_dir/AppIcon.icns" || "assets/AppIcon.icns" -nt "$resources_dir/AppIcon.icns" ]]; then
        cp -c "assets/AppIcon.icns" "$resources_dir/AppIcon.icns" 2>/dev/null || cp "assets/AppIcon.icns" "$resources_dir/AppIcon.icns"
    fi
    if [[ ! -f "$contents_dir/PkgInfo" ]]; then
        printf 'APPL????' > "$contents_dir/PkgInfo"
    fi

    version="$(sed -n '/^\[package\]/,/^\[/ s/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
    version="${version:-0.0.0}"

    cat > "$contents_dir/Info.plist" <<EOF
    <?xml version="1.0" encoding="UTF-8"?>
    <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
    <plist version="1.0">
    <dict>
        <key>CFBundleDevelopmentRegion</key>
        <string>en</string>
        <key>CFBundleDisplayName</key>
        <string>Aera</string>
        <key>CFBundleExecutable</key>
        <string>aera</string>
        <key>CFBundleIconFile</key>
        <string>AppIcon</string>
        <key>CFBundleIdentifier</key>
        <string>dev.aera.app</string>
        <key>CFBundleInfoDictionaryVersion</key>
        <string>6.0</string>
        <key>CFBundleName</key>
        <string>Aera</string>
        <key>CFBundlePackageType</key>
        <string>APPL</string>
        <key>CFBundleShortVersionString</key>
        <string>${version}</string>
        <key>CFBundleVersion</key>
        <string>${version}</string>
        <key>LSApplicationCategoryType</key>
        <string>public.app-category.developer-tools</string>
        <key>LSMinimumSystemVersion</key>
        <string>13.0</string>
        <key>NSHighResolutionCapable</key>
        <true/>
        <key>NSSupportsAutomaticGraphicsSwitching</key>
        <true/>
    </dict>
    </plist>
    EOF

    plutil -lint "$contents_dir/Info.plist" >/dev/null
    codesign --force --sign "-" "$app_dir"
    touch "$app_dir"
    RUST_BACKTRACE=1 exec "$macos_dir/aera"

# Build the standalone `aera-remote` daemon binary for the current host (`localhost` / local dev).
build-remote-local profile="release":
    cargo build --profile "{{profile}}" -p aera-remote --no-default-features --features server --bin aera-remote --locked

# Cross-compile and package the `aera-remote` daemon binary for a target triple into dist/.
build-remote target="x86_64-unknown-linux-musl" profile="dist":
    #!/usr/bin/env bash
    set -euo pipefail

    target_dir="${CARGO_TARGET_DIR:-target}"
    cargo_cmd=(build)
    if [[ "{{target}}" == *-unknown-linux-musl ]]; then
        if ! command -v cargo-zigbuild >/dev/null 2>&1; then
            printf 'Missing cargo-zigbuild for cross-compiling %s. Install: cargo install cargo-zigbuild\n' "{{target}}" >&2
            exit 1
        fi
        cargo_cmd=(zigbuild)
    fi

    cargo "${cargo_cmd[@]}" --profile "{{profile}}" --target "{{target}}" -p aera-remote --no-default-features --features server --bin aera-remote --locked

    bin="$target_dir/{{target}}/{{profile}}/aera-remote"
    if [[ ! -x "$bin" ]]; then
        printf 'Missing binary at %s\n' "$bin" >&2
        exit 1
    fi

    mkdir -p dist
    raw_out="dist/aera-remote-{{target}}"
    tar_out="dist/aera-remote-{{target}}.tar.gz"
    stage="tmp/remote-stage-{{target}}"
    rm -rf "$stage" "$raw_out" "${raw_out}.sha256" "$tar_out" "${tar_out}.sha256"
    mkdir -p "$stage"

    cp "$bin" "$raw_out"
    chmod 755 "$raw_out"
    cp "$bin" "$stage/aera-remote"
    chmod 755 "$stage/aera-remote"
    COPYFILE_DISABLE=1 tar -czf "$tar_out" -C "$stage" aera-remote
    rm -rf "$stage"

    sha256_file() {
        if command -v sha256sum >/dev/null 2>&1; then
            sha256sum "$1" > "$1.sha256"
        else
            shasum -a 256 "$1" > "$1.sha256"
        fi
    }

    (cd dist && sha256_file "aera-remote-{{target}}" && sha256_file "aera-remote-{{target}}.tar.gz")

    printf 'BIN: %s\n' "$raw_out"
    printf 'TAR: %s\n' "$tar_out"

# Build the release binary (or another Cargo profile/target, e.g. `just build dist aarch64-apple-darwin`).
build profile="release" target="":
    #!/usr/bin/env zsh
    set -euo pipefail
    target_flag=()
    if [[ -n "{{target}}" ]]; then
        target_flag=(--target "{{target}}")
    fi
    cargo build --profile "{{profile}}" "${target_flag[@]}"

# Build and package Aera.app, a .dmg installer, and a .tar.gz archive into dist/.
package profile="dist" sign="-" target="":
    #!/usr/bin/env zsh
    set -euo pipefail

    target_dir="${CARGO_TARGET_DIR:-target}"
    target_flag=()
    bin="$target_dir/{{profile}}/aera"
    arch="$(uname -m)"
    if [[ -n "{{target}}" ]]; then
        target_flag=(--target "{{target}}")
        bin="$target_dir/{{target}}/{{profile}}/aera"
        case "{{target}}" in
            aarch64-apple-darwin) arch="arm64" ;;
            x86_64-apple-darwin) arch="x86_64" ;;
            *) arch="{{target}}" ;;
        esac
    fi

    cargo build --profile "{{profile}}" --locked "${target_flag[@]}"

    icon="assets/AppIcon.icns"
    if [[ ! -x "$bin" ]]; then
        printf 'Missing binary at %s\n' "$bin" >&2
        exit 1
    fi
    if [[ ! -f "$icon" ]]; then
        printf 'Missing app icon at %s\n' "$icon" >&2
        exit 1
    fi

    version="$(sed -n '/^\[package\]/,/^\[/ s/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
    version="${version:-0.1.0}"

    app_dir="dist/Aera.app"
    contents_dir="$app_dir/Contents"
    macos_dir="$contents_dir/MacOS"
    resources_dir="$contents_dir/Resources"

    rm -rf "$app_dir"
    mkdir -p "$macos_dir" "$resources_dir" dist

    cp "$bin" "$macos_dir/aera"
    chmod 755 "$macos_dir/aera"
    cp "$icon" "$resources_dir/AppIcon.icns"
    printf 'APPL????' > "$contents_dir/PkgInfo"

    cat > "$contents_dir/Info.plist" <<EOF
    <?xml version="1.0" encoding="UTF-8"?>
    <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
    <plist version="1.0">
    <dict>
        <key>CFBundleDevelopmentRegion</key>
        <string>en</string>
        <key>CFBundleDisplayName</key>
        <string>Aera</string>
        <key>CFBundleExecutable</key>
        <string>aera</string>
        <key>CFBundleIconFile</key>
        <string>AppIcon</string>
        <key>CFBundleIdentifier</key>
        <string>dev.aera.app</string>
        <key>CFBundleInfoDictionaryVersion</key>
        <string>6.0</string>
        <key>CFBundleName</key>
        <string>Aera</string>
        <key>CFBundlePackageType</key>
        <string>APPL</string>
        <key>CFBundleShortVersionString</key>
        <string>${version}</string>
        <key>CFBundleVersion</key>
        <string>${version}</string>
        <key>LSApplicationCategoryType</key>
        <string>public.app-category.developer-tools</string>
        <key>LSMinimumSystemVersion</key>
        <string>13.0</string>
        <key>NSHighResolutionCapable</key>
        <true/>
        <key>NSSupportsAutomaticGraphicsSwitching</key>
        <true/>
    </dict>
    </plist>
    EOF

    plutil -lint "$contents_dir/Info.plist" >/dev/null
    if [[ "{{sign}}" == "-" ]]; then
        codesign --force --deep --sign "-" "$app_dir"
    else
        codesign --force --deep --options runtime --timestamp --sign "{{sign}}" "$app_dir"
    fi

    tar_path="dist/Aera-${version}-macos-${arch}.tar.gz"
    rm -f "$tar_path"
    COPYFILE_DISABLE=1 tar --no-mac-metadata -czf "$tar_path" -C dist Aera.app

    dmg_path="dist/Aera-${version}-macos-${arch}.dmg"
    dmg_stage="tmp/dmg-stage-${arch}"
    rm -rf "$dmg_stage" "$dmg_path"
    mkdir -p "$dmg_stage"
    cp -R "$app_dir" "$dmg_stage/Aera.app"
    ln -s /Applications "$dmg_stage/Applications"
    hdiutil create -volname "Aera" -srcfolder "$dmg_stage" -ov -format ULMO "$dmg_path" >/dev/null
    rm -rf "$dmg_stage"

    printf 'App: %s\n' "$app_dir"
    printf 'TAR: %s\n' "$tar_path"
    printf 'DMG: %s\n' "$dmg_path"

# Cross-check the workspace against Windows (x86_64-pc-windows-gnu) from macOS using cargo-zigbuild.
check-windows:
    #!/usr/bin/env zsh
    set -euo pipefail
    if ! command -v cargo-zigbuild >/dev/null 2>&1; then
        printf 'Missing cargo-zigbuild. Install: cargo install cargo-zigbuild\n' >&2
        exit 1
    fi
    rc_bin="${RC:-}"
    if [[ -z "$rc_bin" ]]; then
        rc_bin="$(command -v llvm-windres || find /opt/homebrew/Cellar /usr/local/Cellar -name llvm-windres 2>/dev/null | head -n 1 || true)"
    fi
    if [[ -z "$rc_bin" ]]; then
        printf 'Missing llvm-windres (set RC=/path/to/llvm-windres or install llvm).\n' >&2
        exit 1
    fi
    RC="$rc_bin" cargo-zigbuild clippy --workspace --all-targets --target x86_64-pc-windows-gnu --locked -- -D warnings

# Attach Instruments (xctrace) to a running aera process and record a trace.
trace duration="20s" template="Time Profiler":
    #!/usr/bin/env zsh
    set -euo pipefail
    app_pid="$(pgrep -n -x aera || true)"
    if [[ -z "$app_pid" ]]; then
        printf 'No running aera process found. Run: just profile\n' >&2
        exit 1
    fi
    app_cmd="$(ps -p "$app_pid" -o args= 2>/dev/null || true)"
    if [[ "$app_cmd" == *"/target/release/aera"* ]]; then
        printf 'Warning: attached to stripped release binary (%s); function names may be missing. Prefer: just profile\n' "$app_cmd" >&2
    fi
    mkdir -p tmp/traces
    trace_file="tmp/traces/aera-trace-$(date +%Y%m%d-%H%M%S).trace"
    printf 'Recording %s (%s) for PID %s...\n' "{{template}}" "{{duration}}" "$app_pid"
    xcrun xctrace record --no-prompt \
        --template "{{template}}" \
        --time-limit "{{duration}}" \
        --output "$trace_file" \
        --attach "$app_pid"
    printf 'Trace: %s\n' "$trace_file"
    if [[ "{{template}}" == "Time Profiler" ]]; then
        xml_file="${trace_file%.trace}.xml"
        xcrun xctrace export \
            --input "$trace_file" \
            --xpath '/trace-toc/run[@number="1"]/data/table[@schema="time-profile"]' \
            --output "$xml_file"
        printf 'XML:   %s\n' "$xml_file"
    fi
    printf 'Open:  open -a /Applications/Xcode.app/Contents/Applications/Instruments.app %q\n' "$trace_file"
