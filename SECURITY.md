# Security Policy

Astra runs model-generated tool calls against your files and shell, and exposes
a local bridge for the mobile app. We treat the following as security issues:

- permission-chain bypasses in the desktop host,
- path-escape or symlink-escape from the selected workspace,
- secret exposure (logs, settings files, bridge payloads),
- bridge authentication bypasses (pairing tickets, `mbk_` device keys),
- cross-session actions by a scoped mobile device.

## Reporting

Please **do not open a public issue**. Use GitHub's private vulnerability
reporting ("Security" → "Report a vulnerability"), or email the maintainers
listed in `src-tauri/Cargo.toml`.

Include the affected version, a minimal reproduction and the impact you
observed. We aim to acknowledge within 72 hours.

## Hardening notes

- The desktop binds its bridge to the LAN and requires a ticket for every
  request; the optional relay only forwards bytes.
- Pairing secrets are shown once; only a SHA-256 hash is stored.
- Secrets never enter the OS keychain and are never written to `config.toml`.
