use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let version = env!("CARGO_PKG_VERSION");
    let suffix = git_suffix(version).unwrap_or_default();
    println!("cargo:rustc-env=WORKMUX_BUILD_VERSION={version}{suffix}");
}

/// What `git describe` adds to the crate version, or `None` outside a checkout.
fn git_suffix(version: &str) -> Option<String> {
    // A source tarball unpacked inside another repository must not describe that one.
    if !std::path::Path::new(".git").exists() {
        return None;
    }
    watch_git_inputs();
    let described = git(&[
        "describe", "--tags", "--long", "--always", "--match", "v[0-9]*",
    ])?;
    // `describe --dirty` rewrites the index despite --no-optional-locks, `status` does not.
    let changes = git(&["status", "--porcelain", "--untracked-files=no"])?;
    let dirty = if changes.is_empty() { "" } else { "-dirty" };
    let mut parts = described.rsplitn(3, '-');
    let suffix = match (parts.next()?, parts.next(), parts.next()) {
        (_, Some("0"), Some(tag)) if tag.strip_prefix('v') == Some(version) => String::new(),
        (hash, Some(count), Some(_)) => format!("-{count}-{hash}"),
        // No version tag, as in a shallow clone: only the commit hash is known.
        (hash, _, _) => format!("-g{hash}"),
    };
    Some(format!("{suffix}{dirty}"))
}

/// Rerun when a commit, checkout, tag or tracked file edit could change the version.
fn watch_git_inputs() {
    let git_files = ["HEAD", "index", "logs/HEAD", "packed-refs", "refs/tags"]
        .iter()
        .filter_map(|name| git(&["rev-parse", "--git-path", name]));
    let tracked = git(&["ls-files"]).unwrap_or_default();
    // Cargo reruns on every build for a watched path that does not exist.
    git_files
        .chain(tracked.lines().map(str::to_string))
        .filter(|path| std::path::Path::new(path).exists())
        .for_each(|path| println!("cargo:rerun-if-changed={path}"));
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| text.trim().to_string())
}
