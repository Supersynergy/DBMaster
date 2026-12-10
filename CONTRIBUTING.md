# Contributing to DBMaster

Thanks for helping improve DBMaster! DBMaster is an MIT-licensed native Rust fork of [Octa](https://github.com/thorstenfoltz/octa), focused on trustworthy local data exploration, cross-source lead evidence, and DuckDB SQL.

## Ground Rules

1. **Protect user data first:** Never silently overwrite, drop, or mangle source files. Any write-back or export change needs regression tests.
2. **Keep changes focused:** One bug fix or feature per pull request.
3. **Synthetic data only:** Never commit real customer/lead exports, credentials, or personal screenshots.
4. **Verify locally before opening a PR:**

```sh
cargo test --locked
```

## Pull Request Checklist

- Describe what problem is solved and how to reproduce/verify it.
- Include unit or integration tests for behavior changes.
- Note any new dependencies, file-format limits, or network/connector behavior.
- Update `README.md` or `FEATURES.md` if user-facing behavior changes.
