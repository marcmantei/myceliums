//! The checkouts of a git repository, told apart by the files git keeps there.
//!
//! Nothing here runs git: `.git`, `commondir` and `config` hold the answers, so
//! asking is cheap enough for every directory of a walk and every registered
//! repository.

use std::path::{Path, PathBuf};

/// A checkout of a git repository.
pub(crate) struct Checkout {
    /// The directory the files are in.
    pub top: PathBuf,
    /// The git directory all checkouts of the repository share.
    pub repository: PathBuf,
    /// Whether `git worktree add` made it.
    pub is_linked: bool,
}

impl Checkout {
    /// The checkout that `dir`, an absolute path, lies in.
    pub fn around(dir: &Path) -> Option<Self> {
        Self::at(dir.ancestors().find(|dir| dir.join(".git").exists())?)
    }

    /// The checkout whose files are in `top`. A directory that only leads to
    /// a bare repository, next to the worktrees of it, is none.
    pub fn at(top: &Path) -> Option<Self> {
        let (repository, is_linked) = repository_at(top)?;
        if !is_linked && config_value(&repository, "core", "bare").as_deref() == Some("true") {
            return None;
        }
        Some(Self {
            top: top.to_path_buf(),
            repository,
            is_linked,
        })
    }

    /// Whether both hold the same project: two worktrees of one repository, a
    /// clone and what it was cloned from, or two clones of one place.
    pub fn shares_project_with(&self, other: &Self) -> bool {
        let (ours, theirs) = (self.places(), other.places());
        ours.iter().any(|place| theirs.contains(place))
    }

    /// Where the project of this checkout is kept: in its repository, and
    /// where that was cloned from.
    pub(crate) fn places(&self) -> Vec<Place> {
        let origin = config_value(&self.repository, "remote \"origin\"", "url")
            .and_then(|url| Place::of(&url, &self.top));
        [Some(Place::Here(self.repository.clone())), origin]
            .into_iter()
            .flatten()
            .collect()
    }
}

/// The worktrees of a project's repository other than the project itself. One
/// that lies in the project holds the project's files once more.
pub(crate) struct OtherWorktrees {
    /// What the project is a checkout of, if it is one.
    repository: Option<PathBuf>,
}

impl OtherWorktrees {
    /// Those of the project at `root`.
    pub fn of(root: &Path) -> Self {
        let project = Checkout::around(root);
        Self {
            repository: project.map(|checkout| checkout.repository),
        }
    }

    /// Whether `dir`, a directory below the project's own, is one.
    pub fn include(&self, dir: &Path) -> bool {
        let linked = || Checkout::at(dir).filter(|checkout| checkout.is_linked);
        self.repository.is_some() && linked().map(|there| there.repository) == self.repository
    }
}

/// The git directory that `.git` in `top` leads to, the one all worktrees
/// share, and whether `top` is a linked worktree of it.
fn repository_at(top: &Path) -> Option<(PathBuf, bool)> {
    let git = top.join(".git");
    let (repository, is_linked) = if git.is_dir() {
        (git, false)
    } else {
        // `gitdir: <repository>/worktrees/<name>`, where `commondir` leads
        // back to the repository. A submodule has a link as well, but no
        // `commondir`: it is a repository of its own.
        let link = read_line(&git)?;
        let own = top.join(link.strip_prefix("gitdir:")?.trim());
        match read_line(&own.join("commondir")) {
            Some(shared) => (own.join(shared), true),
            None => (own, false),
        }
    };
    Some((repository.canonicalize().ok()?, is_linked))
}

/// Where a git repository is.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// On this machine: its git directory.
    Here(PathBuf),
    /// On a server: host and path, without what differs between clones of one
    /// project (protocol, user, port).
    Server(String),
}

impl Place {
    /// Where the URL of a remote leads, for the checkout at `top`.
    fn of(url: &str, top: &Path) -> Option<Self> {
        // `C:` of a Windows path.
        let is_drive = |host: &str| host.len() == 1;
        let server = match url.split_once("://") {
            Some(("file", path)) => {
                // `/C:/src` in the URL of a file on Windows.
                let drive = path
                    .strip_prefix('/')
                    .filter(|path| path.split_once(':').is_some_and(|(host, _)| is_drive(host)));
                return Self::here(Path::new(drive.unwrap_or(path)));
            }
            Some((_, rest)) => rest.split_once('/'),
            // `user@host:path`, unless a slash comes first.
            None => url
                .split_once(':')
                .filter(|(host, _)| !is_drive(host) && !host.contains(['/', '\\'])),
        };
        let Some((host, path)) = server else {
            return Self::here(&top.join(url));
        };
        let host = host.rsplit('@').next()?.split(':').next()?;
        let path = path.trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        Some(Self::Server(format!("{}/{path}", host.to_lowercase())))
    }

    /// The repository the checkout at `path` is of, or a bare one there.
    fn here(path: &Path) -> Option<Self> {
        let repository = match repository_at(path) {
            Some((repository, _)) => repository,
            None => path.canonicalize().ok()?,
        };
        Some(Self::Here(repository))
    }
}

/// The value of `key` in `section` of a repository's `config`, written as git
/// writes it.
fn config_value(repository: &Path, section: &str, key: &str) -> Option<String> {
    let config = std::fs::read_to_string(repository.join("config")).ok()?;
    let header = format!("[{section}]");
    let mut lines = config.lines().map(str::trim);
    lines.find(|line| *line == header)?;
    let value = lines
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .find_map(|(name, value)| (name.trim() == key).then_some(value))?;
    // Git escapes the backslashes of a Windows path, and quotes a value with
    // a `#` or `;`.
    Some(value.trim().trim_matches('"').replace("\\\\", "\\"))
}

/// The text of a file git keeps one line in.
fn read_line(file: &Path) -> Option<String> {
    if !file.is_file() {
        return None;
    }
    Some(std::fs::read_to_string(file).ok()?.trim().to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    /// A repository at `<dir>/main` with the linked worktrees `<dir>/main/w`
    /// and `<dir>/beside`, as `git worktree add` lays them out. Each has a
    /// file `src/a.ts` that holds its name.
    pub(crate) fn repository(dir: &Path) -> PathBuf {
        let main = dir.join("main");
        for (name, top) in [("w", main.join("w")), ("beside", dir.join("beside"))] {
            let own = main.join(".git/worktrees").join(name);
            fs::create_dir_all(&own).unwrap();
            fs::write(own.join("commondir"), "../..\n").unwrap();
            fs::create_dir_all(top.join("src")).unwrap();
            fs::write(top.join(".git"), format!("gitdir: {}\n", own.display())).unwrap();
            fs::write(top.join("src/a.ts"), name).unwrap();
        }
        fs::create_dir_all(main.join("src")).unwrap();
        fs::write(main.join("src/a.ts"), "main").unwrap();
        main
    }

    /// A clone at `top` whose remote `origin` is `url`.
    pub(crate) fn clone_of(url: &str, top: &Path) {
        fs::create_dir_all(top.join(".git")).unwrap();
        let config = format!(
            "[core]\n\turl = /elsewhere\n[remote \"origin\"]\n\turl = {url}\n\tfetch = +refs\n"
        );
        fs::write(top.join(".git/config"), config).unwrap();
    }

    fn share(a: &Path, b: &Path) -> bool {
        let (a, b) = (Checkout::at(a).unwrap(), Checkout::at(b).unwrap());
        assert_eq!(a.shares_project_with(&b), b.shares_project_with(&a));
        a.shares_project_with(&b)
    }

    #[test]
    fn worktrees_share_their_project_and_a_submodule_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let main = repository(dir.path());
        let beside = dir.path().join("beside");
        assert!(share(&main, &beside));
        assert!(share(&main.join("w"), &beside));

        let submodule = main.join("vendor/lib");
        fs::create_dir_all(&submodule).unwrap();
        fs::create_dir_all(main.join(".git/modules/lib")).unwrap();
        fs::write(submodule.join(".git"), "gitdir: ../../.git/modules/lib\n").unwrap();
        assert!(!share(&main, &submodule));

        let others = OtherWorktrees::of(&main);
        assert!(others.include(&main.join("w")) && others.include(&beside));
        assert!(!others.include(&submodule) && !others.include(&main.join("src")));
        let others = OtherWorktrees::of(&beside.join("src"));
        assert!(others.include(&main.join("w")));
        // A directory that only holds checkouts, and the worktree of another
        // repository.
        assert!(!OtherWorktrees::of(dir.path()).include(&beside));
        assert!(!OtherWorktrees::of(&submodule).include(&beside));
    }

    /// `git clone --bare <url> .bare`, `gitdir: ./.bare` and one worktree per
    /// branch next to it.
    #[test]
    fn worktrees_of_a_bare_repository_are_all_there_is() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        for name in ["main", "feature"] {
            let own = project.join(".bare/worktrees").join(name);
            fs::create_dir_all(&own).unwrap();
            fs::write(own.join("commondir"), "../..\n").unwrap();
            fs::create_dir_all(project.join(name)).unwrap();
            let link = format!("gitdir: {}\n", own.display());
            fs::write(project.join(name).join(".git"), link).unwrap();
        }
        fs::write(project.join(".git"), "gitdir: ./.bare\n").unwrap();
        fs::write(project.join(".bare/config"), "[core]\n\tbare = true\n").unwrap();
        let (main, feature) = (project.join("main"), project.join("feature"));
        assert!(!OtherWorktrees::of(&project).include(&main));
        assert!(OtherWorktrees::of(&main).include(&feature));
        assert!(share(&main, &feature));
        clone_of(&project.display().to_string(), &dir.path().join("copy"));
        assert!(share(&dir.path().join("copy"), &main));
    }

    #[test]
    fn clones_of_one_place_share_their_project() {
        let dir = tempfile::tempdir().unwrap();
        let clone = |name: &str, url: &str| {
            let top = dir.path().join(name);
            clone_of(url, &top);
            top
        };
        let https = clone("https", "https://github.com/acme/shop.git");
        for (name, url) in [
            ("ssh", "git@github.com:acme/shop.git"),
            ("port", "ssh://git@GitHub.com:22/acme/shop"),
            ("token", "https://me:secret@github.com/acme/shop/"),
        ] {
            assert!(share(&https, &clone(name, url)), "{url}");
        }
        for (name, url) in [
            ("fork", "https://github.com/jane/shop.git"),
            ("host", "https://gitlab.com/acme/shop.git"),
        ] {
            assert!(!share(&https, &clone(name, url)), "{url}");
        }
        // Two repositories without a remote have nothing in common.
        for name in ["one", "two"] {
            fs::create_dir_all(dir.path().join(name).join(".git")).unwrap();
        }
        assert!(!share(&dir.path().join("one"), &dir.path().join("two")));
    }

    #[test]
    fn a_clone_of_a_local_checkout_shares_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let main = repository(dir.path());
        let copies = [
            (dir.path().join("copy"), main.display().to_string()),
            (
                dir.path().join("file"),
                format!("file://{}", main.display()),
            ),
            // Cloned from a linked worktree: the same repository.
            (
                dir.path().join("of-worktree"),
                dir.path().join("beside").display().to_string(),
            ),
        ];
        for (copy, url) in &copies {
            clone_of(url, copy);
            assert!(share(copy, &main), "{url}");
        }
        assert!(share(&copies[0].0, &copies[2].0));
        let gone = dir.path().join("orphan");
        clone_of("/nowhere/at/all", &gone);
        assert!(!share(&gone, &main));
        // A path is relative to the checkout that has the remote.
        let near = dir.path().join("near");
        clone_of("../main", &near);
        assert!(share(&near, &main));
    }

    #[test]
    fn a_windows_path_is_no_server() {
        let dir = tempfile::tempdir().unwrap();
        clone_of("\"C:\\\\src\\\\shop\"", dir.path());
        let url = config_value(&dir.path().join(".git"), "remote \"origin\"", "url").unwrap();
        assert_eq!(url, "C:\\src\\shop");
        for url in [&url, "C:/src/shop", "file:///C:/src/shop"] {
            assert_eq!(Place::of(url, dir.path()), None, "{url}");
        }
    }
}
