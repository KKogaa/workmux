use crate::git;
use serde::Deserialize;
use serde::Serialize;
use std::path::Path;
use std::path::PathBuf;
use tracing::debug;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigLocation {
    pub config_path: PathBuf,
    pub config_dir: PathBuf,
    pub rel_dir: PathBuf,
}

pub fn find_project_config(start_dir: &Path) -> anyhow::Result<Option<ConfigLocation>> {
    match discover_project_config(start_dir) {
        Ok(discovery) => Ok(discovery.location),
        Err(error) => {
            debug!(%error, "config:project discovery failed");
            Ok(None)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectConfigDiscovery {
    pub location: Option<ConfigLocation>,
    repository: Option<git::RepositoryIdentity>,
    main_root: Option<PathBuf>,
    repository_stamps: Vec<(u64, u64)>,
    config_stamp: Option<(u64, u64, u64, i64, i64, i64, i64)>,
}

impl ProjectConfigDiscovery {
    fn with_location(mut self, location: ConfigLocation) -> anyhow::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::metadata(&location.config_path)?;
        self.config_stamp = Some((
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ));
        self.location = Some(location);
        Ok(self)
    }
}

pub(crate) fn discover_project_config(start_dir: &Path) -> anyhow::Result<ProjectConfigDiscovery> {
    let config_names = [".workmux.yaml", ".workmux.yml"];
    let mut discovery = ProjectConfigDiscovery {
        location: None,
        repository: None,
        main_root: None,
        repository_stamps: Vec::new(),
        config_stamp: None,
    };
    let Some(repo_root) = git::worktree_root_if_present(start_dir)? else {
        return Ok(discovery);
    };
    let repo_root = repo_root.canonicalize()?;
    let mut dir = start_dir.canonicalize()?;
    let repository = git::RepositoryIdentity::discover(&repo_root)?;
    let linked = repository.admin_dir != repository.common_dir;
    use std::os::unix::fs::MetadataExt;
    for path in [
        &repository.worktree,
        &repository.dot_git,
        &repository.admin_dir,
        &repository.common_dir,
    ] {
        let metadata = std::fs::metadata(path)?;
        discovery
            .repository_stamps
            .push((metadata.dev(), metadata.ino()));
    }
    discovery.repository = Some(repository);

    if !dir.starts_with(&repo_root) {
        return Ok(discovery);
    }

    loop {
        for name in &config_names {
            let candidate = dir.join(name);
            if candidate.try_exists()? {
                let rel_dir = dir.strip_prefix(&repo_root)?.to_path_buf();
                return discovery.with_location(ConfigLocation {
                    config_path: candidate,
                    config_dir: dir,
                    rel_dir,
                });
            }
        }
        if dir == repo_root || !dir.pop() {
            break;
        }
    }

    if linked {
        let main_root = git::get_main_worktree_root_in(Some(&repo_root))?.canonicalize()?;
        discovery.main_root = Some(main_root.clone());
        if main_root != repo_root {
            for name in &config_names {
                let candidate = main_root.join(name);
                if candidate.try_exists()? {
                    return discovery.with_location(ConfigLocation {
                        config_path: candidate,
                        config_dir: main_root,
                        rel_dir: PathBuf::new(),
                    });
                }
            }
        }
    }
    Ok(discovery)
}

#[cfg(test)]
mod tests {
    use crate::config::find_project_config;
    use crate::test_support;
    use std::fs;
    use tempfile::TempDir;

    fn git_tempdir() -> TempDir {
        let temp = TempDir::new().unwrap();
        let mut command = std::process::Command::new("git");
        test_support::clear_local_git_env(&mut command);
        command
            .args(["init"])
            .current_dir(temp.path())
            .output()
            .unwrap();
        temp
    }

    #[test]
    fn project_discovery_repository_fallback_is_isolated() {
        const TEST: &str =
            "config::discovery::tests::project_discovery_repository_fallback_is_isolated";
        if !crate::test_support::is_isolated_child(TEST) {
            let cwd = git_tempdir();
            fs::write(cwd.path().join(".workmux.yaml"), "agent: unrelated").unwrap();
            crate::test_support::run_isolated_test(TEST, cwd.path(), &[]);
            return;
        }
        let repo = tempfile::tempdir().unwrap();
        crate::test_support::init_repo(repo.path());
        assert!(
            crate::config::discover_project_config(repo.path())
                .unwrap()
                .location
                .is_none()
        );
        let outside = tempfile::tempdir().unwrap();
        assert!(
            crate::config::discover_project_config(outside.path())
                .unwrap()
                .location
                .is_none()
        );
        let linked = outside.path().join("linked");
        crate::test_support::run_git(
            repo.path(),
            &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
        );
        fs::write(repo.path().join(".workmux.yml"), "agent: main").unwrap();
        let fallback = find_project_config(&linked).unwrap().unwrap();
        assert_eq!(fallback.config_dir, repo.path().canonicalize().unwrap());
        assert!(fallback.rel_dir.as_os_str().is_empty());
        fs::write(linked.join(".workmux.yaml"), "agent: linked").unwrap();
        assert_eq!(
            find_project_config(&linked).unwrap().unwrap().config_dir,
            linked.canonicalize().unwrap()
        );
        fs::remove_file(linked.join(".workmux.yaml")).unwrap();
        fs::remove_file(repo.path().join(".workmux.yml")).unwrap();
        assert!(find_project_config(&linked).unwrap().is_none());
        println!("{}", crate::test_support::ISOLATED_TEST_CANARY);
    }

    #[test]
    fn project_discovery_distinguishes_errors_and_preserves_public_fallback() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join(".git"),
            "gitdir: /missing/workmux-test-gitdir",
        )
        .unwrap();
        assert!(crate::config::discover_project_config(temp.path()).is_err());
        assert!(find_project_config(temp.path()).unwrap().is_none());
        fs::remove_file(temp.path().join(".git")).unwrap();
        assert!(
            crate::config::discover_project_config(temp.path())
                .unwrap()
                .location
                .is_none()
        );
        crate::test_support::init_repo(temp.path());
        std::os::unix::fs::symlink(".workmux.yaml", temp.path().join(".workmux.yaml")).unwrap();
        assert!(crate::config::discover_project_config(temp.path()).is_err());
        fs::remove_file(temp.path().join(".workmux.yaml")).unwrap();
        fs::write(temp.path().join(".workmux.yaml"), "agent: recovered").unwrap();
        assert!(
            crate::config::discover_project_config(temp.path())
                .unwrap()
                .location
                .is_some()
        );
    }

    #[test]
    fn project_discovery_git_spawn_failure_is_not_absence() {
        const TEST: &str =
            "config::discovery::tests::project_discovery_git_spawn_failure_is_not_absence";
        if !crate::test_support::is_isolated_child(TEST) {
            let temp = tempfile::tempdir().unwrap();
            crate::test_support::run_isolated_test(TEST, temp.path(), &[("PATH", temp.path())]);
            return;
        }
        assert!(crate::config::discover_project_config(&std::env::current_dir().unwrap()).is_err());
        println!("{}", crate::test_support::ISOLATED_TEST_CANARY);
    }

    #[test]
    fn find_project_config_from_subdir() {
        let temp = git_tempdir();
        let root = temp.path();

        let backend = root.join("backend");
        fs::create_dir_all(&backend).unwrap();
        fs::write(backend.join(".workmux.yaml"), "agent: claude").unwrap();

        let src = backend.join("src");
        fs::create_dir_all(&src).unwrap();

        let result = find_project_config(&src).unwrap();
        assert!(result.is_some());
        let loc = result.unwrap();
        let backend_config = backend.join(".workmux.yaml").canonicalize().unwrap();
        assert_eq!(loc.config_path, backend_config);
        assert_eq!(loc.config_dir, backend.canonicalize().unwrap());
        assert_eq!(loc.rel_dir, std::path::PathBuf::from("backend"));
    }

    #[test]
    fn find_project_config_nearest_wins() {
        let temp = git_tempdir();
        let root = temp.path();

        fs::write(root.join(".workmux.yaml"), "agent: root").unwrap();

        let backend = root.join("backend");
        fs::create_dir_all(&backend).unwrap();
        fs::write(backend.join(".workmux.yaml"), "agent: backend").unwrap();

        let result = find_project_config(&backend).unwrap();
        assert!(result.is_some());
        let loc = result.unwrap();
        let backend_config = backend.join(".workmux.yaml").canonicalize().unwrap();
        assert_eq!(loc.config_path, backend_config);
        assert_eq!(loc.config_dir, backend.canonicalize().unwrap());
    }
}
