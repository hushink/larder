## Summary

<!-- What changed, and why? Keep it to a few sentences. -->

## Related issue

Closes #

## Type of change

- [ ] Bug fix
- [ ] New feature
- [ ] Documentation
- [ ] Refactor or maintenance
- [ ] Breaking change

## Affected crates

<!-- Tick every crate the change touches. -->

- [ ] `larder-core`
- [ ] `larder-installers`
- [ ] `larder-platform`
- [ ] `larder` facade / public API
- [ ] `larder-shaul`, `larder-testkit`, or `larder-blocking`
- [ ] Docs, CI, or repository tooling

## Test plan

<!--
Give exact commands or manual steps a reviewer can reproduce.
CI already runs `cargo fmt`, `cargo clippy`, and `cargo test --workspace`;
no need to duplicate those here.
-->

```console
cargo test -p larder-core --test recovery_resume
```

## Public API and semver impact

<!-- New or changed public items? Which version bump does this require? Write "none" otherwise. -->

## Breaking changes and migration

<!-- Delete this section if not applicable. -->

## Checklist

- [ ] A failing test was written first and now passes (strict TDD).
- [ ] Any change to existing tests is called out and approved.
- [ ] The relevant crate READMEs and `docs/usage*.md` are updated.
