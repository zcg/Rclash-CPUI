"""Thin CMake wrapper used only for Android cross-builds on Windows.

boring-sys passes `-DCMAKE_C_COMPILER=<ndk>/bin/clang` (without .exe), which makes CMake on Windows
fall back to a Windows link line (-lkernel32). Drop explicit clang.cmd compiler overrides and put
CMAKE_TOOLCHAIN_FILE first so NDK's official toolchain file picks clang/clang++.exe.
"""
import os
import subprocess
import sys


def main() -> None:
    ndk = os.environ.get("ANDROID_NDK_HOME") or os.environ.get("ANDROID_NDK_ROOT") or ""
    sdk = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT") or ""
    cmake_exe = "cmake"
    if os.name == "nt" and sdk and os.path.isdir(os.path.join(sdk, "cmake")):
        versions = sorted(os.listdir(os.path.join(sdk, "cmake")))
        if versions:
            cmake_exe = os.path.join(sdk, "cmake", versions[-1], "bin", "cmake.exe")
    tcs = []
    args = []
    for a in sys.argv[1:]:
        if a.endswith("/bin/clang"):
            a += ".exe"
        elif a.endswith("/bin/clang++"):
            a += ".exe"
        if a.startswith("-DCMAKE_TOOLCHAIN_FILE="):
            tcs.append(a)
            continue
        if (a.startswith("-DCMAKE_C_COMPILER=") and a.endswith("clang.cmd")) or (
            a.startswith("-DCMAKE_CXX_COMPILER=") and a.endswith("clang++.cmd")
        ):
            continue
        args.append(a)
    cmd = [cmake_exe]
    build_only = "--build" in args or "--install" in args
    if not build_only:
        if tcs:
            cmd.append(tcs[0])
        elif ndk:
            cmd.append("-DCMAKE_TOOLCHAIN_FILE=" + os.path.join(ndk, "build", "cmake", "android.toolchain.cmake"))
    cmd.extend(args)
    sys.exit(subprocess.call(cmd))


if __name__ == "__main__":
    main()
