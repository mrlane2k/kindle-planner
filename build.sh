#!/bin/sh
# Builds the Kindle package: dist/Planner.sh, the one file to copy to the Kindle's documents folder
# (the app is inside it), and dist/Planner-<version>.zip holding it with the README.
# Needs: Rust 1.97.1 with the armv7-unknown-linux-musleabihf target, Zig (ZIG=/path/to/zig to
# choose one), Python 3.
set -eu
cd "$(dirname "$0")"
: "${ZIG:=zig}"
ZIG=$(command -v "$ZIG") || { echo "build.sh: zig not found (brew install zig, or set ZIG=)" >&2; exit 1; }
export ZIG
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
TARGET=armv7-unknown-linux-musleabihf

# Zig as the ARM C compiler and linker. cargo and cc pass a --target of their own, and rustc
# its own C runtime objects when linking; Zig supplies both itself.
mkdir -p target/tools
cat > target/tools/zig-arm-cc <<'PY'
#!/usr/bin/env python3
import os, sys
args = [a for a in sys.argv[1:] if not a.startswith("--target=")]
if "-c" not in args:
    args = [a for a in args if not ("/self-contained/crt" in a and a.endswith(".o"))]
os.execv(os.environ["ZIG"], [os.environ["ZIG"], "cc", "-target", "arm-linux-musleabihf", "-mcpu=cortex_a7"] + args)
PY
# The Mac's own ar makes an archive the ARM linker reads as empty: use Zig's.
printf '#!/bin/sh\nexec "$ZIG" ar "$@"\n' > target/tools/zig-ar
chmod +x target/tools/zig-arm-cc target/tools/zig-ar
export AR_armv7_unknown_linux_musleabihf="$PWD/target/tools/zig-ar"
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_LINKER="$PWD/target/tools/zig-arm-cc"
export CC_armv7_unknown_linux_musleabihf="$PWD/target/tools/zig-arm-cc"
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_RUSTFLAGS="-C target-cpu=cortex-a7 -C target-feature=+crt-static"

cargo +1.97.1 test
cargo +1.97.1 build --release --target "$TARGET" --features kindle
# The Library cover, drawn by the app's own drawing code (the host build).
cargo +1.97.1 run --quiet -- --icon target/icon.png

python3 - "$VERSION" "target/$TARGET/release/planner" <<'PY'
import hashlib, io, pathlib, subprocess, sys, tarfile, tempfile, zipfile
version, binary = sys.argv[1], pathlib.Path(sys.argv[2])
exe = binary.read_bytes()
# A 32-bit little-endian ARM ELF, or something went wrong before this.
assert exe[:4] == b"\x7fELF" and exe[4:6] == b"\x01\x01" and int.from_bytes(exe[18:20], "little") == 40, "not an ARM ELF"

# The launcher carries the app: its script, a marker line, then a tar archive.
marker = b"\n__PLANNER_APP_ARCHIVE__\n"
build_id = f"{version}-{hashlib.sha256(exe).hexdigest()[:12]}"
head = pathlib.Path("kindle/Planner.sh").read_bytes().rstrip(b"\n")
assert head.count(b"@BUILD_ID@") == 1 and marker not in head
head = head.replace(b"@BUILD_ID@", build_id.encode())
# The scriptlet reader takes Name, Author, Icon and DontUseFBInk from the file's first lines only.
import base64
assert head.count(b"@ICON@") == 1 and b"@ICON@" in b"\n".join(head.split(b"\n")[:6])
head = head.replace(b"@ICON@", b"data:image/png;base64," + base64.b64encode(pathlib.Path("target/icon.png").read_bytes()))
with tempfile.NamedTemporaryFile() as tmp:
    tmp.write(head + b"\n"); tmp.flush()
    subprocess.run(["sh", "-n", tmp.name], check=True)
tar_bytes = io.BytesIO()
with tarfile.open(fileobj=tar_bytes, mode="w", format=tarfile.GNU_FORMAT) as tar:
    for name, data, mode in [("planner", exe, 0o755), ("run.sh", pathlib.Path("kindle/run.sh").read_bytes(), 0o755),
                             ("calendars.conf.example", pathlib.Path("kindle/calendars.conf.example").read_bytes(), 0o644)]:
        info = tarfile.TarInfo(name); info.size = len(data); info.mode = mode
        tar.addfile(info, io.BytesIO(data))
launcher = head + marker + tar_bytes.getvalue()
# What the Kindle will unpack is, byte for byte, what was built.
with tarfile.open(fileobj=io.BytesIO(launcher.partition(marker)[2])) as t:
    assert t.extractfile("planner").read() == exe

out = pathlib.Path("dist") / f"Planner-{version}.zip"
out.parent.mkdir(exist_ok=True)
def add(z, name, data, mode):
    info = zipfile.ZipInfo(name)
    info.external_attr = mode << 16
    info.compress_type = zipfile.ZIP_DEFLATED
    z.writestr(info, data)
with zipfile.ZipFile(out, "w") as z:
    add(z, "documents/Planner.sh", launcher, 0o755)
    add(z, "README.md", pathlib.Path("README.md").read_bytes(), 0o644)
    add(z, "LICENSE", pathlib.Path("LICENSE").read_bytes(), 0o644)
    # The binary contains FBInk, so the binary is under the GPL.
    add(z, "LICENSE-GPL-3.0.txt", pathlib.Path("LICENSE-GPL-3.0.txt").read_bytes(), 0o644)
# A loose copy too: the one file to put on the Kindle.
(out.parent / "Planner.sh").write_bytes(launcher)
(out.parent / "calendars.conf.example").write_bytes(pathlib.Path("kindle/calendars.conf.example").read_bytes())
print(out, out.stat().st_size, "build", build_id)
PY
