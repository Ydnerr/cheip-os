#!/bin/sh
# A kernel update writes a fresh DTB: fix the touchscreen and add the charger again.
/usr/libexec/cheip/rolex-touch-dtb || true
/usr/libexec/cheip/rolex-charger-dtb || true
exit 0
