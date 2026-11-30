# Security

`portdeck-daemon` runs as root, so please report problems in it privately: use
**Security → Report a vulnerability** on the GitHub repository. Do not open a public issue.

Most useful: a way for an unprivileged user to change hardware without polkit
authorisation, to make the daemon write outside its fixed set of sysfs attributes, or to
get around the keyboard, pointer or system-disk locks.

Already documented as limits, not vulnerabilities: PortDeck's block rules act after the
kernel has enumerated a device, and device ids can be forged. See "Limits" in the README.

Only the latest release is supported.
