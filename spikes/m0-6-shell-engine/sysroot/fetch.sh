#!/bin/sh
# Recreate the spike's user-local WebKitGTK 2.52.6 / GTK3 / GStreamer sysroot
# without root: download the pinned Arch packages in urls.txt (falling back to
# archive.archlinux.org), extract them under root/, and compile GSettings
# schemas (system + sysroot) into ../schemas. enter.sh overlays root/usr on /usr
# with bubblewrap. About 85 MB download, 360 MB extracted.
set -eu
H="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$H/pkgs" "$H/root"
cd "$H/pkgs"
while read -r u; do
  f=$(basename "$u"); [ -s "$f" ] && continue
  name=$(echo "$f" | sed -E 's/-[^-]+-[^-]+-(x86_64|any)\.pkg\.tar\.zst$//')
  curl -fsSL -o "$f" "$u" || curl -fsSL -o "$f" "https://archive.archlinux.org/packages/$(printf %.1s "$name")/$name/$f"
done < "$H/urls.txt"
for f in "$H"/pkgs/*.pkg.tar.zst; do
  bsdtar -xf "$f" -C "$H/root" --exclude .PKGINFO --exclude .BUILDINFO --exclude .MTREE --exclude .INSTALL
done
mkdir -p "$H/../schemas"
cp /usr/share/glib-2.0/schemas/*.xml "$H"/root/usr/share/glib-2.0/schemas/*.xml "$H/../schemas/"
glib-compile-schemas "$H/../schemas"
echo "sysroot ready: $H/root"
