# Breeze icons (subset)

The SVG sources of the Breeze icons LazyOS ships, copied unmodified from
<https://invent.kde.org/frameworks/breeze-icons> at tag `v6.9.0` (commit
`3025a67f9fc87a1552e34d4720ab0da583a0689b`) by
`cargo run --manifest-path tools/icons/breeze/Cargo.toml -- vendor --from <checkout>`:
every size of each name in `tools/icons/names.txt`, symlinks resolved to
their targets. `-- render` turns them into the PNG themes under
`assets/icons`. Do not edit by hand; see `docs/icon-themes.md`.

Licence: LGPL-3.0-or-later, `COPYING-ICONS` (the theme's terms) and
`COPYING.LIB` (the licence text).
