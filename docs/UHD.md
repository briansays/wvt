# Use a USRP with wvt

This guide tells you how to connect an Ettus Research / NI USRP to wvt on macOS, Linux and Windows.
wvt controls a USRP through UHD, the USRP Hardware Driver. Most problems come from one of three
things: the UHD version, the FPGA image, or the network settings.

If you already have an error message, go to [Troubleshooting](#troubleshooting).

:::{note}
**What was tested.** The X310 steps were tested on macOS (Apple silicon) with UHD 4.11.0 and an X310
with two UBX-160 daughterboards, on 10 GbE, for receive only. The recordings were 1 to 2 seconds
long, at rates up to 200 MS/s. The Linux, Windows, N3xx and X4xx steps come from the UHD manual and
from the usual tools of each system. They were not tested for this guide.
:::

## Overview

Do these steps in this sequence:

1. [Install UHD](#step-1-install-uhd) and a wvt that has the USRP backend.
2. [Get the FPGA images](#step-2-get-the-fpga-images) for that UHD version.
3. Connect the USRP: [USB](#step-3a-connect-a-usb-usrp) or
   [network](#step-3b-connect-a-network-usrp).
4. [Check the USRP with the UHD tools](#step-4-check-the-usrp-with-the-uhd-tools). If the FPGA image
   is wrong, [update it](#update-the-fpga-image-of-a-network-usrp).
5. [Stream in wvt](#step-5-stream-in-wvt).

Do not go to step 5 until `uhd_usrp_probe` completes without an error. wvt uses the same library, so
it cannot open a USRP that `uhd_usrp_probe` cannot open.

### Which USRP do you have?

| USRP | Connection | Where the FPGA image is |
|---|---|---|
| B200, B210, B200mini, B205mini | USB 3 | On the computer. UHD loads it each time it opens the USRP |
| X300, X310 | 1 GbE or 10 GbE | In the flash memory of the USRP. You write it with `uhd_image_loader` |
| N300, N310, N320, N321 | 1 GbE or 10 GbE | On the USRP, which runs its own Linux |
| X410 | 10 GbE or 100 GbE | On the USRP, which runs its own Linux |

### The version rule

The FPGA image must agree with the UHD version that wvt uses. For the X300 and X310:

| UHD on the computer | RFNoC protocol | FPGA compatibility number |
|---|---|---|
| 4.0 to 4.2 | 1.0 | 38 |
| 4.3 to 4.10 | 1.0 | 39 |
| 4.11 | 2.0 | 39 |

Both values must agree. Thus:

- An image from UHD 4.3 to 4.10 does not work with UHD 4.11, and the opposite is also true.
- If two computers share one X310, use the same UHD version on both. For example, Ubuntu 24.04 has
  UHD 4.6, and Homebrew had UHD 4.11 in December 2026. These two cannot share one image.
- After each UHD update, download the images again. A network USRP can also need a new image in its
  flash memory. A package manager can update UHD without a warning about this.

## Step 1: Install UHD

### macOS

```sh
brew install uhd
uhd_config_info --version
```

On Apple silicon, use the ARM Homebrew (`/opt/homebrew`).

Homebrew does not always put `uhd_images_downloader` in the `PATH`. If the command is not found, use
its full path:

```sh
python3 "$(brew --prefix uhd)/lib/uhd/utils/uhd_images_downloader.py" --help
```

The released `wvt.app` contains its own copy of UHD. Its version can be different from the Homebrew
version. UHD prints its version when wvt opens a USRP, so
[start wvt from a terminal](#step-5-stream-in-wvt) to see it. The FPGA image must agree with *that*
version.

### Linux

| Distribution | Command |
|---|---|
| Debian, Ubuntu | `sudo apt install libuhd-dev uhd-host` |
| Fedora | `sudo dnf install uhd-devel uhd` |
| Arch | `sudo pacman -S libuhd` |

Then type `uhd_config_info --version`.

### Windows

1. Download the UHD installer from <https://files.ettus.com/binaries/uhd/latest_release>. Select the
   64-bit installer for your Visual Studio version.
2. Run the installer. The default folder is `C:\Program Files\UHD`. From UHD 4.9, the installer also
   installs the USB drivers.
3. Install the Microsoft Visual C++ Redistributable, if Windows does not have it.
4. Install Python 3, which the image downloader needs.
5. Open a new PowerShell window, and check the version:

   ```powershell
   & "C:\Program Files\UHD\bin\uhd_config_info.exe" --version
   ```

The other PowerShell examples in this guide use short names such as `uhd_find_devices`. To use them,
add the folder to the `PATH` of the window:

```powershell
$env:Path += ";C:\Program Files\UHD\bin"
```

### Build wvt with the USRP backend

If you build wvt from the source, install UHD first.

macOS and Linux:

```sh
scripts/build.sh --with-uhd
```

Windows, in **Developer PowerShell for VS 2022**:

```powershell
scripts\build.ps1 -WithUhd -UhdDir "C:\Program Files\UHD"
```

The output must have this line:

```text
wvt: UHD support enabled (UHD <version>)
```

After a UHD update, build wvt again. For the other build options, refer to the
[user manual](MANUAL.md#wvt_with_uhd).

## Step 2: Get the FPGA images

The downloader gets the images that agree with its own UHD version. Use the downloader of the UHD
that wvt uses.

**macOS** (this folder also works for a wvt that you start from Finder):

```sh
IMAGES="$HOME/Library/Application Support/wvt/uhd_images"
mkdir -p "$IMAGES"
python3 "$(brew --prefix uhd)/lib/uhd/utils/uhd_images_downloader.py" -t "b2xx|x3xx" -i "$IMAGES"
export UHD_IMAGES_DIR="$IMAGES"
```

**Linux:**

```sh
sudo uhd_images_downloader
```

**Windows**, in PowerShell as administrator:

```powershell
python "C:\Program Files\UHD\lib\uhd\utils\uhd_images_downloader.py"
```

`-t` selects the image sets, and `-i` selects the folder. Without `-t`, the downloader gets the
images of all USRPs, which is a large download.

### Check for an old image folder

:::{warning}
If `UHD_IMAGES_DIR` points to a folder from an earlier UHD version, UHD uses those old images. It can
then write an old image to your USRP, and the update appears to do nothing.
:::

See if the variable is set:

```sh
echo "$UHD_IMAGES_DIR"                    # macOS, Linux
```

```powershell
$env:UHD_IMAGES_DIR                       # Windows
```

If it is set, look at `inventory.json` in that folder. The `repo_hash` of your USRP must be the same
as the hash that the downloader shows for that USRP:

```sh
python3 -m json.tool "$UHD_IMAGES_DIR/inventory.json" | grep -A1 x310_fpga
uhd_images_downloader -l | grep x310
```

If they are different, download the images again, or remove the variable from your shell profile
(for example `~/.zshrc` or `~/.bashrc`).

## Step 3a: Connect a USB USRP

Connect the USRP to a USB 3 port, with a USB 3 cable. Do not use a hub. Rates above approximately
8 MS/s need USB 3.

- **macOS:** no driver is necessary.
- **Linux:** a udev rule lets UHD work without root. On Debian and Ubuntu, `uhd-host` installs it. If
  UHD finds the USRP only as root, install the rule, then connect the USRP again. The path of the
  file depends on the distribution:

  ```sh
  sudo cp "$(find /usr -name uhd-usrp.rules 2>/dev/null | head -n 1)" /etc/udev/rules.d/
  sudo udevadm control --reload-rules
  sudo udevadm trigger
  ```

- **Windows:** if **Device Manager** shows an unknown device, right-click it and select **Update
  driver**. Then select the folder `C:\Program Files\UHD\share\uhd\usbdriver`.

Go to [step 4](#step-4-check-the-usrp-with-the-uhd-tools).

## Step 3b: Connect a network USRP

Connect the USRP directly to the computer. A switch between them must support the link speed and, for
high rates, jumbo frames.

### Find the address of the USRP

These are the factory addresses of the X300 and X310. The image type sets the speed of port 0:

| Port | Image type | Speed | USRP address | Set the computer to |
|---|---|---|---|---|
| SFP+ port 0 | HG | 1 GbE | `192.168.10.2` | `192.168.10.1` |
| SFP+ port 0 | XG | 10 GbE | `192.168.30.2` | `192.168.30.1` |
| SFP+ port 1 | HG or XG | 10 GbE | `192.168.40.2` | `192.168.40.1` |

For the N3xx, the SFP+ ports use `192.168.10.2` and `192.168.20.2`. For the X410, the first QSFP28
port uses `192.168.10.2`. An earlier user can have changed the address of any USRP.

The examples below use an X310 at `192.168.40.2`. Use your own addresses.

### Set the address and the MTU of the computer

Follow these rules:

- Use the subnet mask `255.255.255.0`. The USRP uses this mask from the factory. With a wider mask
  such as `255.255.0.0`, the search for devices can fail, because the computer broadcasts to a
  different address. A wide mask can also overlap your Wi-Fi network.
- Give each network interface its own subnet.
- Do not set a gateway on the USRP interface.
- Set the MTU to 9000 for 10 GbE, or 1500 for 1 GbE.

#### macOS

1. Open **System Settings > Network**, select the Ethernet adapter, and click **Details**.
2. In **TCP/IP**, set **Configure IPv4** to **Manually**. Type the IP address `192.168.40.1` and the
   subnet mask `255.255.255.0`. Keep **Router** empty.
3. In **Hardware**, set **Configure** to **Manually** and **MTU** to **Jumbo (9000)**.

To set the MTU in a terminal, find the name of the interface, then set it:

```sh
networksetup -listallhardwareports
sudo networksetup -setMTU en12 9000       # use the name of your interface
```

The link stops for some seconds after you change the MTU. Wait until `ifconfig en12` shows
`status: active`.

#### Linux

To set the address until the next restart:

```sh
ip -br link                               # find the interface name
sudo ip addr add 192.168.40.1/24 dev enp1s0f0
sudo ip link set enp1s0f0 mtu 9000 up
```

To keep the settings with NetworkManager:

```sh
sudo nmcli connection add type ethernet ifname enp1s0f0 con-name usrp \
    ipv4.method manual ipv4.addresses 192.168.40.1/24 ipv6.method disabled \
    802-3-ethernet.mtu 9000
sudo nmcli connection up usrp
```

Then make the network buffers of the kernel larger:

```sh
printf 'net.core.rmem_max=33554432\nnet.core.wmem_max=33554432\n' | \
    sudo tee /etc/sysctl.d/90-uhd.conf
sudo sysctl --system
```

If the firewall blocks the USRP, trust the interface. For example:

```sh
sudo ufw allow in on enp1s0f0                                      # Ubuntu
sudo firewall-cmd --permanent --zone=trusted --add-interface=enp1s0f0 && \
    sudo firewall-cmd --reload                                     # Fedora
```

:::{note}
The UHD manual recommends that NetworkManager does not control the USRP interface, because it can
disconnect the interface at any time. This is most important while you write an FPGA image. To
release the interface, type `sudo nmcli device set enp1s0f0 managed no`, and set the address with
`ip`.
:::

#### Windows

Do these steps in PowerShell as administrator:

1. Find the name of the adapter, then set the address:

   ```powershell
   Get-NetAdapter
   New-NetIPAddress -InterfaceAlias "Ethernet 2" -IPAddress 192.168.40.1 -PrefixLength 24
   ```

2. For 10 GbE, set jumbo frames. The permitted values depend on the adapter. `9014` is usual:

   ```powershell
   Get-NetAdapterAdvancedProperty -Name "Ethernet 2" -RegistryKeyword "*JumboPacket"
   Set-NetAdapterAdvancedProperty -Name "Ethernet 2" -RegistryKeyword "*JumboPacket" -RegistryValue 9014
   ```

3. Let UHD send large packets quickly. Open this file, then restart Windows:

   ```text
   C:\Program Files\UHD\share\uhd\FastSendDatagramThreshold.reg
   ```

4. Set the power mode to **Best performance** in **Settings > System > Power**.
5. When Windows Defender Firewall asks about wvt or a UHD tool, allow it on the network of the USRP.
   Windows often sets a direct connection to **Public**. To add a rule for wvt:

   ```powershell
   New-NetFirewallRule -DisplayName "wvt USRP" -Direction Inbound -Action Allow `
       -Program "C:\path\to\wvt.exe" -RemoteAddress 192.168.40.0/24
   ```

### Test the network

First test the connection, then test the jumbo frames:

| System | Connection | Jumbo frames |
|---|---|---|
| macOS | `ping -c 3 192.168.40.2` | `ping -D -s 7972 -c 3 192.168.40.2` |
| Linux | `ping -c 3 192.168.40.2` | `ping -M do -s 7972 -c 3 192.168.40.2` |
| Windows | `ping 192.168.40.2` | `ping -f -l 7972 192.168.40.2` |

If only the small packets work, the MTU is not correct on the computer or on the switch.

On macOS, do not use a size above 8184. `ping` then shows `Message too long`, also when the MTU is
correct. This is a limit of `ping`, not of the network.

## Step 4: Check the USRP with the UHD tools

1. Find the USRP:

   ```sh
   uhd_find_devices
   ```

   If it does not find a network USRP, give the address:

   ```sh
   uhd_find_devices --args "addr=192.168.40.2"
   ```

   If this works only with the address, wvt can stream with the address in **Args**, but the
   USRP does not show in its device list. Examine the subnet mask and the firewall.

2. Open the USRP:

   ```sh
   uhd_usrp_probe --args "addr=192.168.40.2"      # network
   uhd_usrp_probe --args "serial=31A2B3C"         # USB
   ```

3. Read the result:

   - It must end with the list of daughterboards and antennas, without an `ERROR` line.
   - For a network USRP, `Maximum frame size` must be `8000 bytes` with jumbo frames, or
     `1472 bytes` with an MTU of 1500.
   - If it shows a *protocol mismatch* or a *compatibility number mismatch*, update the FPGA image.

## Update the FPGA image of a network USRP

Do this only if `uhd_usrp_probe` shows a mismatch. A USB USRP does not need it: for a B2xx,
[download the images](#step-2-get-the-fpga-images) again.

:::{warning}
Do not disconnect the power or the network while the image is written. An X300 or X310 with a damaged
image does not start on the network. You must then recover it through its front USB JTAG port, as the
UHD manual tells you.
:::

### X300 and X310

1. Close wvt and all other programs that use the USRP.
2. Read the image type. The `fpga:` line of `uhd_find_devices` shows `HG` or `XG`. Use the same type,
   because a different type can change the speed and the address of port 0.
3. Make sure that the image is from the correct UHD version. Refer to
   [Check for an old image folder](#check-for-an-old-image-folder).
4. Write the image. Give the full path, so that you know which file is written:

   ```sh
   uhd_image_loader --args "type=x300,addr=192.168.40.2,verify,configure" --no-fw \
       --fpga-path "$UHD_IMAGES_DIR/usrp_x310_fpga_HG.bit"
   ```

   On Linux, the images are usually in `/usr/share/uhd/images`. On Windows, they are in
   `C:\Program Files\UHD\share\uhd\images`, and the command must be on one line. For an X300, use the
   `usrp_x300_...` file.

   `verify` makes the USRP check the data that it receives. `configure` starts the new image without
   a power cycle. These two options work only through Ethernet.

5. Wait for the message `Saving image onto device...successful`. This can take several minutes.
6. Type `uhd_usrp_probe` again. The `FPGA git hash` must be the new one. If it is not, set the USRP
   to off and on again. The loader tells you to do this also when `configure` already started the
   new image.

To go back to an earlier UHD version, write the image of that version in the same way.

### N3xx and X410

These USRPs run their own Linux. The software on the USRP must also agree with the UHD version.

1. To update only the FPGA image, download the images, then type:

   ```sh
   uhd_image_loader --args "type=n3xx,addr=192.168.10.2"                 # N3xx
   uhd_image_loader --args "type=x4xx,addr=192.168.10.2,fpga=X4_200"     # X410
   ```

2. If UHD then shows an MPM version or compatibility error, update the file system of the USRP with
   Mender. Refer to the N3xx or X4xx page of the [UHD manual](https://files.ettus.com/manual/).

## Step 5: Stream in wvt

Connect an antenna before you start. To prevent damage, do not put more than −15 dBm into a receive
port. This is the limit in the UHD manual for the B200 family. For other USRPs, read the data sheet.

### In the window

1. Set **Source** to **Device**, and wait for the scan. To scan again, click **Rescan**.
2. Select the USRP. If it is not in the list, type `addr=192.168.40.2` in **Args** and press Enter.
3. Set the center frequency, the sample rate and the gain.
4. Click the ⚙ button and select the channel and the antenna.
5. Click **Start**.

### On the command line

Show the devices that wvt finds:

```sh
wvt --list-devices
```

Start with a low rate:

```sh
wvt --device uhd -c 100M -r 2M --gain 30                                   # the first USRP
wvt --device uhd:serial=31A2B3C -c 915M -r 10M --gain 40                   # a USB USRP
wvt --device uhd:addr=192.168.40.2,force_mtu=8000 -c 2437M -r 10M --gain 30 --antenna RX2
```

This test records for 2 seconds without a window:

```sh
wvt --device uhd:addr=192.168.40.2,force_mtu=8000 -c 2437M -r 10M --gain 30 --antenna RX2 \
    --record usrp_test --record-duration 2 --no-gui
```

A good result ends with `gaps 0` and `wrote ...`. On Windows, use `wvt.exe`, and write the command on
one line.

If you have `wvt.app` but no `wvt` command, use `/Applications/wvt.app/Contents/MacOS/wvt`.

### Select the port

wvt streams one channel at a time. On an X300 or X310, each daughterboard is one channel. The antenna
names depend on the daughterboard. With two UBX daughterboards:

| Port on the front panel | Options |
|---|---|
| RF A, TX/RX | `--usrp-channel 0 --antenna TX/RX` |
| RF A, RX2 | `--usrp-channel 0 --antenna RX2` |
| RF B, TX/RX | `--usrp-channel 1 --antenna TX/RX` |
| RF B, RX2 | `--usrp-channel 1 --antenna RX2` |

### Select the sample rate

- **Network USRPs** divide a fixed master clock by a whole number. An X310 at 200 MHz makes 200, 100,
  66.67, 50, 40, 25, 20, 10 MS/s and so on. wvt uses the nearest rate and tells you. To change the
  clock, add `master_clock_rate=184.32e6` to the arguments.
- **USB USRPs** have a flexible clock, up to 61.44 MS/s.

wvt receives 4 bytes per sample. The link and the disk must be fast enough:

| Rate | Data | Link |
|---|---|---|
| 10 MS/s | 40 MB/s | 1 GbE or USB 3 |
| 25 MS/s | 100 MB/s | The limit of 1 GbE |
| 50 MS/s | 200 MB/s | 10 GbE or USB 3 |
| 200 MS/s | 800 MB/s | 10 GbE with an MTU of 9000 |

### Useful device arguments

Put these after `uhd:` on the command line, or in **Args**, with commas between them:

| Argument | Function |
|---|---|
| `addr=192.168.40.2` | Select a network USRP |
| `serial=31A2B3C` | Select a USRP by its serial number |
| `type=x300` | Search for one family only (`b200`, `x300`, `n3xx`, `x4xx`) |
| `master_clock_rate=184.32e6` | Set the master clock |
| `force_mtu=8000` | X300 and X310: do not measure the frame size. Refer to [Intermittent open failure](#intermittent-open-failure) |

### Keep the settings

Put a profile in `wvt.conf`. For example:

```ini
sdr.default       = x310
sdr.0.type        = x310
sdr.0.serial      = 31A2B3C
sdr.0.fc          = 2437e6
sdr.0.rate        = 10e6
sdr.0.gain_db     = 30
sdr.0.port        = RX2
sdr.0.channel     = 0
```

`wvt --list-devices` shows `[config sdr.0]` next to a device that uses the profile. Refer to
[Configuration file](MANUAL.md#configuration-file).

### Transmit

wvt can also transmit with a USRP, from the signal generator. Transmit only into a dummy load or an
attenuated cable, or where you have a license. To examine the settings without a transmission, add
`--tx-dry-run`:

```sh
wvt --tx --gen cw --tx-device uhd:addr=192.168.40.2 -c 915M -r 1M --tx-gain 0 --tx-dry-run
```

Before you transmit, read [Transmit](MANUAL.md#transmit) and
[Transmit limits](MANUAL.md#transmit-limits).

## Containers and virtual machines

- **Docker on Linux:** use the `wvt-sdr` service. It has the USB devices and the host network. Do the
  host steps of this guide on the host. Refer to `docker/README.md` in the repository.
- **Docker Desktop on macOS and Windows:** a container cannot use a USB USRP. It can connect to a
  network USRP if you give `addr=`, but use the native wvt for high rates.
- **WSL 2:** a USB USRP needs `usbipd-win`, which is not reliable at high rates. Use the native
  Windows wvt.
- The UHD in a container can be a different version from the UHD on the host.
  [The version rule](#the-version-rule) applies to the UHD in the container.

## Troubleshooting

First, close wvt and type `uhd_usrp_probe --args "addr=..."` (or `"serial=..."`). If it fails too, the
problem is in UHD, the USRP or the network, not in wvt. For more messages from wvt, add `-v debug`.

| Message or symptom | Cause | What to do |
|---|---|---|
| `RFNoC protocol mismatch between SW and HW` | The FPGA image is from a different UHD version | [Update the FPGA image](#update-the-fpga-image-of-a-network-usrp) |
| `Expected FPGA compatibility number ..., but got ...` | The same | The same. For a B2xx, [download the images](#step-2-get-the-fpga-images) |
| The mismatch stays after an update | An old image was written, or the USRP still runs the earlier one | [Check for an old image folder](#check-for-an-old-image-folder), then set the USRP to off and on |
| `Holler protocol not implemented`, `recv_frame_size != 0`, or a frame size of `0` | UHD could not measure the frame size | [Add `force_mtu`](#intermittent-open-failure) |
| `No devices found` for a network USRP | No link, a wrong address, or a firewall | [Test the network](#test-the-network). Examine the cable and the link status |
| UHD finds the USRP only with `addr=` | The broadcast does not get to the USRP | Use the mask `255.255.255.0`. Examine the firewall |
| `ping` works, but UHD does not find the USRP | A firewall blocks UDP, or the address is of a different device | Examine the firewall. Disconnect the USRP and make sure that `ping` stops |
| `No devices found` for a USB USRP | The driver, the udev rule or the cable | [Step 3a](#step-3a-connect-a-usb-usrp) |
| UHD cannot find an image for a B2xx | The images are not installed, or `UHD_IMAGES_DIR` is wrong | [Step 2](#step-2-get-the-fpga-images) |
| `UHD recommends a recv frame size of at least 8000` | The MTU is 1500 | This is only a warning. For high rates, [set the MTU](#set-the-address-and-the-mtu-of-the-computer) |
| `The recv buffer could not be resized sufficiently` | The kernel buffers are small | On Linux, set `net.core.rmem_max` and `net.core.wmem_max` |
| Gaps, or *frequent overflows* | The link or the computer is too slow | [Gaps in the stream](#gaps-in-the-stream) |
| `rate coerced to ...` | The USRP cannot make that rate | Use a rate that the clock can make |
| The USRP works in `uhd_usrp_probe`, but is busy in wvt | A different program has it | Close GNU Radio, the other wvt windows and the UHD tools |
| wvt streams, but shows only noise | A wrong port, no antenna, or a low gain | [No signal](#no-signal) |
| wvt does not have the USRP device type | The build does not have UHD | [Build wvt with the USRP backend](#build-wvt-with-the-usrp-backend) |

### Intermittent open failure

An X300 or X310 sometimes opens and sometimes fails with these messages:

```text
[ERROR] [X300] RuntimeError: NotImplementedError: Holler protocol not implemented
wvt: cannot create the receive stream: AssertionError: params.recv_frame_size != 0
```

When UHD opens the USRP, it sends one small packet to measure the frame size, and waits only 20 ms
for the answer. If the answer is late, UHD uses a frame size of 0, and the stream cannot start. In
the tests for this guide, the first `ping` after a pause took 26 to 30 ms, which is the probable
cause. The failure occurred with an MTU of 1500 and also with 9000.

Give the frame size yourself, so that UHD does not measure it:

| MTU of the interface | Argument |
|---|---|
| 9000 | `force_mtu=8000` |
| 1500 | `force_mtu=1472` |

Do not use `force_mtu=8000` if the [jumbo frame test](#test-the-network) fails.

### Gaps in the stream

Do these steps until the gaps stop:

1. Decrease the sample rate. If the gaps stop, the link or the computer is too slow.
2. For a network USRP, make sure that the MTU is 9000 and that `uhd_usrp_probe` shows a frame size of
   8000.
3. On Linux, make the kernel buffers larger, as in [Linux](#linux-1).
4. For a USB USRP, use a USB 3 port on the computer, without a hub.
5. If you record, use a fast SSD.
6. Connect the computer to its power supply, and use the high-performance power mode.
7. Connect the USRP directly, without a switch.

### No signal

1. Make sure that the antenna is on the port that you selected. `RX2` and `TX/RX` are different
   connectors.
2. Make sure that the antenna is made for the frequency.
3. Increase the gain in steps of 10 dB.
4. Tune to a signal that you know is there, for example 2437 MHz (Wi-Fi channel 6) or a local FM
   station.
5. Ignore narrow lines at exact multiples of 10 MHz. They usually come from the clocks in the USRP. A
   line that stays when you disconnect the antenna is not a signal from the air.

### Report a problem

Include this information:

- The computer, the operating system and the USRP model.
- The output of `uhd_config_info --version` and `uhd_usrp_probe`.
- The wvt command, and its output with `-v debug`.

The output contains the serial number and the network address of the USRP. Remove them if you do not
want to publish them.
