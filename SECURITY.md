# Security Policy

## Supported Versions

Security fixes are applied to the latest published DBMaster release on the default branch (`master`).

| Version | Supported |
| --- | --- |
| Latest release (`0.22.2` / `dbmaster-v0.22.2-*`) | Yes |
| Earlier preview tags | No |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for suspected security vulnerabilities, credential leaks, or file-corruption bugs involving sensitive datasets.

Instead:

1. Use GitHub's private **Security Advisories** ("Report a vulnerability") on `Supersynergy/DBMaster`, or contact the maintainer privately via the SuperSynergy GitHub profile.
2. Include the DBMaster version/build, operating system, minimal reproduction steps using **synthetic data only**, and expected vs. actual behavior.
3. Never attach real customer/lead files, personal paths, or database credentials.

## Local-First Security Posture

- Local file browsing, DuckDB SQL, and cross-source lead search work offline without sending data to any remote server.
- Optional cloud storage, remote database, or AI connections only activate when explicitly configured by the user.
- Release archives include `SHA256SUMS.txt` for download integrity verification.
