#!/usr/bin/env python3
"""One-command Android build helper for `just android-release` / `just android-debug`."""
from __future__ import annotations

import json as _json
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]


def json_str(v: str) -> str:
    return _json.dumps(v)


def main() -> None:
    abi = sys.argv[1] if len(sys.argv) > 1 else "arm64-v8a"
    profile = sys.argv[2] if len(sys.argv) > 2 else "release"
    check_only = profile == "check"
    debug = profile in ("debug", "check")

    sdk = Path(os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT") or "D:/Dev/Android/Sdk")
    ndk = Path(os.environ.get("ANDROID_NDK_HOME") or sdk / "ndk" / "30.0.16248370")
    llvm_prebuilt = sorted((ndk / "toolchains" / "llvm" / "prebuilt").iterdir())[0]
    llvm_bin = llvm_prebuilt / "bin"
    ext = ".cmd" if os.name == "nt" else ""

    cmake_bin = Path("cmake")
    cmake_root = sdk / "cmake"
    if cmake_root.is_dir():
        versions = sorted(p.name for p in cmake_root.iterdir() if p.is_dir())
        if versions:
            cmake_bin = cmake_root / versions[-1] / "bin" / ("cmake.exe" if os.name == "nt" else "cmake")
    ninja_bin = cmake_bin.parent / ("ninja.exe" if os.name == "nt" else "ninja")

    if os.name == "nt":
        py = sys.executable.replace(os.sep, "/")
        wrapper = ROOT / "target" / "cmake-android.bat"
        wrapper.parent.mkdir(parents=True, exist_ok=True)
        script_path = (ROOT / "scripts" / "cmake-android.py").as_posix()
        q = chr(34)
        crlf = chr(13) + chr(10)
        wrapper.write_text("@echo off" + crlf + q + py + q + " " + q + script_path + q + " %*" + crlf + "exit /b %ERRORLEVEL%" + crlf, encoding="utf-8")
        cmake_env = str(wrapper)
    else:
        cmake_env = str(cmake_bin)

    triple = {"arm64-v8a": "aarch64-linux-android", "x86_64": "x86_64-linux-android"}[abi]
    api = 26
    cc = llvm_bin / (f"{triple}{api}-clang" + ext)
    cxx = llvm_bin / (f"{triple}{api}-clang++" + ext)

    env = os.environ.copy()
    for k in list(env):
        if k.upper() in {"C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH", "CPATH", "CMAKE_PREFIX_PATH", "OPENSSL_INCLUDE_DIR", "OPENSSL_DIR", "CC", "CXX", "CFLAGS", "CXXFLAGS"}:
            env.pop(k, None)
    env["PATH"] = str(cmake_bin.parent) + os.pathsep + env["PATH"]
    env["ANDROID_HOME"] = str(sdk)
    env["ANDROID_NDK_HOME"] = str(ndk)
    env["ANDROID_NDK_ROOT"] = str(ndk)
    env["CMAKE"] = cmake_env
    env["CMAKE_GENERATOR"] = "Ninja"
    env["CMAKE_MAKE_PROGRAM"] = str(ninja_bin)
    env["LIBCLANG_PATH"] = str(llvm_bin)
    env["CLANG_PATH"] = str(llvm_bin / ("clang.exe" if os.name == "nt" else "clang"))
    env["TARGET_CC"] = str(cc)
    env["TARGET_CXX"] = str(cxx)
    env["BINDGEN_EXTRA_CLANG_ARGS"] = f"--target={triple}{api} --sysroot={llvm_prebuilt.as_posix()}/sysroot"

    # Build libconcord_tsnet.so directly with the Go toolchain (outside Cargo's target dir so
    # C dependencies like boring-sys / ring never see CC_* overrides and keep incremental cache).
    goos_arch = {"arm64-v8a": ("android", "arm64"), "x86_64": ("android", "amd64")}[abi]
    cache_lib_dir = ROOT / ".cache" / "tsnet-android" / abi
    cache_lib = cache_lib_dir / "libconcord_tsnet.so"
    clang_exe = (llvm_bin / "clang.exe").resolve().as_posix()
    go_env = env.copy()
    go_env["CGO_ENABLED"] = "1"
    go_env["GOOS"], go_env["GOARCH"] = goos_arch
    go_env["CC"] = f"{clang_exe} --target={triple}{api}"
    go_env["PATH"] = str(llvm_bin) + os.pathsep + go_env.get("PATH", "")
    # Locate concord go source dir from the cargo git checkout used by concord-android.
    concord_rev = "fcd534e14290150415c52bff02509ad330499105"
    cargo_git = Path(os.environ.get("CARGO_HOME", "D:/Rust/cargo")) / "git" / "checkouts"
    go_src = None
    if cargo_git.is_dir():
        for ck in cargo_git.glob("concord-*/fcd534e/crates/tsnet/go"):
            if (ck / "main.go").is_file():
                go_src = ck
                break
    need_go = not cache_lib.is_file()
    if not need_go and go_src is not None:
        # Rebuild only when Go sources are newer than cached library.
        newest_src = max((p.stat().st_mtime for p in go_src.rglob("*.go")), default=0.0)
        need_go = newest_src > cache_lib.stat().st_mtime
    if go_src is not None and need_go:
        cache_lib_dir.mkdir(parents=True, exist_ok=True)
        tags = " ".join((go_src / "omit-tags.txt").read_text(encoding="utf-8").split())
        subprocess.run([
            "go", "build", "-buildmode=c-shared", "-trimpath", "-buildvcs=false",
            "-tags", tags, "-ldflags=-s -w -buildid=", "-o", str(cache_lib), ".",
        ], cwd=go_src, env=go_env, check=True)
    elif not cache_lib.is_file():
        print("WARNING: could not locate concord tsnet go sources to build libconcord_tsnet.so")

    flag = [] if debug else ["--release"]
    verb = "check" if check_only else "build"
    if check_only:
        env["CC_aarch64_linux_android"] = str(cc)
        env["CXX_aarch64_linux_android"] = str(cxx)
        env["CC_x86_64_linux_android"] = str(cc)
        env["CXX_x86_64_linux_android"] = str(cxx)
    subprocess.run(
        [
            "cargo", verb, "--target", triple, "-p", "rclash-app-cpui", "--lib", *flag,
            "--config", f"target.{triple}.linker='{cc.as_posix()}'",
        ],
        cwd=ROOT,
        env=env,
        check=True,
    )

    if check_only:
        print("Android cargo check passed")
        return

    sub = "debug" if debug else "release"
    built_so = ROOT / "target" / triple / sub / "librclash_app.so"
    jni_dir = ROOT / "packaging" / "mobile" / "android" / "app" / "build" / "rust" / abi
    jni_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(built_so, jni_dir / "librclash_app.so")
    if cache_lib.is_file():
        shutil.copy2(cache_lib, jni_dir / "libconcord_tsnet.so")
        print(f"Bundled libconcord_tsnet.so ({cache_lib.stat().st_size} bytes) into {jni_dir}")
    stl = llvm_prebuilt / "sysroot" / "usr" / "lib" / triple / "libc++_shared.so"
    if stl.is_file():
        shutil.copy2(stl, jni_dir / "libc++_shared.so")

    gradlew = ROOT / "packaging" / "mobile" / "android" / ("gradlew.bat" if os.name == "nt" else "gradlew")
    task = "assembleDebug" if debug else "assembleRelease"
    subprocess.run(
        [str(gradlew), task, f"-Pcpui.abis={abi}", "-Pcpui.prebuiltRust=true"],
        cwd=ROOT / "packaging" / "mobile" / "android",
        check=True,
    )
    out_dir = ROOT / "dist" / "android"
    out_dir.mkdir(parents=True, exist_ok=True)
    dest = out_dir / f"Rclash-CPUI-android-{abi}-{sub}.apk"
    shutil.copy2(ROOT / "packaging" / "mobile" / "android" / "app" / "build" / "outputs" / "apk" / sub / f"app-{sub}.apk", dest)
    print("Built APK:", dest)


if __name__ == "__main__":
    main()
