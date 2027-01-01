"""Collect license texts and attribution for the resolved GUI release dependencies."""

from __future__ import annotations

import argparse
import json
import re
import subprocess
from pathlib import Path
from urllib.request import urlopen


NOTICE_NAME = "THIRD-PARTY-NOTICES.txt"
LICENSE_NAME = re.compile(r"(licen[cs]es?|copying|copyright|notice|third[-_ ]?party[-_ ]?notices?|ofl|unlicense)(?:$|[-_.])", re.I)
NESTED_NOTICES = {
    "epaint_default_fonts": (
        "fonts/Hack-Regular.txt",
        "fonts/OFL.txt",
        "fonts/UFL.txt",
        "fonts/emoji-icon-font-mit-license.txt",
    ),
    "onig_sys": ("oniguruma/COPYING",),
}
ORT_VERSION = "1.22.0"
ORT_REF = "f217402897f40ebba457e2421bc0a4702771968e"
ORT_SOURCE = f"https://raw.githubusercontent.com/microsoft/onnxruntime/{ORT_REF}"


def cargo_packages(metadata: dict) -> list[dict]:
    """Walk the release target's normal dependency graph from the GUI package."""
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    packages = {package["id"]: package for package in metadata["packages"]}
    pending = [package["id"] for package in packages.values()
               if package["id"] in metadata["workspace_members"]
               and package["name"] == "localpaste_gui"]
    if len(pending) != 1:
        raise ValueError("expected exactly one LocalPaste GUI package")

    third_party = []
    seen = set()
    while pending:
        package_id = pending.pop()
        if package_id in seen:
            continue
        seen.add(package_id)
        package = packages[package_id]
        if package_id not in metadata["workspace_members"]:
            third_party.append(package)
        for dep in nodes[package_id]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                pending.append(dep["pkg"])
    return sorted(third_party, key=lambda pkg: (pkg["name"], pkg["version"], pkg["id"]))


def license_files(package: dict) -> list[Path]:
    """Find crate licenses and the notices for bundled fonts and native code."""
    root = Path(package["manifest_path"]).parent
    files = set()
    if package["license_file"]:
        declared = root / package["license_file"]
        if not declared.is_file():
            raise ValueError(f"missing declared license file for {package['name']}: {declared}")
        files.add(declared.resolve())
    for path in root.iterdir():
        if LICENSE_NAME.match(path.name):
            if path.is_file():
                files.add(path.resolve())
            elif path.is_dir():
                files.update(file.resolve() for file in path.rglob("*") if file.is_file())
    for relative in NESTED_NOTICES.get(package["name"], ()):
        path = root / relative
        if not path.is_file():
            raise ValueError(f"missing bundled notice for {package['name']}: {path}")
        files.add(path.resolve())
    return sorted(files)


def add_file(report: list[str], source: str, data: bytes, seen: dict[bytes, str] | None = None) -> None:
    """Include a license text and its filename for attribution."""
    if not data.strip():
        raise ValueError(f"empty license text: {source}")
    if seen is not None:
        first = seen.setdefault(data, source)
        if first != source:
            report.extend((f"{source}: same text as {first}", ""))
            return
    report.extend((f"--- {source} ---", data.decode("utf-8-sig", errors="replace"), ""))


def add_onnx_runtime(report: list[str], ort_sys: dict) -> None:
    """Attach the upstream notice texts for the exact ONNX Runtime release used by ort-sys."""
    build = Path(ort_sys["manifest_path"]).with_name("build.rs").read_text(encoding="utf-8")
    runtime = re.search(r'const ONNXRUNTIME_VERSION: &str = "([^"]+)";', build)
    if not runtime or runtime[1] != ORT_VERSION:
        raise ValueError("update the pinned ONNX Runtime license source for this ort-sys release")
    report.append(f"ONNX Runtime {ORT_VERSION} (native library)")
    for name in ("LICENSE", "ThirdPartyNotices.txt"):
        url = f"{ORT_SOURCE}/{name}"
        with urlopen(url, timeout=20) as response:
            add_file(report, url, response.read())


def build_notices(packages: list[dict], assets: Path, target: str) -> str:
    """Assemble a single notice file for the installer and portable archive."""
    if not packages:
        raise ValueError("no third-party GUI dependencies were found")
    report = [f"LocalPaste third-party notices for {target}", ""]
    seen: dict[bytes, str] = {}
    for package in packages:
        name = f"{package['name']} {package['version']}"
        report.extend((name,
                       f"License: {package['license'] or 'See declared license file'}"))
        if package["repository"]:
            report.append(f"Source: {package['repository']}")
        files = license_files(package)
        if not files:
            report.extend(("The crate archive did not include a separate license text.", ""))
        for file in files:
            add_file(report, f"{name}/{file.name}", file.read_bytes(), seen)
    for font, asset_name, license_name in (
        ("0xProto", "0xProto-Regular-NL.ttf", "LICENSE"),
        ("NotoEmoji", "NotoEmoji.ttf", "OFL.txt"),
    ):
        directory = Path("fonts") / font
        if not (assets / directory / asset_name).is_file():
            continue
        report.append(f"{font} font")
        path = directory / license_name
        add_file(report, f"assets/{path.as_posix()}", (assets / path).read_bytes())
    if ort_sys := next((pkg for pkg in packages if pkg["name"] == "ort-sys"), None):
        add_onnx_runtime(report, ort_sys)
    if target.endswith("-windows-msvc"):
        report.extend((
            "Microsoft Visual C++ Runtime DLLs",
            "Copyright Microsoft Corporation. See the Microsoft Visual C++ Redistributable terms.",
            "https://learn.microsoft.com/en-us/cpp/windows/redistributing-visual-cpp-files",
            "",
        ))
    if target.endswith("-linux-gnu"):
        report.extend((
            "AppImage launcher and runtime",
            "https://github.com/AppImage/AppImageKit",
            "https://github.com/AppImage/type2-runtime",
            "",
        ))
    return "\n".join(report)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    result = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1",
         "--manifest-path", "crates/localpaste_gui/Cargo.toml", "--filter-platform", args.target],
        stdout=subprocess.PIPE, check=True,
    )
    packages = cargo_packages(json.loads(result.stdout))
    contents = build_notices(packages, Path("assets"), args.target)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(contents, encoding="utf-8")


if __name__ == "__main__":
    main()
