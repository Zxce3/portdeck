# Changelog

## 0.1.0

First release.

- Port tree with hubs, empty ports, devices, speed and declared power, updated live
- Disable and enable, deauthorize, reset, driver unbind and bind, autosuspend, safe eject
- VBUS power off, on and cycle where a hub reports per-port power switching
- Locks for internal input devices, the system disk and the last keyboard or pointer
- 15 second auto-revert for risky actions, and `portdeck recover`
- Allow and block rules, block unknown devices, custom port names
- Tray quick toggles, desktop notifications and event history
- `.deb` with the daemon, CLI and app

Tested on one machine (ASUS Vivobook X1404VA, Ubuntu 24.04). Not yet tested there: rules
after a full reboot, and the input and system-disk locks. VBUS power switching has never
run on real hardware.
