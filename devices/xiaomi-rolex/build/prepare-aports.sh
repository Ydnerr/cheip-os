#!/bin/sh
# The kernel of the Redmi 4A's image: postmarketOS's own package with the
# patches of ../kernel, one pkgrel up so that pmbootstrap builds it instead of
# taking the one of the mirror.
#   prepare-aports.sh <pmaports-dir> <repo-dir>
# Not needed any more once that package has them: Wi-Fi is pmaports #5127, the
# sound fix is in Linux 7.3, the rear camera's driver is ours
set -eu
K=$(dirname "$(find "$1" -path '*/linux-postmarketos-qcom-msm89x7/APKBUILD')")
cp "$2"/devices/xiaomi-rolex/kernel/*.patch "$K/"
python3 - "$K/APKBUILD" "$2"/devices/xiaomi-rolex/kernel/*.patch <<'PY'
import glob, hashlib, os, re, sys
a, patches = sys.argv[1], sys.argv[2:]
s = open(a).read()
digest = lambda f: hashlib.sha512(open(f, "rb").read()).hexdigest()
# The rear camera: its sensor (0003) and its lens motor. Without either the
# kernel gives no camera at all, it waits for both
config, = glob.glob(os.path.join(os.path.dirname(a), "config-*.aarch64"))
before = digest(config)
with open(config, "a") as f:
    f.write("CONFIG_VIDEO_OV13850=m\nCONFIG_VIDEO_DW9714=m\n")
s, n = re.subn(before, digest(config), s)
if n != 1:
    sys.exit(f"{a} looks different now: no checksum of {config}")
for p in patches:
    name = os.path.basename(p)
    s, n = re.subn(r'^source="', f'source="\n\t{name}\n\t', s, count=1, flags=re.M)
    s, m = re.subn(r'^sha512sums="\n', f'sha512sums="\n{digest(p)}  {name}\n', s, count=1, flags=re.M)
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
