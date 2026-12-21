"""Cross-compile the portable library and run the shared tests on the host and in Node."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
WASM = "wasm32-unknown-unknown"
TARGETS = (
    "aarch64-apple-darwin", "aarch64-apple-ios", "aarch64-apple-ios-sim",
    "aarch64-linux-android", "armv7-linux-androideabi", "i686-linux-android",
    "x86_64-linux-android", "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu",
    "i686-unknown-linux-gnu", "x86_64-pc-windows-gnu", "thumbv7em-none-eabi",
    WASM, "riscv32imac-unknown-none-elf", "riscv64gc-unknown-linux-gnu",
)
PROBES = {
    WASM: "-Ctarget-feature=+simd128",
    "aarch64-apple-darwin": "-Ctarget-cpu=apple-m1",
    "x86_64-unknown-linux-gnu": "-Ctarget-cpu=x86-64-v3",
    "x86_64-pc-windows-gnu": "-Ctarget-cpu=x86-64-v3",
}
NODE = """
const bytes = require("node:fs").readFileSync(process.argv[1]);
const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), {});
process.exitCode = instance.exports.main(0, 0);
"""


def run(*args):
    return subprocess.run(args, cwd=ROOT, check=True, timeout=90,
                          text=True, stdout=subprocess.PIPE).stdout


def verify_cases():
    text = (ROOT / "tests/wire.rs").read_text()
    tests = re.findall(r"#\[cfg_attr\(test, test\)\]\s*fn (\w+)\(", text)
    runner = text.split("let checks: &[fn()] = &[", 1)[1].split("];", 1)[0]
    if sorted(tests) != sorted(re.findall(r"\b(\w+),", runner)) or len(tests) < 2:
        raise SystemExit("wire test list and cross-target runner differ")
    return len(tests)


def probe(folder, target, features, option, host, count):
    args = ["rustc", "--edition=2024", "-Dwarnings", "-Funsafe_code",
            "--target", target, "-Copt-level=3", "-Ccodegen-units=1", *features]
    if option:
        args.append(option)
    lib = folder / "libmpegts_kit.rlib"
    obj = folder / "kit.o"
    run(*args, "--crate-name=mpegts_kit", "--crate-type=rlib", "src/lib.rs",
        f"--emit=obj={obj},link={lib}")
    if not obj.stat().st_size:
        raise SystemExit("empty object file")
    status = "compiled"
    if target == WASM or (target == host and not option):
        binary = folder / ("test.wasm" if target == WASM else "test.exe")
        export = ["-Clink-arg=--export=main"] if target == WASM else []
        run(*args, "--extern", f"mpegts_kit={lib}", "tests/wire.rs", *export, "-o", binary)
        cmd = ["node", "-e", NODE, binary] if target == WASM else [binary]
        result = subprocess.run(cmd, cwd=ROOT, timeout=60)
        if result.returncode != count:
            raise SystemExit(f"{target} test runner returned {result.returncode}, expected {count}")
        status = f"ran {count} checks"
    print(target, "alloc" if features else "core", option or "baseline", status, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    choices = parser.add_mutually_exclusive_group()
    choices.add_argument("--list", action="store_true", help="print target names for provisioning")
    choices.add_argument("--installed", action="store_true", help="explicitly skip uninstalled targets")
    choices.add_argument("--target", action="append", help="probe only the named target, repeatable")
    args = parser.parse_args()
    if args.list:
        print(*TARGETS)
        return
    metadata = json.loads(run("cargo", "metadata", "--offline", "--locked", "--format-version=1"))
    packages = metadata["packages"]
    if len(packages) != 1 or packages[0]["dependencies"]:
        raise SystemExit("mpegts-kit must have no dependencies")
    version = run("rustc", "-vV")
    host = next(line.split()[1] for line in version.splitlines() if line.startswith("host:"))
    print(version.splitlines()[0], host)
    targets = list(dict.fromkeys(args.target or TARGETS))
    if args.installed:
        available = set(run("rustup", "target", "list", "--installed").split())
        missing = sorted(set(targets) - available)
        if missing:
            print("Skipped uninstalled targets", *missing)
        targets = [t for t in targets if t in available]
    if not targets:
        raise SystemExit("no targets selected")
    cases = verify_cases()
    files = [ROOT/"Cargo.toml", ROOT/"Cargo.lock", *sorted((ROOT/"src").glob("*.rs")),
             ROOT/"tests/wire.rs", Path(__file__)]
    print("source", hashlib.sha256(b"".join(p.read_bytes() for p in files)).hexdigest())
    out = ROOT / "target"
    out.mkdir(exist_ok=True)
    builds = 0
    for target in targets:
        for option in [""] + ([PROBES[target]] if target in PROBES else []):
            for features in [[], ["--cfg", 'feature="alloc"']]:
                with TemporaryDirectory(dir=out) as folder:
                    probe(Path(folder), target, features, option, host, cases)
                builds += 1
    print(f"Passed {builds} builds across {len(targets)} targets")


if __name__ == "__main__":
    main()
