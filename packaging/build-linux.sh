#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="${ROOT_DIR}/dist/linux"
APP_DIR="${DIST_DIR}/Rclash-CPUI.AppDir"
DRY_RUN=false
TAR_ONLY=false
CARGO_PROFILE="release"
REBUILD_CONCORD=false

for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY_RUN=true ;;
    --tar-only) TAR_ONLY=true ;;
    --fast) CARGO_PROFILE="release-local" ;;
    --rebuild-concord) REBUILD_CONCORD=true ;;
  esac
done

echo "[Rclash Linux] Root: ${ROOT_DIR} (profile: ${CARGO_PROFILE})"
if [[ "$DRY_RUN" == "false" ]]; then
  cargo build --locked --profile "${CARGO_PROFILE}" --manifest-path "${ROOT_DIR}/Cargo.toml" \
    -p rclash-app-cpui -p rclash_script_runner -p rclash_service
fi

rm -rf "${APP_DIR}"
mkdir -p "${APP_DIR}/usr/lib/systemd/system" \
         "${APP_DIR}/usr/bin/sidecar" \
         "${APP_DIR}/usr/share/rclash/geodb" \
         "${APP_DIR}/usr/share/applications" \
         "${APP_DIR}/usr/share/icons/hicolor/512x512/apps" \
         "${APP_DIR}/usr/share/icons/hicolor/scalable/apps"

cp "${ROOT_DIR}"/LICENSE-{APACHE,MIT} "${ROOT_DIR}/assets/brand/Anton-OFL.txt" "${APP_DIR}/usr/bin/"
cp "${ROOT_DIR}/packaging/linux/rclash.desktop" "${APP_DIR}/usr/share/applications/rclash.desktop"
cp "${ROOT_DIR}/assets/brand/rclash-icon-512.png" "${APP_DIR}/usr/share/icons/hicolor/512x512/apps/rclash.png"
cp "${ROOT_DIR}/assets/brand/rclash-app-icon-light.svg" "${APP_DIR}/usr/share/icons/hicolor/scalable/apps/rclash.svg"

if [[ "$DRY_RUN" == "false" ]]; then
  cp "${ROOT_DIR}/target/${CARGO_PROFILE}/rclash-cpui" "${APP_DIR}/usr/bin/rclash-cpui"
  cp "${ROOT_DIR}/target/${CARGO_PROFILE}/rclash_script_runner" "${APP_DIR}/usr/bin/rclash_script_runner"
  cp "${ROOT_DIR}/target/${CARGO_PROFILE}/rclash_service" "${APP_DIR}/usr/bin/rclash_service"
  chmod +x "${APP_DIR}/usr/bin/rclash-cpui" \
           "${APP_DIR}/usr/bin/rclash_script_runner" \
           "${APP_DIR}/usr/bin/rclash_service"
  "${APP_DIR}/usr/bin/rclash_service" --print-install-unit --unit-binary /usr/lib/rclash/rclash_service > "${APP_DIR}/usr/lib/systemd/system/rclash-service.service"
  ln -s ../share/rclash/geodb "${APP_DIR}/usr/bin/geodb"
fi

if [[ "$DRY_RUN" == "false" ]]; then
  if [[ "$REBUILD_CONCORD" == "true" ]]; then
    python3 "${ROOT_DIR}/scripts/release-core.py" --rebuild "${APP_DIR}/usr/bin/sidecar"
  else
    python3 "${ROOT_DIR}/scripts/release-core.py" "${APP_DIR}/usr/bin/sidecar"
  fi
fi

GEODB_SRC="${RCLASH_GEODB_DIR:-${ROOT_DIR}/assets/geodb}"
if [[ -d "${GEODB_SRC}" ]]; then
  for f in Country.mmdb geoip.dat geosite.dat ASN.mmdb; do
    if [[ -f "${GEODB_SRC}/${f}" && -s "${GEODB_SRC}/${f}" ]]; then
      cp "${GEODB_SRC}/${f}" "${APP_DIR}/usr/share/rclash/geodb/${f}"
    fi
  done
fi

if [[ "$DRY_RUN" == "false" ]]; then
  for file in rclash-cpui rclash_service rclash_script_runner sidecar/concord; do
    test -x "$APP_DIR/usr/bin/$file"
  done
  for file in Concord-LICENSE Concord-THIRD_PARTY_NOTICES.md Anton-OFL.txt LICENSE-MIT LICENSE-APACHE; do
    test -s "$APP_DIR/usr/bin/$file"
  done
  test -d "$APP_DIR/usr/bin/geodb"
  tar -C "${DIST_DIR}" -czf "${DIST_DIR}/Rclash-CPUI-linux-x86_64.tar.gz" "Rclash-CPUI.AppDir"
fi

if [[ "$DRY_RUN" == "false" && "$TAR_ONLY" == "false" ]]; then
  if ! command -v dpkg-shlibdeps >/dev/null || ! command -v dpkg-deb >/dev/null; then
    echo "Install dpkg-dev to build the DEB, or use --tar-only." >&2
    exit 1
  fi
  DEB_DIR="$(mktemp -d "${DIST_DIR}/deb.XXXXXXXX")"
  trap 'rm -rf "$DEB_DIR"' EXIT
  cd "$DEB_DIR"
  mkdir -p debian pkg/DEBIAN pkg/usr/bin pkg/usr/lib/rclash
  # Keep helpers and the sidecar next to the real executable, off the global PATH.
  cp -a "${APP_DIR}/usr/bin/." pkg/usr/lib/rclash/
  cp -a "${APP_DIR}/usr/share" pkg/usr/
  ln -s ../lib/rclash/rclash-cpui pkg/usr/bin/rclash-cpui
  cp -a "$APP_DIR/usr/lib/systemd" pkg/usr/lib/
  ln -sfn ../../share/rclash/geodb pkg/usr/lib/rclash/geodb

  # Resolve versioned dependencies from all shipped executables on the build host.
  cat > debian/control <<'EOF'
Source: rclash

Package: rclash
Architecture: amd64
Section: net
Priority: optional
Maintainer: Rclash <2716190547@users.noreply.github.com>
Description: Desktop proxy client built with Rust and CPUI
EOF
  deps="$(dpkg-shlibdeps -O pkg/usr/lib/rclash/rclash_* pkg/usr/lib/rclash/sidecar/concord)"
  version="$("${ROOT_DIR}/scripts/version.sh")"
  deb_version="${version//-/\~}"
  {
    sed -n '/^Package:/,$p' debian/control
    echo "Version: $deb_version"
    echo "Depends: ${deps#shlibs:Depends=}, libvulkan1"
  } > pkg/DEBIAN/control
  deb="$DIST_DIR/Rclash-CPUI-linux-x86_64.deb"
  dpkg-deb --root-owner-group -Zxz --build pkg "$deb"
  dpkg-deb -x "$deb" extracted
  test -x extracted/usr/bin/rclash-cpui
  test -d extracted/usr/lib/rclash/geodb
  test -x extracted/usr/lib/rclash/sidecar/concord
  test -x extracted/usr/lib/rclash/rclash_service
  test -x extracted/usr/lib/rclash/rclash_script_runner
  grep -q '^ExecStart=/usr/lib/rclash/rclash_service --socket ' extracted/usr/lib/systemd/system/rclash-service.service
fi

echo "[Rclash Linux] Staged bundle at ${APP_DIR}"
