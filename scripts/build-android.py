#!/usr/bin/env python3
"""Builds a self-contained Android APK with the Concord core statically linked into librclash_app.so.

Usage (Windows / macOS / Linux):
    python scripts/build-android.py [--abi arm64-v8a] [--debug] [--ndk <path>]

Why custom flags exist: Concord vendors patched crates (tokio, rustls, boring, tun-rs, ...)
and links them via `[patch.crates-io]` in its own workspace. Cargo ignores `[patch]` in git
dependencies, so this script passes the same patches to `cargo` on the command line for the
Android build only, keeping desktop builds and desktop Cargo.lock behaviour untouched.
"""
from __future__ import annotations

import argparse
import glob
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
VENDOR_DIR = ROOT / ".cache" / "concord-vendor" / "vendor"
PATCHES = (
    "cpufeatures", "gotatun", "h3", "h3-quinn", "boring", "h2", "tun-rs",
    "quinn", "quinn-proto", "shadowsocks", "mio", "tokio", "rustls",
)
NDK_VERSION = "30.0.16248370"
CONCORD_REV = "0b9ec3d6200428f03647bda4de7a534878021aa7"


def find_sdk() -> Path:
    for key in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
        val = os.environ.get(key)
        if val and Path(val).is_dir():
            return Path(val)
    default = Path("D:/Dev/Android/Sdk")
    if default.is_dir():
        return default
    raise SystemExit("Android SDK not found; set ANDROID_HOME")


def ensure_vendor() -> None:
    if all((VENDOR_DIR / name / "Cargo.toml").is_file() for name in PATCHES):
        return
    subprocess.run([sys.executable, str(ROOT / "scripts" / "fetch-concord-vendor.py")], check=True)


def write_cmake_wrapper(cache_dir: Path, cmake_bin: Path, ndk_bin: Path) -> Path:
    script = cache_dir / "cmake_wrap.py"
    script.write_text(
        "import sys, subprocess\n"
        f"cmake = {str(cmake_bin).replace(os.sep, '/')!r}\n"
        "tcs, args = [], []\n"
        "for a in sys.argv[1:]:\n"
        "    if a.endswith('/bin/clang'): a = a + '.exe'\n"
        "    elif a.endswith('/bin/clang++'): a = a + '.exe'\n"
        "    if a.startswith('-DCMAKE_TOOLCHAIN_FILE='):\n"
        "        tcs.append(a); continue\n"
        "    if (a.startswith('-DCMAKE_C_COMPILER=') and a.endswith('clang.cmd')) or "
        "(a.startswith('-DCMAKE_CXX_COMPILER=') and a.endswith('clang++.cmd')):\n"
        "        continue\n"
        "    args.append(a)\n"
        "cmd = [cmake]\n"
        "if tcs: cmd.append(tcs[0])\n"
        "cmd += args\n"
        "sys.exit(subprocess.call(cmd))\n",
        encoding="utf-8",
    )
    bat = cache_dir / "cmake-wrap.bat"
    py = sys.executable.replace(os.sep, "/")
    bat.write_text(f'@echo off\r\n"{py}" "{str(script).replace(os.sep, "/")}" %*\r\nexit /b %ERRORLEVEL%\r\n', encoding="utf-8")
    return bat


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--abi", default="arm64-v8a")
    ap.add_argument("--debug", action="store_true")
    ap.add_argument("--ndk", default=None)
    args = ap.parse_args()

    sdk = find_sdk()
    ndk = Path(args.ndk) if args.ndk else sdk / "ndk" / NDK_VERSION
    if not ndk.is_dir():
        raise SystemExit(f"NDK not found: {ndk}")
    cmake_dir = sorted((sdk / "cmake").iterdir())[-1] / "bin"
    cmake_bin = cmake_dir / ("cmake.exe" if os.name == "nt" else "cmake")
    ninja_bin = cmake_dir / ("ninja.exe" if os.name == "nt" else "ninja")
    llvm_prebuilt = sorted((ndk / "toolchains" / "llvm" / "prebuilt").iterdir())[0]
    llvm_bin = llvm_prebuilt / "bin"

    abi_map = {
        "arm64-v8a": ("aarch64-linux-android", 26),
        "x86_64": ("x86_64-linux-android", 26),
    }
    triple, api = abi_map[args.abi]
    target_cc = llvm_bin / (f"{triple}{api}-clang" + (".cmd" if os.name == "nt" else ""))
    target_cxx = llvm_bin / (f"{triple}{api}-clang++" + (".cmd" if os.name == "nt" else ""))

    ensure_vendor()
    cache_dir = ROOT / ".cache" / "android-cmake"
    cache_dir.mkdir(parents=True, exist_ok=True)
    wrapper = write_cmake_wrapper(cache_dir, cmake_bin, llvm_bin)

    libclang_path = llvm_bin if (llvm_bin / "libclang.dll").is_file() else llvm_bin
    env = os.environ.copy()
    for key in list(env):
        if key.upper() in {
            "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH", "CPATH", "CMAKE_PREFIX_PATH",
            "OPENSSL_INCLUDE_DIR", "OPENSSL_LIB_DIR", "OPENSSL_DIR", "LIBCLANG_PATH",
            "BINDGEN_EXTRA_CLANG_ARGS", "CC", "CXX", "CFLAGS", "CXXFLAGS", "TARGET_CC", "TARGET_CXX",
        }:
            env.pop(key, None)
    env["PATH"] = str(cmake_dir) + os.pathsep + env["PATH"]
    env["ANDROID_NDK_HOME"] = str(ndk)
    env["ANDROID_NDK_ROOT"] = str(ndk)
    env["NDK_HOME"] = str(ndk)
    env["CMAKE"] = str(wrapper) if os.name == "nt" else str(cmake_bin)
    env["CMAKE_GENERATOR"] = "Ninja"
    env["CMAKE_MAKE_PROGRAM"] = str(ninja_bin)
    env["LIBCLANG_PATH"] = str(libclang_path)
    env["CLANG_PATH"] = str(llvm_bin / ("clang.exe" if os.name == "nt" else "clang"))
    env["TARGET_CC"] = str(target_cc)
    env["TARGET_CXX"] = str(target_cxx)
    env[f"CC_{triple.replace('-', '_')}"] = str(target_cc)
    env[f"CXX_{triple.replace('-', '_')}"] = str(target_cxx)
    env["BINDGEN_EXTRA_CLANG_ARGS"] = (
        f"--target={triple}{api} --sysroot={str(llvm_prebuilt / 'sysroot').replace(os.sep, '/')}"
        f" -D__ANDROID_API__={api}"
    )

    profile = "debug" if args.debug else "release"
    profile_flag = [] if args.debug else ["--release"]
    cargo = [
        "cargo", "build", "--target", triple, "-p", "rclash-app-cpui", "--lib", *profile_flag,
        "--config", f"target.{triple}.linker='{str(target_cc).replace(os.sep, '/')}'",
    ]
    for name in PATCHES:
        path = str((VENDOR_DIR / name).resolve()).replace(os.sep, "/")
        cargo += ["--config", f"patch.crates-io.{name}.path='{path}'"]
    patch_cfg = []
    for name in PATCHES:
        path = str((VENDOR_DIR / name).resolve()).replace(os.sep, "/")
        patch_cfg += ["--config", f"patch.crates-io.{name}.path='{path}'"]
    # Isolate patched dependency resolution from the desktop Cargo.lock and target/ cache.
    cargo_target_dir = ROOT / "target-android"
    env["CARGO_TARGET_DIR"] = str(cargo_target_dir)
    lock_path = ROOT / "Cargo.lock"
    saved_lock = lock_path.read_bytes() if lock_path.is_file() else None
    try:
        subprocess.run(cargo, cwd=ROOT, env=env, check=True)
        built_so = cargo_target_dir / triple / profile / "librclash_app.so"
        if not built_so.is_file():
            raise SystemExit(f"Built library not found: {built_so}")

        jni_dir = ROOT / "packaging" / "mobile" / "android" / "app" / "build" / "rust" / args.abi
        jni_dir.mkdir(parents=True, exist_ok=True)
        import shutil
        shutil.copy2(built_so, jni_dir / "librclash_app.so")
        sysroot_arch = {"arm64-v8a": "aarch64-linux-android", "x86_64": "x86_64-linux-android"}[args.abi]
        stl = llvm_prebuilt / "sysroot" / "usr" / "lib" / sysroot_arch / "libc++_shared.so"
        if stl.is_file():
            shutil.copy2(stl, jni_dir / "libc++_shared.so")

        gradlew = str(ROOT / "packaging" / "mobile" / "android" / ("gradlew.bat" if os.name == "nt" else "gradlew"))
        task = "assembleDebug" if args.debug else "assembleRelease"
        subprocess.run(
            [gradlew, task, f"-Pcpui.abis={args.abi}", "-Pcpui.prebuiltRust=true"],
            cwd=ROOT / "packaging" / "mobile" / "android",
            env=env,
            check=True,
        )
    finally:
        if saved_lock is not None:
            lock_path.write_bytes(saved_lock)
    out_dir = ROOT / "dist" / "android"
    out_dir.mkdir(parents=True, exist_ok=True)
    sub = "debug" if args.debug else "release"
    built_apk = ROOT / "packaging" / "mobile" / "android" / "app" / "build" / "outputs" / "apk" / sub / f"app-{sub}.apk"
    dest = out_dir / f"Rclash-CPUI-android-{args.abi}-{sub}.apk"
    shutil.copy2(built_apk, dest)
    print(f"\nBuilt APK: {dest}")


if __name__ == "__main__":
    main()
