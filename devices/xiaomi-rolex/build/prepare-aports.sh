#!/bin/sh
# The kernel of the Redmi 4A's image: postmarketOS's own package with the
# patches of ../kernel, one pkgrel up so that pmbootstrap builds it instead of
# taking the one of the mirror.
#   prepare-aports.sh <pmaports-dir> <repo-dir>
# Not needed any more once that package has the Wi-Fi fix (pmaports #5127)
set -eu
K=$(dirname "$(find "$1" -path '*/linux-postmarketos-qcom-msm89x7/APKBUILD')")
cp "$2"/devices/xiaomi-rolex/kernel/*.patch "$K/"
python3 - "$K/APKBUILD" "$2"/devices/xiaomi-rolex/kernel/*.patch <<'PY'
import hashlib, os, re, sys
a, patches = sys.argv[1], sys.argv[2:]
s = open(a).read()
for p in patches:
    name, digest = os.path.basename(p), hashlib.sha512(open(p, "rb").read()).hexdigest()
    s, n = re.subn(r'^source="', f'source="\n\t{name}\n\t', s, count=1, flags=re.M)
    s, m = re.subn(r'^sha512sums="\n', f'sha512sums="\n{digest}  {name}\n', s, count=1, flags=re.M)
    if (n, m) != (1, 1):
        sys.exit(f"{a} looks different now: no source= or no sha512sums=")
s = re.sub(r"^pkgrel=(\d+)", lambda r: f"pkgrel={int(r[1]) + 1}", s, count=1, flags=re.M)
open(a, "w").write(s)
PY
# The post-install of soc-qcom-modem-openrc 17-r0 enables services that do not
# exist and stops the whole install. That package comes in by itself
# (install_if), so pmbootstrap has to be told to build the mended one
P=$(find "$1" -name soc-qcom-modem-openrc.post-install)
if [ -n "$P" ] && ! grep -q '^exit 0$' "$P"; then
	A=$(dirname "$P")/APKBUILD
	echo 'exit 0' >> "$P"
	sed -i "s/^pkgrel=.*/pkgrel=$(($(sed -n 's/^pkgrel=//p' "$A") + 1))/" "$A"
	pmbootstrap checksum soc-qcom
	pmbootstrap build --arch aarch64 soc-qcom
fi
# GitHub often refuses the kernel's archive ("too many requests"). Git gives
# the same file, byte for byte; the sum in the recipe has the last word
src=$(cd "$K" && bash -c 'CARCH=aarch64; . ./APKBUILD > /dev/null 2>&1; printf "%s\n" $source' | grep 'github.com/.*/archive/')
url=${src#*::}; name=${src%%::*}; [ "$name" != "$src" ] || name=${src##*/}
repo=${url%%/archive/*}; tag=${url##*/}; tag=${tag%.tar.gz}
git init -q --bare /tmp/kernel.git
git -C /tmp/kernel.git fetch -q --depth 1 "$repo.git" "$tag"
D=$(pmbootstrap config work)/cache_distfiles
sudo mkdir -p "$D"
git -C /tmp/kernel.git archive --format=tar --prefix="${repo##*/}-${tag#v}/" FETCH_HEAD | gzip -cn | sudo tee "$D/$name" > /dev/null
