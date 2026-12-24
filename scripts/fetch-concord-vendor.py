"""Downloads the vendored crates that Concord's Android engine patches from Concord's pinned source archive.

Concord patches crates.io crates (tokio, tun-rs, rustls, ...) for its protocol stack and links them with
`[patch.crates-io]` inside its own workspace. Cargo ignores `[patch]` in dependencies, so building
`concord-android` as a dependency of our app requires applying the same patches in our build.
The vendor tree is downloaded to `.cache/concord-vendor/` (gitignored) and verified by archive SHA-256.
"""
from __future__ import annotations

from pathlib import Path, PurePosixPath
import hashlib
import io
import shutil
import tarfile
import urllib.request

REV = "0b9ec3d6200428f03647bda4de7a534878021aa7"
SHA256 = "09951474e403302178395fd6cafa2e6c24c1f02f91f4025c2f5495aff3fe7466"
ROOT = Path(__file__).resolve().parents[1]
DEST = ROOT / ".cache" / "concord-vendor"
PATCHES = (
    "cpufeatures",
    "gotatun",
    "h3",
    "h3-quinn",
    "boring",
    "h2",
    "tun-rs",
    "quinn",
    "quinn-proto",
    "shadowsocks",
    "mio",
    "tokio",
    "rustls",
)


def main() -> None:
    if all((DEST / "vendor" / name / "Cargo.toml").is_file() for name in PATCHES):
        return
    url = f"https://codeload.github.com/concord-net/concord/tar.gz/{REV}"
    data = urllib.request.urlopen(url, timeout=120).read()
    if hashlib.sha256(data).hexdigest() != SHA256:
        raise SystemExit("Concord source archive SHA-256 mismatch")
    vendor_dest = DEST / "vendor"
    vendor_dest.mkdir(parents=True, exist_ok=True)
    wanted = {f"{name}/" for name in PATCHES}
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as tf:
        for member in tf.getmembers():
            parts = PurePosixPath(member.name).parts
            if len(parts) < 3 or parts[0] != f"concord-{REV}" or parts[1] != "vendor":
                continue
            rel = PurePosixPath(*parts[2:])
            if not member.isfile():
                continue
            rel_str = str(rel)
            if not any(rel_str.startswith(prefix) for prefix in wanted):
                continue
            if ".." in rel.parts or rel.is_absolute():
                raise SystemExit(f"Unsafe archive member: {member.name}")
            target = DEST / "vendor" / Path(*rel.parts)
            target.parent.mkdir(parents=True, exist_ok=True)
            src = tf.extractfile(member)
            if src is None:
                continue
            with src, open(target, "wb") as out:
                shutil.copyfileobj(src, out)
    print(f"[fetch-concord-vendor] Patched crates ready in {vendor_dest}")


if __name__ == "__main__":
    main()
