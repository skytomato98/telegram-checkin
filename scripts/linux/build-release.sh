#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"
command -v cargo >/dev/null || { echo '缺少 Rust，请先安装 rustup / cargo。' >&2; exit 1; }
[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || {
    echo '请在 x86_64 Linux 中构建。' >&2; exit 1;
}
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-1}
export CARGO_INCREMENTAL=0
# The custom client needs neither GPU rendering nor GStreamer in the check-in VM.
cargo test --manifest-path oxigram/Cargo.toml --locked --release \
    -p telegram-checkin-native --no-default-features --features native-ui --lib
cargo build --manifest-path oxigram/Cargo.toml --locked --release \
    -p oxigram-native --no-default-features
cargo build --manifest-path oxigram/Cargo.toml --locked --release -p telegram-checkin-native

output="$root/dist/linux-release"
mkdir -p "$output/licenses"
install -m 755 oxigram/target/release/oxigram-native "$output/oxigram-native"
install -m 755 oxigram/target/release/telegram-checkin-native "$output/telegram-checkin-native"
install -m 755 scripts/linux/start.sh "$output/start.sh"
install -m 755 scripts/linux/install-autostart.sh "$output/install-autostart.sh"
install -m 644 docs/linux-migration.md "$output/README.md"
install -m 644 oxigram/LICENSE "$output/licenses/Oxigram-MIT.txt"
install -m 644 oxigram/native/fonts/OFL.txt "$output/licenses/OpenSans-OFL.txt"
install -m 644 oxigram/native/fonts/OxigramFlags-LICENSE.md "$output/licenses/OxigramFlags.txt"
(
    cd "$output"
    sha256sum oxigram-native telegram-checkin-native start.sh install-autostart.sh > SHA256SUMS
    { ldd ./oxigram-native; ldd ./telegram-checkin-native; } > linked-libraries.txt
)
tar -C "$root/dist" -czf "$root/dist/telegram-checkin-linux-x64-release.tar.gz" linux-release
echo "Release 包已生成：$root/dist/telegram-checkin-linux-x64-release.tar.gz"
