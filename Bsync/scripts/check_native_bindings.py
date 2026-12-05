"""Compile the Bsync.Maui platform code against the real platform references (E4).

Needs the matching .NET workload (android on Windows/Linux/macOS, ios or maccatalyst on a host that has it). It does not
build an app or qualify OS delivery: device runs are E6/R7.
"""
import argparse
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
PROJECT = ROOT / "src/Bsync/Bsync.Maui"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=["android", "ios", "maccatalyst"])
    args = parser.parse_args()
    return subprocess.call(
        ["dotnet", "build", str(PROJECT), "-c", "Release", "-p:BsyncMauiPlatforms=true", "-f", f"net10.0-{args.platform}"],
        cwd=ROOT)


if __name__ == "__main__":
    raise SystemExit(main())
