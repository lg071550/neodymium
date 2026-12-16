import json
import os
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]

def main():
    os.chdir(ROOT)
    renderer = Path(os.environ.get("LANTHANUM", "vendor/lanthanum")).resolve()
    sources = sorted(p for part in ("render", "gpu")
                     for p in (renderer / "src" / part).glob("*.cpp"))
    if not sources:
        raise SystemExit(f"No Lanthanum sources found in {renderer}")
    em = shutil.which("em++")
    if not em:
        raise SystemExit("Activate the Emscripten SDK before building the terminal.")
    if not shutil.which("wasm-bindgen") or subprocess.check_output(
            ["wasm-bindgen", "--version"], text=True).strip() != "wasm-bindgen 0.2.100":
        raise SystemExit("Run cargo install --locked wasm-bindgen-cli --version 0.2.100")
    target = Path(json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version=1"]))["target_directory"])
    subprocess.run(["cargo", "build", "--release", "--locked", "-p", "nd-wasm",
                    "--target", "wasm32-unknown-unknown"], check=True)
    wasm = target / "wasm32-unknown-unknown/release/nd_wasm.wasm"
    subprocess.run(["wasm-bindgen", "--target", "web", "--out-dir", "web/pkg", wasm], check=True)
    Path("web/build").mkdir(exist_ok=True)
    subprocess.run([
        em, "-std=c++20", "-O3", "-fno-exceptions", "-fno-rtti", "-Wall", "-Wno-unused-parameter",
        *[f"-I{renderer / part}" for part in ("src/render", "src", "third_party")],
        "--use-port=emdawnwebgpu", "-sALLOW_MEMORY_GROWTH=1", "-sENVIRONMENT=web",
        "-sEXPORTED_RUNTIME_METHODS=ccall", "--embed-file", f"{renderer / 'assets'}@/assets",
        "--embed-file", "web/fonts@/fonts", *sources, "web/ui/main.cpp", "-o", "web/build/ui.js",
    ], check=True)
    for path in ("web/build/ui", "web/pkg/nd_wasm"):
        if not Path(path + ".js").stat().st_size:
            raise SystemExit(f"Empty module: {path}")
    for path in ("web/build/ui.wasm", "web/pkg/nd_wasm_bg.wasm"):
        with open(path, "rb") as f:
            if f.read(4) != b"\0asm":
                raise SystemExit(f"Invalid wasm: {path}")
    print("Built WebGPU terminal and browser signer.")

if __name__ == "__main__":
    main()
