# Xiaomi Redmi 4A (`xiaomi-rolex`)

Snapdragon 425 (MSM8917), 2 GB RAM, Adreno 308, 720×1280 panel. 64-bit
(aarch64). It uses the generic postmarketOS port `qcom-msm89x7`
(`linux-postmarketos-qcom-msm89x7`), started by
[lk2nd](https://github.com/msm8916-mainline/lk2nd) from the boot
partition. Cheip OS lives on `userdata`.

Status: `port`. It boots to the Cheip OS shell and touch works. Wi-Fi is
the big missing piece (see below): help is very welcome.

## Install

Cheip OS replaces MIUI: everything on the phone is erased. Back up first.
Write only to `boot` and `userdata`: never to `aboot`, `sbl1`, `rpm`,
`tz` or `modem`, which can brick the phone. Steps for the installer are in
[`install.json`](install.json). By hand:

1. Unlock the bootloader with Mi Unlock.
2. Get `lk2nd.img` for msm8952 (it covers MSM8917) from the lk2nd releases.
3. Start fastboot: with the phone off, hold Volume Down + Power.
4. Write lk2nd, start its fastboot, write Cheip OS:

   ```
   fastboot flash boot lk2nd.img
   fastboot reboot                    # hold Volume Down: the lk2nd menu
   fastboot flash userdata xiaomi-rolex.img
   fastboot reboot
   ```

Charge the battery before installing: charging does not work in Cheip OS
yet.

Back to MIUI: flash a stock MIUI fastboot ROM with Mi Flash.

## What's here

- [`device.json`](device.json): status and what works.
- [`pkg/`](pkg): the `cheip-device-xiaomi-rolex` package, installed next to
  `postmarketos-ui-cheip`:
  - `rolex-touch-dtb`: fixes the touchscreen in the device tree. The rolex
    DTB enables two touch controllers on `i2c@78b7000`, FocalTech at
    `0x38` and Goodix at `0x5d`, and both ask for GPIO 64 (reset). The
    second one fails with `pin GPIO_64 already requested` and touch is
    dead. The script turns FocalTech on as `edt,edt-ft5306` with its
    supplies (L10, L5), takes gpio64 out of its pinctrl state (the driver
    owns it through `reset-gpios`) and turns Goodix off. It runs at
    install and from a trigger after every kernel update (`/boot`,
    `/usr/share/dtbs`). Running it twice changes nothing; a DTB that does
    not recompile is never replaced.
  - `shell.env`: the panel is on the msm DRM driver, so the plain
    `linuxkms-*` backends (GPU, then CPU after two GPU failures), scale
    factor 2 (360 points wide).

## Status

Works: display, touch (FT5306-class panel), USB network.

Missing:

- **Wi-Fi** (wcn36xx, WCN3620, firmware `CNSS-PR-4-0-412-128484-1`).
  The phone associates and gets an address, but most incoming unicast
  packets are lost: 60–100% ping loss to the access point, DNS fails
  often, TCP connections stall. Broadcast traffic still comes in.
  Ruled out: two different access points and an open network, power save
  (off in NetworkManager and `iw`), MAC randomization, background scans,
  Bluetooth (soft-blocked), the chip in the DTB (`qcom,wcn3620`, same as
  the Redmi 5A), the NV file (rolex and Motorola ones), the kernel
  (7.1.3 and 6.17.8 behave the same) and the wcnss firmware (the one on
  the modem partition is identical to `firmware-xiaomi-rolex`). Wi-Fi
  works on stock Android on the same phone, and the same Cheip OS
  userspace has working Wi-Fi on a Lumia, so this looks like a wcn36xx /
  device tree problem specific to this phone. `dmesg` repeats
  `wcn36xx: ERROR SMD_EVENT (312) not supported` while connected.
- **Charging and battery**: the rolex charger is an external SMB358
  (I2C 0x57 on `i2c@7af5000`, IRQ GPIO 61) with a CW2015 fuel gauge
  (0x62), not the PMIC charger. Device tree nodes for both work in the
  porter's builds (`smb347-charger` and `cw2015_battery`) and come in a
  separate pull request.
- **Suspend**: after a long screen-off with suspend, touch does not
  answer until a restart. Without suspend it is fine.
- Not tested yet: audio, modem, camera, sensors, GPU acceleration in
  detail.

## Notes for the image build

lk2nd starts the kernel through extlinux from the boot partition inside
the image, so `pmbootstrap export` gives the `qcom-msm89x7.img` image but no
`boot.img`. The port image workflow copies `boot.img` for every device;
for rolex that step has to be skipped, and lk2nd comes from the lk2nd
releases (a shared-system change, in its own pull request).
