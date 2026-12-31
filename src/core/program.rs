//! What a program that is installed in the home folder needs.
use std::path::{Path, PathBuf};

/// What must be readable to run a program that is installed in the home folder. `real` is
/// where links from the program lead.
pub fn needs(program: &Path, real: &Path, home: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for path in [program, real] {
        if path.starts_with(home) {
            paths.push(path.to_path_buf());
        }
    }
    if !real.starts_with(home) {
        return paths;
    }
    // A script in a package needs the packages beside it.
    let modules = real.ancestors().filter(|p| p.ends_with("node_modules")).last();
    // A folder of its own, but never one that is shared, such as ~/.local/bin.
    let own =
        real.parent().filter(|p| !p.ends_with("bin") && *p != home && p.parent() != Some(home));
    paths.extend(modules.or(own).map(Path::to_path_buf));
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_install_never_opens_a_shared_folder() {
        let home = Path::new("/home/me");
        let program = home.join(".local/bin/tool");
        let mut folders = vec![home.to_path_buf()];
        for _ in 0..4 {
            for folder in folders.clone() {
                folders.extend(
                    ["bin", ".local", "node_modules", "Documents", "tool"].map(|n| folder.join(n)),
                );
            }
            folders.sort();
            folders.dedup();
        }
        for real in folders.iter().map(|folder| folder.join("tool")) {
            let paths = needs(&program, &real, home);
            assert!(paths.contains(&program) && paths.contains(&real), "{real:?}");
            for other in [".ssh/id", ".local/bin/other", ".local/other", "Documents/other", "bin/a"]
            {
                let other = home.join(other);
                assert!(!paths.iter().any(|path| other.starts_with(path)), "{real:?} {paths:?}");
            }
        }
        assert!(needs("/usr/bin/x".as_ref(), "/usr/lib/x".as_ref(), home).is_empty());
    }
}
