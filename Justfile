# Recipes cover the host workspace, which includes the firmware logic (`firmware/logic`).
# The firmware has its own workspace and recipes in `firmware/Justfile`.

# The no_std check targets the device, the ESP32-H2 (RISC-V).
nostd_target := "riscv32imac-unknown-none-elf"

default: dev

# Local development loop: fix, check, build and test
dev: fix check build test

# Auto-fix formatting
fix:
    @echo '{{ style("command") }}fix:{{ NORMAL }}'
    cargo fmt --all

# Check formatting, types and lints, and check that the core builds without std
check: check-host check-nostd

# Check formatting, types and lints on the host
check-host:
    @echo '{{ style("command") }}check-host:{{ NORMAL }}'
    cargo fmt --all --check
    cargo check --workspace --all-targets
    cargo clippy --workspace --all-targets -- --no-deps -Dclippy::pedantic -Dclippy::nursery -Dwarnings

# Check that the core and the firmware logic build for the device target.
# The firmware turns on `crux_core/critical-section`, so this check does the same.
check-nostd:
    @echo '{{ style("command") }}check-nostd:{{ NORMAL }}'
    cargo check -p shared -p firmware-logic --no-default-features --features crux_core/critical-section --target {{ nostd_target }}

# Build the workspace
build:
    @echo '{{ style("command") }}build:{{ NORMAL }}'
    cargo build --workspace

# Run the tests
test:
    @echo '{{ style("command") }}test:{{ NORMAL }}'
    cargo nextest run --workspace

# Run the host tests of the firmware logic (`just test` runs them too)
test-firmware:
    @echo '{{ style("command") }}test-firmware:{{ NORMAL }}'
    cargo nextest run -p firmware-logic

# Run a recipe of the firmware, for example `just firmware build` or `just firmware flash`
firmware *args:
    just --justfile firmware/Justfile --working-directory firmware {{ args }}

# Report which tools are installed (does not fail)
[script('bash')]
doctor:
    echo '{{ style("command") }}doctor:{{ NORMAL }}'
    check() {
        if command -v "$1" >/dev/null 2>&1; then
            echo "  ✓ $1"
        else
            echo "  {{ style("error") }}✗ $1{{ NORMAL }}: install with: $2"
        fi
    }
    check cargo "https://rustup.rs"
    check cargo-nextest "cargo install cargo-nextest --locked"
    check espflash "cargo install espflash --locked"
    check cmake "brew install cmake"
    if [ -d /opt/homebrew/opt/llvm/bin ]; then
        echo "  ✓ llvm"
    else
        echo "  {{ style("error") }}✗ llvm{{ NORMAL }}: install with: brew install llvm"
    fi
