# Devlog

How PortDeck came together, and what went wrong on the way. Entries follow the order of
work rather than calendar dates.

## 1. Probe before building

The first step was reading the machine, not writing code. Both root hubs of the test
laptop report "No power switching", so cutting 5 V was never going to work there. That
shaped the design: every control carries a reason when it is unavailable.

The probe also showed the internet connection running through a phone on one of the ports.
That is why actions on a device carrying the default route show a warning.

## 2. Detection behind a trait

All hardware access goes through a `Backend` trait with a single `scan` and a closed set of
write operations. A mock and a fake sysfs tree stand in for real ports in tests. USB 2 and
USB 3 halves of one socket are merged using the kernel's `peer` links. The firmware
`location` value was not usable: it repeated on two different ports.

## 3. Safety

A gaming mouse that exposes a full set of keyboard keys would have counted as "another
keyboard" and allowed the real one to be disabled. Only trustworthy keyboards count now.
A newly plugged keyboard can show its interfaces before its input node exists, so the
boot-protocol interface is checked too.

Changes are written to disk before they reach the hardware, so a crashed daemon can still
undo them.

## 4. Daemon, CLI, app

One D-Bus API serves the CLI and the Tauri app. The daemon owns the revert timer, so it
works even if the window dies or the mouse was the thing that got disabled. The systemd
unit deliberately uses no mount-namespace sandboxing, which would stop safe eject from
unmounting.

## 5. Testing on real ports

- Reverting a change brought the device back but logged no "connected" event, because the
  revert overwrote the previous state before comparing it.
- The tray menu was blank in GNOME although every headless test passed. Replacing the menu
  left the panel showing old, empty rows. It is now built once and edited in place.
- An authentication dialog appearing for a test run as another user looked like a bypass.
  It was polkit working: someone with an administrator password approved it. The daemon now
  asks for a dialog only when the caller allows one.
- External hubs on the desk advertise ganged power switching, which would cut every port at
  once, so per-port power controls stay off for them.

## Next

- Verify rules across a reboot.
- Try a hub with real per-port power switching.
- Reports from other laptops.
