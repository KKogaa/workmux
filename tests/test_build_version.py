"""The version suffix build.rs derives from git, checked on a scratch crate."""

import shutil
import subprocess
from pathlib import Path

BUILD_RS = Path(__file__).resolve().parents[1] / "build.rs"


def run(cwd, *args):
    return subprocess.run(
        args, cwd=cwd, check=True, capture_output=True, text=True
    ).stdout.strip()


def git(cwd, *args):
    return run(
        cwd,
        "git",
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "tag.gpgsign=false",
        *args,
    )


def built_version(crate):
    return run(crate, "cargo", "run", "--quiet", "--target-dir", "target")


def test_build_version(tmp_path):
    (tmp_path / "src").mkdir()
    shutil.copy(BUILD_RS, tmp_path / "build.rs")
    (tmp_path / "Cargo.toml").write_text(
        '[package]\nname = "bv"\nversion = "1.2.3"\nedition = "2024"\n'
    )
    main = tmp_path / "src" / "main.rs"
    main.write_text('fn main() { println!("{}", env!("WORKMUX_BUILD_VERSION")); }\n')
    (tmp_path / ".gitignore").write_text("target/\nCargo.lock\n")

    assert built_version(tmp_path) == "1.2.3"  # no git

    git(tmp_path, "init", "-q")
    git(tmp_path, "add", "-A")
    git(tmp_path, "commit", "-qm", "init")
    git(tmp_path, "tag", "v1.2.3")
    shutil.rmtree(tmp_path / "target")
    assert built_version(tmp_path) == "1.2.3"  # exact tag

    git(tmp_path, "commit", "-qm", "next", "--allow-empty")
    head = git(tmp_path, "rev-parse", "--short", "HEAD")
    assert built_version(tmp_path) == f"1.2.3-1-g{head}"

    main.write_text(main.read_text() + "// edit\n")
    assert built_version(tmp_path) == f"1.2.3-1-g{head}-dirty"
