#!/usr/bin/env python3
"""Package a LazyVM app (a jar, Java or Siesta) as a LazyOS `.lzp` (LazyVM plan S10-05).

The manifest's grants come from the jar itself: the generated Messenger classes it calls,
directly or through LazyVM's `lazy.os` (`grants.py`), so an app asks for what it uses and
nothing else. The jar runs on the shared `lazyvm-ui` (`entry.abi = "lazyvm"`).

    python tools/lazyvm/package.py --jar notes.jar --out dist/notes.lzp \\
        --system-name os.lazy.notesj --name "Notes (LazyVM)" [--idl app.midl]
    python tools/lazyvm/package.py --jar notes.jar --system-name ... --grants

`--grants` prints the grants and builds nothing. `lazy-api.jar` comes from LazyVM's stage
(`--api`, default `target/lazyvm/stage/lib/lazy-api.jar`); `--idl` adds the app's own
interfaces, which it serves under `app.<system_name>.` names.
"""

from __future__ import annotations

import argparse
import shutil
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(ROOT / "tools" / "pkg"))
import build as pkg_build  # noqa: E402
import classrefs  # noqa: E402
import grants as grants_of  # noqa: E402

DEFAULT_API = ROOT / "target" / "lazyvm" / "stage" / "lib" / "lazy-api.jar"
ICONS = HERE / "icons"


def app_grants(jar: Path, api: Path, idl: list[Path], system_name: str) -> grants_of.Grants:
    """The grants the app in `jar` needs."""
    table, generated = grants_of.uses(grants_of.idl_files(ROOT, idl))
    api_classes = classrefs.jar_classes(api) if api.is_file() else {}
    methods = classrefs.app_methods(classrefs.jar_classes(jar), api_classes, generated)
    return grants_of.grants(methods, table, system_name)


def toml_list(values: set[str]) -> str:
    """A sorted TOML array of strings, one per line."""
    if not values:
        return "[]"
    return "[\n" + "".join(f"    {toml_string(v)},\n" for v in sorted(values)) + "]"


def toml_string(value: str) -> str:
    """`value` as a TOML basic string: quotes, backslashes and control characters escaped."""
    out = []
    for c in value:
        if c in '"\\':
            out.append("\\" + c)
        elif ord(c) < 0x20 or ord(c) == 0x7F:
            out.append(f"\\u{ord(c):04X}")
        else:
            out.append(c)
    return '"' + "".join(out) + '"'


def manifest(args: argparse.Namespace, found: grants_of.Grants) -> str:
    """`manifest.toml` for the app: the CLI's names, the jar's grants."""
    app = (("name", args.name), ("system_name", args.system_name), ("author", args.author),
           ("version", args.version), ("description", args.description),
           ("category", args.category))
    return (
        "# Written by tools/lazyvm/package.py: grants from the jar's calls.\n\n"
        "[app]\n"
        + "".join(f"{key} = {toml_string(value)}\n" for key, value in app) + "\n"
        "[entry]\n"
        f"binary = {toml_string('resources/' + args.jar.name)}\n"
        'abi = "lazyvm"\n\n'
        "[permissions]\n"
        f"interfaces = {toml_list(found.interfaces)}\n"
        f"topics = {toml_list(found.topics)}\n"
    )


def build(args: argparse.Namespace, found: grants_of.Grants) -> Path:
    """Lay the package tree out, build it with `tools/pkg/build.py`, put it at `--out`."""
    with tempfile.TemporaryDirectory() as scratch:
        tree = Path(scratch) / "tree"
        (tree / "resources").mkdir(parents=True)
        (tree / "manifest.toml").write_text(manifest(args, found), encoding="utf-8")
        shutil.copyfile(args.jar, tree / "resources" / args.jar.name)
        shutil.copytree(args.icons, tree / "icons")
        built = pkg_build.build(tree, Path(scratch) / "out")
        args.out.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(built, args.out)
    return args.out


def parse(argv: list[str] | None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--jar", type=Path, required=True, help="the app's jar")
    parser.add_argument("--system-name", required=True, help="the app id, as os.lazy.notesj")
    parser.add_argument("--out", type=Path, help="the .lzp to write")
    parser.add_argument("--grants", action="store_true", help="print the grants; build nothing")
    parser.add_argument("--name", help="the display name (default: the jar's name)")
    parser.add_argument("--version", default="0.1.0")
    parser.add_argument("--author", default="LazyVM")
    parser.add_argument("--description", default="An app on LazyVM")
    parser.add_argument("--category", default="accessories")
    parser.add_argument("--icons", type=Path, default=ICONS, help="app-{16,32,128}.png")
    parser.add_argument("--api", type=Path, default=DEFAULT_API, help="LazyVM's lazy-api.jar")
    parser.add_argument("--idl", type=Path, action="append", default=[],
                        help="an interface of the app's own (repeatable)")
    args = parser.parse_args(argv)
    if not args.grants and args.out is None:
        parser.error("--out is needed unless --grants is given")
    args.name = args.name or args.jar.stem
    return args


def main(argv: list[str] | None = None) -> int:
    args = parse(argv)
    try:
        found = app_grants(args.jar, args.api, args.idl, args.system_name)
        if args.grants:
            for line in sorted(found.interfaces) + sorted(found.topics):
                print(line)
            for interface in sorted(found.serves):
                print(f"serves {interface}")
            return 0
        print(f"package: {build(args, found)}")
        return 0
    except (classrefs.ClassError, grants_of.GrantError, grants_of.MidlError, pkg_build.BuildError,
            OSError) as error:
        print(f"package: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
