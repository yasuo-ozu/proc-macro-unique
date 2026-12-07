//! The build's local packages, read from `cargo metadata`.

use crate::{CrateInfo, same_file_path};
use cargo_metadata::{Metadata, MetadataCommand};
use std::fs;
use std::path::{Path, PathBuf};

/// The local packages of one build: the packages that `cargo metadata` lists
/// with no source, which are the workspace's members and the path
/// dependencies. Each has a number, from 0, in the order `cargo metadata`
/// lists them.
///
/// Every crate of a build that is compiled in the workspace root runs the
/// same `cargo metadata`, so they all get the same numbers, as long as no
/// package is added or removed while the build runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalPackages {
    /// Each package's folder, with symbolic links followed, and its number.
    pub(crate) folders: Vec<(PathBuf, u32)>,
    /// The build folder, with symbolic links followed (see
    /// [`build_dir`](Self::build_dir)).
    build_dir: PathBuf,
}

impl LocalPackages {
    /// Runs `$CARGO metadata --format-version 1 --frozen --manifest-path
    /// <workspace root>/Cargo.toml` for the build that compiles `krate`, and
    /// numbers its local packages. `--frozen` means offline and never writing
    /// `Cargo.lock`.
    ///
    /// `None`, without running anything, unless cargo compiles the crate in
    /// its workspace root ([`CrateInfo::workspace_root`]) and rustc's
    /// `--out-dir` is in a build folder ([`build_dir_of`]). `None` too if
    /// `cargo metadata` fails, or if what it reports is not this build: its
    /// workspace root must be the crate's, and its build folder
    /// (`build_directory`, or `target_directory` from a cargo that does not
    /// report one) must be the folder that holds `--out-dir`.
    pub fn load(krate: &CrateInfo) -> Option<LocalPackages> {
        let cargo = krate.cargo.as_deref()?;
        let root = krate.workspace_root()?;
        let build_dir = build_dir_of(&krate.resolve(krate.rustc_out_dir.as_deref()?))?;
        let metadata = MetadataCommand::new()
            .cargo_path(cargo)
            .manifest_path(root.join("Cargo.toml"))
            .current_dir(root)
            .other_options(vec!["--frozen".to_owned()])
            .exec()
            .ok()?;
        LocalPackages::from_metadata(&metadata, root, &build_dir)
    }

    /// The local packages of the output of `cargo metadata --format-version
    /// 1`, if it is the metadata of the workspace at `workspace_root` built in
    /// `build_dir` (see [`load`](Self::load)). For tests, without cargo.
    pub fn from_json(json: &str, workspace_root: &Path, build_dir: &Path) -> Option<LocalPackages> {
        let metadata = MetadataCommand::parse(json).ok()?;
        LocalPackages::from_metadata(&metadata, workspace_root, build_dir)
    }

    fn from_metadata(
        metadata: &Metadata,
        workspace_root: &Path,
        build_dir: &Path,
    ) -> Option<LocalPackages> {
        // A cargo that knows a build folder apart from the target folder
        // reports it; rustc's `--out-dir` is in the build folder.
        let reported = metadata
            .build_directory
            .as_ref()
            .unwrap_or(&metadata.target_directory);
        if !same_file_path(reported.as_std_path(), build_dir)
            || !same_file_path(metadata.workspace_root.as_std_path(), workspace_root)
        {
            return None;
        }
        let folders = metadata
            .packages
            .iter()
            .filter(|package| package.source.is_none())
            .enumerate()
            .map(|(number, package)| {
                let folder = package.manifest_path.parent()?.as_std_path();
                Some((real_path(folder), u32::try_from(number).ok()?))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(LocalPackages {
            folders,
            build_dir: real_path(build_dir),
        })
    }

    /// The number and the folder of the local package that holds the file
    /// `file`: of the packages whose folder holds it, the one with the
    /// longest folder, so a package inside another one's folder gets its own
    /// files. Symbolic links are followed. `None` if no local package holds
    /// it, or if the file's links cannot be followed (it is not there, say).
    pub fn package_of(&self, file: &Path) -> Option<(u32, &Path)> {
        let file = fs::canonicalize(file).ok()?;
        self.folders
            .iter()
            .filter(|(folder, _)| file.starts_with(folder))
            .max_by_key(|(folder, _)| folder.components().count())
            .map(|(folder, number)| (*number, folder.as_path()))
    }

    /// The build folder: the folder that holds rustc's `--out-dir`, which
    /// `cargo metadata` reported. A package's [`FileList`](crate::FileList)
    /// skips it.
    pub fn build_dir(&self) -> &Path {
        &self.build_dir
    }
}

/// The build folder that holds rustc's output folder `out_dir`: `out_dir` or
/// the nearest folder above it that holds a `CACHEDIR.TAG` file. Cargo writes
/// one at the top of its target folder and of its build folder. `None` if
/// there is none.
pub fn build_dir_of(out_dir: &Path) -> Option<PathBuf> {
    out_dir
        .ancestors()
        .find(|dir| dir.join("CACHEDIR.TAG").is_file())
        .map(Path::to_path_buf)
}

/// `path` with its symbolic links followed, or as it is if they cannot be.
fn real_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}
