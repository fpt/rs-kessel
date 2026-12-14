.PHONY: help build build-headless install uninstall test fmt fmt-fix clean play mcp \
        android android-install android-test android-deps firmware firmware-flash firmware-soak

# Install location (override with: make install PREFIX=/usr/local)
PREFIX ?= $(HOME)
BINDIR := $(PREFIX)/bin

help:
	@echo "Kessel - a tiny fantasy console for agents and humans"
	@echo ""
	@echo "  make build           - Build 'kessel' (release, with the play window)"
	@echo "  make build-headless  - Build without the window (MCP only; for servers/containers)"
	@echo "  make install         - Build and install 'kessel' to \$$PREFIX/bin (default ~/bin)"
	@echo "  make uninstall       - Remove the installed 'kessel'"
	@echo "  make test            - Run the test suite"
	@echo "  make fmt / fmt-fix   - Check / apply rustfmt"
	@echo "  make clean           - Remove build artifacts"
	@echo ""
	@echo "  make play GAME=games/tetris.lua   - Build and play a game"
	@echo "  make mcp  ROOT=.                  - Run the MCP server on stdio"
	@echo ""
	@echo "  make android-deps    - Install the Rust Android targets and cargo-ndk"
	@echo "  make android         - Build the Android APK (debug)"
	@echo "  make android-install - Build and install onto a connected device"
	@echo "  make android-test    - Run the Android unit tests"
	@echo ""
	@echo "  make firmware        - Build the RP2350 host firmware and pack it to UF2"
	@echo "  make firmware-flash  - ...and copy it to a Pico 2 held in BOOTSEL (\$$PICO_DRIVE)"
	@echo "  make firmware-soak   - run a game on the firmware's heap, on the PC: no OOM, no growth"
	@echo ""

build:
	@cd crates && cargo build --release
	@echo "Built crates/target/release/kessel"

# No winit/softbuffer: `kessel mcp` has no business linking a window system on a
# headless box.
build-headless:
	@cd crates && cargo build --release --no-default-features
	@echo "Built crates/target/release/kessel (MCP only, no player)"

# Copy to a temporary name and rename over the old binary rather than writing
# into it. On macOS the kernel caches a code-signing blob per vnode, and a plain
# `cp` reuses the inode: the pages change underneath the cached signature, and
# the next run dies with a bare `zsh: killed` and no output at all
# (`CODE SIGNING: ... tainted:1 ... sending SIGKILL` in `log show`). `mv` is a
# rename, so the new binary gets a new inode and is validated fresh. It also
# means a `kessel mcp` an agent is talking to right now keeps its own file
# instead of being overwritten mid-session.
install: build
	@mkdir -p "$(BINDIR)"
	@cp crates/target/release/kessel "$(BINDIR)/.kessel.new"
	@mv -f "$(BINDIR)/.kessel.new" "$(BINDIR)/kessel"
	@echo "✅ Installed $(BINDIR)/kessel"
	@echo "   kessel mcp   — serve the console to an agent over MCP"
	@echo "   kessel run    — open a game window"
	@echo "   kessel attach — join a running mcp session"
	@case ":$$PATH:" in *":$(BINDIR):"*) ;; *) echo "   ⚠️  $(BINDIR) is not on your PATH — add it to use 'kessel' directly." ;; esac

uninstall:
	@rm -f "$(BINDIR)/kessel"
	@echo "Removed $(BINDIR)/kessel"

test:
	@cd crates && cargo test

fmt:
	@cd crates && cargo fmt --check

fmt-fix:
	@cd crates && cargo fmt

GAME ?= games/bounce.lua
play: build
	@./crates/target/release/kessel run "$(GAME)"

ROOT ?= .
mcp: build
	@KESSEL_ROOT="$(ROOT)" ./crates/target/release/kessel mcp

# --- Android ---------------------------------------------------------------
#
# The APK bundles the Rust console as a .so and this repo's games/ directory as
# its assets, so `make android` is the only step — Gradle drives cargo-ndk
# itself. Requires a JDK 17+ and the NDK named in android/app/build.gradle.kts.

android-deps:
	@rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
	@cargo install cargo-ndk
	@echo "✅ Android Rust toolchain ready"

android:
	@cd android && ./gradlew assembleDebug
	@echo "Built android/app/build/outputs/apk/debug/app-debug.apk"

android-install:
	@cd android && ./gradlew installDebug
	@echo "✅ Installed; launch 'Kessel' on the device"

android-test:
	@cd android && ./gradlew testDebugUnitTest

# --- RP2350 host firmware --------------------------------------------------
#
# firmware/ is its own workspace (it only builds for the RP2350), and
# kessel-uf2 packs the ELF for the BOOTSEL drive, refusing an image the boot
# ROM would not run. Needs only `rustup target add thumbv8m.main-none-eabihf`:
# no Pico SDK, no picotool, no arm-none-eabi-gcc.

FW_ELF := firmware/target/thumbv8m.main-none-eabihf/release/kessel-firmware
FW_UF2 := firmware/target/kessel-firmware.uf2
PICO_DRIVE ?= /Volumes/RP2350

firmware:
	@cd firmware && cargo build --release
	@cd crates && cargo run -q --release -p kessel-uf2 --bin elf2uf2 -- ../$(FW_ELF) ../$(FW_UF2)

# The firmware's allocator over a board-sized arena, running demo3d as the
# firmware does: catches a heap that breaks up before a board does.
firmware-soak:
	@cd firmware/soak && cargo test --release

# The boot ROM reboots into the image once the copy finishes.
firmware-flash: firmware
	@test -d "$(PICO_DRIVE)" || { echo "No $(PICO_DRIVE): hold BOOTSEL while plugging in the Pico 2 (or set PICO_DRIVE)"; exit 1; }
	@cp $(FW_UF2) "$(PICO_DRIVE)/"
	@echo "✅ Copied $(FW_UF2) to $(PICO_DRIVE)"

clean:
	@cd crates && cargo clean
	@cd firmware && cargo clean
	@cd android && ./gradlew clean 2>/dev/null || true
	@echo "Cleaned."
