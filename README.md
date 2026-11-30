<p align="center"><img src="assets/logo.svg" alt="" width="96"></p>

<h1 align="center">PortDeck</h1>

<p align="center">See every USB port and device on an Ubuntu machine, and control them without locking yourself out.</p>

<p align="center">
  <a href="https://github.com/Zxce3/portdeck/actions/workflows/ci.yml"><img src="https://github.com/Zxce3/portdeck/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/Zxce3/portdeck/releases/latest">Download</a> ·
  <a href="DEVLOG.md">Devlog</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="LICENSE">MIT</a>
</p>

![Port tree](assets/screenshot-ports.png)

| Every control, with what this hardware cannot do | Risky changes revert unless kept |
|---|---|
| ![Port controls](assets/screenshot-controls.png) | ![Keep or revert](assets/screenshot-revert.png) |

<sub>Screenshots use the built-in simulated hardware.</sub>

- `portdeck-daemon`: root systemd service, the only thing that touches hardware
- `portdeck-ui`: Tauri window and tray, unprivileged
- `portdeck`: command line client of the same D-Bus API (`org.portdeck.PortDeck1`)

## Install

Download the `.deb` from the [latest release](https://github.com/Zxce3/portdeck/releases/latest)
(Ubuntu 24.04, amd64), then:

```sh
sudo apt install ./portdeck_0.1.0_amd64.deb
portdeck list
```

The daemon starts at once. The tray starts at your next login, or run `portdeck-ui`.
GNOME shows the tray icon only with the AppIndicator extension (on by default in Ubuntu).

## What works

| Control | Needs | On the ASUS Vivobook X1404VA |
|---|---|---|
| Port tree, hotplug, history, notifications | nothing | yes |
| Disable / enable port | kernel port `disable` attribute | yes (logical) |
| VBUS power off / on / cycle | hub with per-port power switching | **no**: both root hubs report "No power switching" |
| Deauthorize / authorize | any device | yes |
| Reset | any authorized device | yes |
| Unbind / bind driver | any device | yes |
| Autosuspend allow / block | any device | yes |
| Safe eject | USB storage not used by swap, RAID or encryption | yes (5 V stays on) |
| Allow / block rules, block unknown | nothing | yes |

A control that cannot run is shown greyed out or listed as unsupported, with the reason.

## Use

```sh
portdeck list --all                  # tree, including unused ports
portdeck show 0000:00:14.0/hs/4      # every control and why some are off
portdeck name 0000:00:14.0/hs/4 Left
portdeck do Left disable             # reverts in 15 s unless confirmed
portdeck rules block Left            # block the device now on that port
portdeck rules block Left --port     # block whatever is plugged there
portdeck rules block-unknown on      # allows everything attached first
portdeck watch                       # live events
```

Changes ask for an administrator password (polkit, remembered for a few minutes).

## Safety

- Locked against disruption: root hubs, internal keyboard and touchpad, any device holding
  `/`, `/boot`, `/usr`, `/var`, `/home` or swap, and the last working keyboard or pointer.
- Disable, power off, deauthorize, unbind and new block rules revert after 15 seconds
  unless you confirm. The daemon runs the timer, so it works even if the UI dies.
- A device carrying your default network route shows a warning first.
- Rules never block a protected device.

## Recovery

In order of preference:

1. Wait 15 seconds: an unconfirmed change reverts by itself.
2. `portdeck recover`: re-enables every port, device and interface, and pauses rules.
3. `sudo portdeck recover --direct`: the same without the daemon.
4. `sudo systemctl stop portdeck`: undoes everything PortDeck changed.
5. Reboot with `systemd.mask=portdeck.service` on the kernel command line.

Uninstalling (`sudo apt remove portdeck`) stops the daemon first, which restores defaults.
`sudo apt purge portdeck` also deletes names, rules and history in `/var/lib/portdeck`.

## Limits

- **Not a security boundary.** Rules act after the kernel has enumerated a device, so a
  hostile device has a short window, and rules do not apply before the daemon starts or
  after it stops. Use USBGuard for that.
- Device rules match vendor id, product id and serial, all of which a device can forge.
- Power figures are the maximum a device declares, not a measurement.
- Without VBUS switching, a disabled port may still power or charge a device.
- Manual disable, deauthorize, unbind and autosuspend changes do not survive a daemon
  restart. Rules and names do.
- Port ids come from the controller's PCI address and port numbers. A BIOS update that
  renumbers ports would orphan names and port rules.
- For an external USB 3 hub, device controls apply to its USB 2 side.
- Which physical socket is which port is not reported by this laptop: plug something in
  and name the port that lights up.

## Verification

On the X1404VA, 2026-12-01:

- Webcam: disable, deauthorize, unbind (each auto-reverted), reset, autosuspend.
- USB audio: disable with auto-revert; disable, confirm, enable.
- Daemon stop, kill and package removal each re-enabled the webcam.
- A block rule on the webcam port survived a daemon restart and a reinstall.
- An unprivileged, non-interactive caller is refused by polkit.
- Tray quick toggles, "Re-enable everything", Quit and notifications were driven through a
  stand-in tray host and notification server, on simulated hardware.
- Safe eject of a USB stick with two mounted partitions (NTFS and FAT): both unmounted,
  the stick left the bus, no kernel errors, and it returned when replugged.
- An external hub with ganged power switching (214b:7260) is correctly shown without
  per-port VBUS control.
- `recover` after a confirmed webcam disable brought it back; every other port, device and
  driver binding was identical before and after. `rules resume` lifted the pause.
- Block unknown devices: with it on, the webcam re-enabled as a new device was deauthorized
  and could not be authorized by hand; attached devices were untouched, and turning it off
  brought the webcam back.
- The tray menu shows its entries in a GNOME session. Activating its webcam entry over the
  session bus disabled the webcam, which reverted after 15 s, and GNOME received the
  notifications.

**Not verified on real hardware:**

- Keyboard, pointer and system-disk locks: simulated hardware only. This laptop cannot
  trigger them, because its keyboard, touchpad and system disk are not USB.
- Rules after a full reboot.

## Develop

Needs Rust (rustup), Bun and:

```sh
sudo apt install build-essential libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libudev-dev
```

```sh
cargo test                                  # mock and fake sysfs only, never real ports
(cd app && bun install && bun test src && bun run check)

# Try it with simulated hardware, no root:
cargo run -p portdeck-daemon -- --session --mock &
PORTDECK_BUS=session cargo run -p portdeck-cli -- list

# Build the .deb:
./scripts/build-deb.sh
```

The package lands in `app/src-tauri/target/release/bundle/deb/`.

## License

[MIT](LICENSE). See [CONTRIBUTING](CONTRIBUTING.md) and [SECURITY](SECURITY.md).
