# Security Policy

## Supported versions

This project is pre-`1.0.0`. Security fixes go to the latest release of the current `0.5.x` line; older releases are not backported. If you use an older version, update to the latest release before reporting.

| Version | Supported |
| --- | --- |
| `0.5.x` (latest release) | Yes |
| `< 0.5.0` | No |

## Reporting a vulnerability

**Do not report security vulnerabilities in a public GitHub issue.**

Open a [private security advisory](https://github.com/cosmokud/rust-image-viewer/security/advisories/new). If that is not available to you, open a public issue that asks the maintainers for a private contact channel, without any details of the vulnerability.

Include as much of this as you can:

- What the vulnerability is and what it affects.
- Steps to reproduce it, ideally with a minimal sample file.
- The app version and your Windows version.
- Whether the app was built from source or downloaded as a release, and whether it is the AVX2 or legacy SSE4.2 build.
- The GStreamer runtime version, if video is involved.
- Logs, screenshots, or proof-of-concept details that help. Share sensitive samples privately, never in a public issue.

You will get a reply confirming we received your report. If the issue is confirmed, a fix will be prepared and released as soon as possible on the current development line. Please do not disclose the issue publicly until a fix is available.

## Scope

This app opens untrusted media through third-party decoders and, for video, a GStreamer runtime. It is not a sandbox: keep Windows and GStreamer up to date, and use OS-level isolation (for example a VM) if you handle highly untrusted files in a hostile environment.

Thank you for helping keep this project and its users safe.
