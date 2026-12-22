//! Finds the folder a patch is meant for near the patcher, so that players
//! usually don't have to pick it themselves.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};

/// Folders deeper than this below a starting folder are not searched
const MAX_DEPTH: usize = 2;
/// Stop after this many folders, so that a patcher started from a large folder
/// such as Downloads doesn't search for long
const MAX_FOLDERS: usize = 2000;

/// The folders to search from: the patcher's own folder, the current folder
/// and the folder above the patcher's, in that order.
pub fn search_starts() -> Vec<PathBuf> {
    let exe_dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf));
    let mut starts = Vec::new();
    for start in [exe_dir.clone(), std::env::current_dir().ok(), exe_dir.and_then(|dir| dir.parent().map(Path::to_path_buf))]
        .into_iter()
        .flatten()
    {
        if !starts.contains(&start) {
            starts.push(start);
        }
    }
    starts
}

/// Find a folder that holds every file in `required` (paths relative to that folder),
/// searching each folder in `starts` and the folders below it, nearest first.
/// Returns None when `required` is empty, because then any folder would match.
pub fn find_folder(starts: &[PathBuf], required: &[String]) -> Option<PathBuf> {
    if required.is_empty() {
        return None;
    }
    let mut searched = 0;
    for start in starts {
        let mut queue = VecDeque::from([(start.clone(), 0)]);
        while let Some((folder, depth)) = queue.pop_front() {
            if required.iter().all(|file| folder.join(file).is_file()) {
                return Some(folder);
            }
            searched += 1;
            if searched >= MAX_FOLDERS {
                return None;
            }
            if depth < MAX_DEPTH {
                queue.extend(subfolders(&folder).into_iter().map(|sub| (sub, depth + 1)));
            }
        }
    }
    None
}

/// The folders directly inside `folder`, sorted by name, without hidden ones such
/// as `.patch-backup`, which holds copies of the very files that are searched for.
fn subfolders(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else { return Vec::new() };
    let mut folders: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .map(|entry| entry.path())
        .collect();
    folders.sort();
    folders
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn make_game(folder: &Path) {
        fs::create_dir_all(folder.join("Media")).unwrap();
        fs::write(folder.join("Media").join("level0"), b"data").unwrap();
        fs::write(folder.join("eboot.bin"), b"data").unwrap();
    }

    fn required() -> Vec<String> {
        vec!["Media/level0".to_string(), "eboot.bin".to_string()]
    }

    #[test]
    fn find_folder_finds_the_game_two_levels_below_the_start() {
        let start = tempdir().unwrap();
        let game = start.path().join("dump").join("PCSG00684");
        make_game(&game);

        assert_eq!(find_folder(&[start.path().to_path_buf()], &required()), Some(game));
    }

    #[test]
    fn find_folder_returns_the_start_itself_when_it_holds_the_game() {
        let start = tempdir().unwrap();
        make_game(start.path());

        assert_eq!(find_folder(&[start.path().to_path_buf()], &required()), Some(start.path().to_path_buf()));
    }

    #[test]
    fn find_folder_skips_folders_that_lack_a_file() {
        let start = tempdir().unwrap();
        let partial = start.path().join("a-partial");
        fs::create_dir_all(&partial).unwrap();
        fs::write(partial.join("eboot.bin"), b"data").unwrap();
        let game = start.path().join("b-game");
        make_game(&game);

        assert_eq!(find_folder(&[start.path().to_path_buf()], &required()), Some(game));
    }

    #[test]
    fn find_folder_does_not_search_three_levels_down() {
        let start = tempdir().unwrap();
        make_game(&start.path().join("one").join("two").join("three"));

        assert_eq!(find_folder(&[start.path().to_path_buf()], &required()), None);
    }

    #[test]
    fn find_folder_ignores_the_backup_folder() {
        let start = tempdir().unwrap();
        make_game(&start.path().join(".patch-backup"));

        assert_eq!(find_folder(&[start.path().to_path_buf()], &required()), None);
    }

    #[test]
    fn find_folder_returns_none_for_a_patch_without_files_to_find() {
        let start = tempdir().unwrap();

        assert_eq!(find_folder(&[start.path().to_path_buf()], &[]), None);
    }
}
