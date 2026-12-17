#!/bin/sh
# A kernel update writes a fresh DTB: fix the touchscreen nodes again.
/usr/libexec/cheip/rolex-touch-dtb || true
exit 0
