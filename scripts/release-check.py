"""Read-only crates.io preflight; publication remains Cargo's responsibility."""
import json
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

package = tomllib.loads(Path("Cargo.toml").read_text())["package"]
name, version = package["name"], package["version"]
request = urllib.request.Request(
    f"https://crates.io/api/v1/crates/{name}",
    headers={"User-Agent": "wiresqueeze-release (https://github.com/theabbie/wiresqueeze)"},
)
try:
    with urllib.request.urlopen(request, timeout=30) as response:
        crate = json.load(response)
except urllib.error.HTTPError as error:
    if error.code != 404:
        raise
    print(f"First publication: {name} {version}. Token requires publish-new permission.")
else:
    if any(item["num"] == version for item in crate["versions"]):
        raise SystemExit(f"{name} {version} already exists. Bump Cargo.toml and Cargo.lock; versions cannot be overwritten.")
    print(f"New version: {name} {version}. Token requires ownership and publish-update permission.")
