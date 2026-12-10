# Security Policy

## Supported versions

| Version | Supported |
|---|---|
| `main` (0.1.x) | Yes |
| Older commits | No |

## Reporting a vulnerability

Please do not open a public issue for a security problem.

Report it privately through GitHub:
[Report a vulnerability](https://github.com/OpenHATOS/streamctl/security/advisories/new).
Include what you found, the steps to reproduce it, and the version or commit
you tested.

You can expect an acknowledgement within 7 days. We will keep you updated while
we investigate and aim to ship a fix or a mitigation within 90 days, sooner for
serious issues. We will credit you in the fix unless you ask us not to.

## What counts

streamctl runs commands you configure on key presses and listens on a Unix
socket in `$XDG_RUNTIME_DIR` that only your user can reach. Examples of
problems we want to hear about:

- Another local user or process reaching the control socket
- A config file or image causing code execution you did not configure
- Secrets, serial numbers or paths leaving the machine through telemetry
- Memory safety problems. The workspace forbids `unsafe` code in its own crates.

Commands in your own config run with your own permissions. That is by design
and is not a vulnerability.
