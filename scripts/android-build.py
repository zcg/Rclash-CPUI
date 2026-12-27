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

    # Build tiny .exe wrappers so concord-tsnet's build.rs (which rejects .cmd CC paths on Windows)
    # can cross-compile libconcord_tsnet.so with cgo for Android.
    if os.name == "nt" and not check_only:
        tools_dir = ROOT / "target" / "tools"
        tools_dir.mkdir(parents=True, exist_ok=True)
        for suffix, clang_name in (("aarch64", "aarch64-linux-android24-clang.cmd"), ("x86_64", "x86_64-linux-android24-clang.cmd")):
            clang_exe = str((llvm_bin / "clang.exe").resolve()).replace("\\", "/")
            go_target = "aarch64-linux-android24" if suffix == "aarch64" else "x86_64-linux-android24"
            exe_out = tools_dir / f"cc_{suffix}.exe"
            src_go = tools_dir / f"cc_{suffix}.go"
            tmpl = (ROOT / "scripts" / "cc-wrapper.go.tmpl").read_text(encoding="utf-8")
            want = tmpl.replace("__CLANG_EXE__", clang_exe).replace("__ANDROID_TARGET__", go_target)
            need = True
            if exe_out.is_file() and src_go.is_file():
                need = src_go.read_text(encoding="utf-8") != want
            if need:
                src_go.write_text(want, encoding="utf-8")
                subprocess.run(["go", "build", "-ldflags=-s -w", "-o", str(exe_out), str(src_go)], check=True, cwd=ROOT)
            # Point CC_<triple> at the wrapper only when compiling release artifacts (check skips Go build via no-op flag if desired).
            env[f"CC_{triple.replace('-', '_')}"] = str(exe_out)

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
    # Bundle libconcord_tsnet.so (lazy-loaded by Concord only when mesh.tailscale.enable=true).
    build_root = ROOT / "target" / triple / sub / "build"
    found = sorted(build_root.glob("concord-tsnet-*/out/libconcord_tsnet.so"), key=lambda p: p.stat().st_mtime) if build_root.is_dir() else []
    if found:
        shutil.copy2(found[-1], jni_dir / "libconcord_tsnet.so")
        print(f"Bundled libconcord_tsnet.so from {found[-1]}")
    else:
        print("WARNING: libconcord_tsnet.so not found in build output; Tailscale on Android will be disabled")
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
