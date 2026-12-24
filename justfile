# Rclash-CPUI one-command build recipes
# Usage: just android-release / just android-debug / just win-release / just check

set windows-shell := ["powershell.exe", "-NoProfile", "-Command"]

export ANDROID_HOME := env("ANDROID_HOME", "D:/Dev/Android/Sdk")
export ANDROID_NDK_HOME := env("ANDROID_NDK_HOME", ANDROID_HOME + "/ndk/30.0.16248370")

python := if os() == "windows" { "python" } else { "python3" }

default:
    @just --list

# Build arm64 Android release APK with embedded Concord core -> dist/android/
android-release:
    {{python}} scripts/android-build.py arm64-v8a release

# Build arm64 Android debug APK
android-debug:
    {{python}} scripts/android-build.py arm64-v8a debug

# Build x86_64 Android emulator APK
android-x64:
    {{python}} scripts/android-build.py x86_64 release

# Build Windows release installer + zip
win-release:
    powershell -NoProfile -ExecutionPolicy Bypass -File packaging/build-windows.ps1

# Fast type-check Android target code without producing an APK
android-check:
    {{python}} scripts/android-build.py arm64-v8a check
